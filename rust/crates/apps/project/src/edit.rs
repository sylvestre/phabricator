//! `project.edit` (`ProjectEditConduitAPIMethod`): the transactions of
//! `PhabricatorProjectEditEngine`, through `buildConduitResponse()`, applied
//! by [`crate::editor`].
//!
//! Ported transaction types: `name`, `icon`, `color`, `slugs`,
//! `description`, `members.add`, `members.remove` and `members.set` with
//! user PHIDs, once each but for colors and icons, edits without
//! transactions, and on root projects, new or not, `view`, `edit` and
//! `join` ([`check_policies()`]). Projects are named by IDs, PHIDs or
//! hashtags. Left to PHP: the other types (custom fields, `space`,
//! `parent`, `milestone`, ...), policies of subprojects and milestones,
//! usernames, other monograms, projects the viewer can't see, and edit
//! forms configured in the web UI.

use phab_conduit::edit::{self, Identifier, RawTransaction};
use phab_conduit::{ApiRequest, Method, MethodError, MethodFuture};
use phab_core::{Phid, PhidType};
use phab_policy::Capability;
use serde_json::{Value, json};

use crate::editor::{self, Change, Operation, Source, Target};
use crate::{Project, policy, search, storage};

/// `PhabricatorProjectEditEngine::ENGINECONST`.
const ENGINE_KEY: &str = "projects.project";

fn unsupported(what: &'static str) -> MethodError {
    MethodError::Unsupported(what)
}

/// A list of strings.
pub(crate) fn strings(value: &Value) -> Result<Vec<String>, MethodError> {
    let Value::Array(items) = value else {
        return Err(unsupported("lists which are not lists"));
    };
    items
        .iter()
        .map(|item| item.as_str().map(str::to_owned))
        .collect::<Option<_>>()
        .ok_or_else(|| unsupported("lists of values other than strings"))
}

/// The edit types Rust ports.
const PORTED_TYPES: &[&str] = &[
    "name",
    "icon",
    "color",
    "slugs",
    "members.add",
    "members.remove",
    "members.set",
    "description",
    "view",
    "edit",
    "join",
];

/// The edit types of `PhabricatorProjectEditEngine`, new projects or not,
/// without project custom fields (`check_environment()`).
const VALID_TYPES: &[&str] = &[
    "parent",
    "milestone",
    "space",
    "name",
    "description",
    "icon",
    "color",
    "slugs",
    "members.add",
    "members.remove",
    "members.set",
    "view",
    "edit",
    "join",
    "subtype",
];

/// The transactions of the request, as `getConduitTransactions()` reads
/// them once the project is loaded: every type first (unknown ones get
/// PHP's error when no custom field changes the list), then each value in
/// order, with the parameter types' errors.
fn changes(raw: &[RawTransaction], custom_fields: bool) -> Result<Vec<Change>, MethodError> {
    if !custom_fields {
        edit::check_types(raw, VALID_TYPES)?;
    }
    if raw
        .iter()
        .any(|xaction| !PORTED_TYPES.contains(&xaction.kind.as_str()))
    {
        return Err(unsupported("transactions not ported"));
    }
    let mut changes = Vec::new();
    for RawTransaction { kind, value } in raw {
        // `ConduitUserListParameterType` resolves usernames afterwards
        // ([`resolve_usernames()`]).
        let members = |operation| -> Result<Change, MethodError> {
            Ok(Change::Members(operation, strings(value)?))
        };
        let change = match kind.as_str() {
            "name" => Change::Name(edit::string(kind, value)?),
            "icon" => Change::Icon(edit::string(kind, value)?),
            "color" => Change::Color(edit::string(kind, value)?),
            "slugs" => Change::Slugs(strings(value)?),
            // The custom field's `ConduitStringParameterType`.
            "description" => Change::Description(Some(edit::string(kind, value)?)),
            "view" => Change::ViewPolicy(policy_value(value)?),
            "edit" => Change::EditPolicy(policy_value(value)?),
            "join" => Change::JoinPolicy(policy_value(value)?),
            "members.add" => members(Operation::Add)?,
            "members.remove" => members(Operation::Remove)?,
            _ => members(Operation::Set)?,
        };
        changes.push(change);
    }
    Ok(changes)
}

/// A policy transaction's value (`ConduitPolicyParameterType`): a
/// non-empty string; others are left to PHP.
fn policy_value(value: &Value) -> Result<String, MethodError> {
    match value {
        Value::String(policy) if !policy.is_empty() => Ok(policy.clone()),
        _ => Err(unsupported("unusual policies")),
    }
}

/// `validatePolicyTransaction()` of the policy transactions of an edit of
/// `project`: the view and edit policies must leave the actor their
/// capability (`requireCapabilityWithForcedPolicy()`, with the project's
/// automatic capability: its members see it); PHP doesn't validate the
/// join policy. Policies Rust checks as PHP does: global ones ("public"
/// where the install allows it), users and projects which exist, and the
/// project's members (`obj.project.members`) as a join policy. New view
/// and edit policies which would exclude the actor get PHP's validation
/// errors when the edit changes only policies. Left to PHP: new projects,
/// subprojects and milestones (their policies extend their ancestors'),
/// other policies (custom policies, which PHP may create from the value,
/// object policies, those which don't exist), policies which would
/// exclude the actor in an edit which changes something else too (its
/// other errors), a type given twice, policy changes in an edit which
/// also changes the members, and a new view policy of a project with
/// files whose secrets it scrambles (`scrambleFileSecrets()`).
pub(crate) async fn check_policies(
    request: &ApiRequest<'_>,
    project: Option<&Project>,
    changes: &[Change],
) -> Result<(), MethodError> {
    let policies: Vec<&Change> = changes
        .iter()
        .filter(|change| {
            matches!(
                change,
                Change::ViewPolicy(_) | Change::EditPolicy(_) | Change::JoinPolicy(_)
            )
        })
        .collect();
    let Some(project) = project else {
        return check_new_policies(request, changes, &policies).await;
    };
    if policies.is_empty() {
        return Ok(());
    }
    if project.parent_phid.is_some() {
        return Err(unsupported("policies of subprojects and milestones"));
    }
    if changes
        .iter()
        .any(|change| matches!(change, Change::Members(..)))
    {
        return Err(unsupported("policy and member changes together"));
    }
    let kinds: Vec<std::mem::Discriminant<Change>> = policies
        .iter()
        .map(|change| std::mem::discriminant(*change))
        .collect();
    if (1..kinds.len()).any(|index| kinds[..index].contains(&kinds[index])) {
        return Err(unsupported("policy types given twice"));
    }
    // `validatePolicyTransaction()`'s errors, by transaction type in the
    // editor's order (`getTransactionTypes()`: the view policy, then the
    // edit policy). PHP checks every transaction of the type, those which
    // keep the current policy too (an edit policy the actor doesn't have).
    let (mut excluded_view, mut excluded_edit, mut scrambles) = (false, false, false);
    for change in policies {
        match change {
            Change::ViewPolicy(policy) => {
                if excludes(request, Capability::VIEW, policy).await?
                    && !is_member(request, project).await?
                {
                    excluded_view = true;
                } else if *policy != project.view_policy
                    && has_files_to_scramble(request, project).await?
                {
                    scrambles = true;
                }
            }
            Change::EditPolicy(policy) => {
                excluded_edit = excludes(request, Capability::EDIT, policy).await?;
            }
            Change::JoinPolicy(policy)
                if *policy != project.join_policy && policy != "obj.project.members" =>
            {
                check_known_policy(request, policy).await?;
            }
            _ => {}
        }
    }
    if excluded_view || excluded_edit {
        // The editor validates every type: with other transactions, their
        // errors could come too. Policies alone fail with these errors,
        // before anything is written (`applyTransactions()` validates
        // before it checks capabilities).
        if changes.len() != kinds.len() {
            return Err(unsupported("policies which exclude the actor"));
        }
        let errors: Vec<String> = [("view", excluded_view), ("edit", excluded_edit)]
            .into_iter()
            .filter(|(_, excluded)| *excluded)
            .map(|(capability, _)| {
                format!(
                    "You can not select this {capability} policy, because you would no longer \
                     be able to {capability} the object."
                )
            })
            .collect();
        return Err(edit::validation_error(&errors));
    }
    if scrambles {
        return Err(unsupported(
            "view policies of projects with files to scramble",
        ));
    }
    Ok(())
}

/// [`check_policies()`] of a new root project (BMO's group creation):
/// `validatePolicyTransaction()` with the project
/// `initializeNewProject()` makes, which has no members yet
/// (`attachMemberPHIDs(array())`: the member list of the edit is only a
/// hint to the members' object policy, which Rust leaves to PHP), so a
/// view or edit policy the actor doesn't pass excludes them. Their errors
/// come alone when the other transactions are valid (the editor raises
/// every type's errors together, and Rust doesn't order them with
/// others); with other errors the edit is PHP's. The editor validates
/// each policy type without a transaction too: the default policy of a
/// new object (`project.default.view`, `project.default.edit`) which
/// excludes the actor fails with its own message. New objects scramble
/// no file secrets (`scrambleFileSecrets()`).
async fn check_new_policies(
    request: &ApiRequest<'_>,
    changes: &[Change],
    policies: &[&Change],
) -> Result<(), MethodError> {
    let kinds: Vec<std::mem::Discriminant<Change>> = policies
        .iter()
        .map(|change| std::mem::discriminant(*change))
        .collect();
    if (1..kinds.len()).any(|index| kinds[..index].contains(&kinds[index])) {
        return Err(unsupported("policy types given twice"));
    }
    // `None`: no transaction of the type (the default policy is checked);
    // `Some(excluded)`: the transaction's policy.
    let (mut excluded_view, mut excluded_edit) = (None, None);
    for change in policies {
        match change {
            Change::ViewPolicy(policy) => {
                excluded_view = Some(excludes(request, Capability::VIEW, policy).await?);
            }
            Change::EditPolicy(policy) => {
                excluded_edit = Some(excludes(request, Capability::EDIT, policy).await?);
            }
            Change::JoinPolicy(policy) if policy != "obj.project.members" => {
                check_known_policy(request, policy).await?;
            }
            _ => {}
        }
    }
    let (default_view, default_edit) = editor::new_project_policies(request);
    // `validatePolicyTransaction()`'s message of each type, view first.
    let mut errors = Vec::new();
    for (capability, key, given, default) in [
        ("view", Capability::VIEW, excluded_view, default_view),
        ("edit", Capability::EDIT, excluded_edit, default_edit),
    ] {
        let message = match given {
            Some(false) => continue,
            Some(true) => format!(
                "You can not select this {capability} policy, because you would no longer be \
                 able to {capability} the object."
            ),
            None => {
                if !excludes(request, key, &default).await? {
                    continue;
                }
                format!(
                    "The selected {capability} policy excludes you. Choose a {capability} \
                     policy which allows you to {capability} the object."
                )
            }
        };
        errors.push(message);
    }
    if errors.is_empty() {
        return Ok(());
    }
    let others: Vec<Change> = changes
        .iter()
        .filter(|change| {
            !matches!(
                change,
                Change::ViewPolicy(_) | Change::EditPolicy(_) | Change::JoinPolicy(_)
            )
        })
        .cloned()
        .collect();
    if !editor::new_project_is_valid(request, &others).await? {
        return Err(unsupported("policies which exclude the actor"));
    }
    Err(edit::validation_error(&errors))
}

/// Whether `policy` is one Rust checks as PHP does (else left to PHP): a
/// global policy, or a user or project which exists.
async fn check_known_policy(request: &ApiRequest<'_>, policy: &str) -> Result<(), MethodError> {
    let known = match policy {
        "users" | "admin" | "no-one" => true,
        "public" => request.context.config.allow_public(),
        _ => {
            let (database, table) = match Phid::new(policy).phid_type() {
                PhidType::USER => ("user", "user"),
                PhidType::PROJECT => ("project", "project"),
                _ => return Err(unsupported("policies not ported")),
            };
            let handle = &request.context.database;
            let sql = format!(
                "SELECT 1 FROM {} WHERE phid = ?",
                handle.table(database, table)
            );
            phab_db::sqlx::query(&sql)
                .bind(policy)
                .fetch_optional(handle.pool())
                .await?
                .is_some()
        }
    };
    if known {
        Ok(())
    } else {
        Err(unsupported("policies which don't exist"))
    }
}

/// Whether `policy` would take `capability` away from the actor, without
/// the project's automatic capabilities.
async fn excludes(
    request: &ApiRequest<'_>,
    capability: Capability,
    policy: &str,
) -> Result<bool, MethodError> {
    check_known_policy(request, policy).await?;
    let context = request.context;
    let subject = phab_policy::PolicySubject::new(None, phab_policy::ObjectKind::Other)
        .with_policy(capability, policy.to_owned());
    let facts = phab_policy::loader::load_facts(
        &context.database,
        &context.config,
        &request.viewer,
        &[&subject],
        &phab_policy::loader::NoExtendedObjects,
        request.now,
    )
    .await
    .map_err(MethodError::internal)?;
    let keeps = phab_policy::has_capability(&request.viewer, &subject, capability, &facts)
        .map_err(MethodError::internal)?;
    Ok(!keeps)
}

/// Whether the actor is a member of the root `project` (`isUserMember()`).
async fn is_member(request: &ApiRequest<'_>, project: &Project) -> Result<bool, MethodError> {
    let Some(actor) = &request.viewer.phid else {
        return Ok(false);
    };
    let members = phab_db::edges::load_destination_phids(
        &request.context.database,
        std::slice::from_ref(&project.phid),
        &[phab_db::edges::PROJECT_HAS_MEMBER],
        None,
    )
    .await?;
    Ok(members.contains(actor))
}

/// Whether `project` has attached files whose secrets a new view policy
/// scrambles (those whose own policy is neither public nor "All Users").
async fn has_files_to_scramble(
    request: &ApiRequest<'_>,
    project: &Project,
) -> Result<bool, MethodError> {
    let database = &request.context.database;
    let sql = format!(
        "SELECT 1 FROM {} attachment JOIN {} file ON file.phid = attachment.filePHID \
         WHERE attachment.objectPHID = ? AND file.viewPolicy NOT IN ('public', 'users') LIMIT 1",
        database.table("file", "file_attachment"),
        database.table("file", "file")
    );
    Ok(phab_db::sqlx::query(&sql)
        .bind(project.phid.as_str())
        .fetch_optional(database.pool())
        .await?
        .is_some())
}

/// `PhabricatorUserPHIDResolver::resolvePHIDs()` of the members: what is
/// not a PHID is a username (`@<name>`, `loadNamedObjects()`: without
/// case), replaced by its user's PHID. Usernames no user has stay as they
/// are for PHP, whose edge editor then refuses them with its exception.
async fn resolve_usernames(
    request: &ApiRequest<'_>,
    changes: &mut [Change],
) -> Result<(), MethodError> {
    let is_name = |item: &String| Phid::new(item.as_str()).phid_type() == PhidType::UNKNOWN;
    let mut names: Vec<String> = Vec::new();
    for change in changes.iter() {
        if let Change::Members(_, items) = change {
            for item in items.iter().filter(|item| is_name(item)) {
                // `phutil_utf8_strtolower()` and MySQL's collation agree
                // on ASCII.
                if item.is_empty() || !item.is_ascii() {
                    return Err(unsupported("members which are not users"));
                }
                names.push(item.to_ascii_lowercase());
            }
        }
    }
    if names.is_empty() {
        return Ok(());
    }
    let wanted: Vec<&str> = names.iter().map(String::as_str).collect();
    let users = phab_auth::user::load_users_by_username(&request.context.database, &wanted)
        .await
        .map_err(MethodError::internal)?;
    let find = |name: &str| {
        users
            .iter()
            .find(|user| user.user_name.eq_ignore_ascii_case(name))
            .map(|user| user.phid.as_str().to_owned())
    };
    // A name no user has stays, and the edge editor refuses it
    // (`checkEdgeList()`) before anything is written: the first such
    // name of the list. Several lists with such names are left to PHP
    // (the editor may combine them).
    let unknown: Vec<&String> = changes
        .iter()
        .filter_map(|change| match change {
            Change::Members(_, items) => items
                .iter()
                .find(|item| is_name(item) && find(item).is_none()),
            _ => None,
        })
        .collect();
    match unknown.as_slice() {
        [] => {}
        [name] => {
            return Err(phab_conduit::pager::core_error(format!(
                "Edge transactions must have destination PHIDs as in edge lists (found key \
                 \"{name}\" on transaction of type \"{}\").",
                phab_db::edges::PROJECT_HAS_MEMBER
            )));
        }
        _ => return Err(unsupported("members which are not users")),
    }
    for change in changes.iter_mut() {
        if let Change::Members(_, items) = change {
            for item in items.iter_mut().filter(|item| is_name(item)) {
                *item = find(item).ok_or_else(|| unsupported("members which are not users"))?;
            }
        }
    }
    Ok(())
}

/// A project's hashtag as `newObjectFromIdentifier()` reads it
/// (`PhabricatorProjectProjectPHIDType::canLoadNamedObject()`): `#`, then
/// characters other than spaces, commas and `#`, here printable ASCII.
fn hashtag(text: &str) -> Option<String> {
    let slug = text.strip_prefix('#')?;
    let valid = !slug.is_empty()
        && slug
            .bytes()
            .all(|byte| byte.is_ascii_graphic() && byte != b',' && byte != b'#');
    valid.then(|| slug.to_ascii_lowercase())
}

/// The project a hashtag names (`loadNamedObjects()`: a project with
/// this hashtag, lowercased, which the viewer can see), or PHP's
/// exception.
async fn load_by_hashtag(
    request: &ApiRequest<'_>,
    text: &str,
    slug: &str,
) -> Result<Project, MethodError> {
    let database = &request.context.database;
    let sql = format!(
        "SELECT projectPHID, slug FROM {} WHERE slug = ?",
        database.table("project", "project_slug")
    );
    let rows = phab_db::sqlx::query(&sql)
        .bind(slug)
        .fetch_all(database.pool())
        .await?;
    let mut owner = None;
    for row in &rows {
        if phab_db::rows::text(row, "slug")? == slug {
            owner = Some(phab_db::rows::text(row, "projectPHID")?);
        }
    }
    let missing = || {
        phab_conduit::pager::core_error(format!(
            "Monogram \"{text}\" does not identify a valid object."
        ))
    };
    let Some(owner) = owner else {
        return Err(missing());
    };
    let Some(project) = storage::load_by_phid(database, &[Phid::new(owner.as_str())])
        .await?
        .into_iter()
        .next()
    else {
        return Err(missing());
    };
    visible(request, project).await?.ok_or_else(missing)
}

/// The project, if the viewer can see it.
async fn visible(
    request: &ApiRequest<'_>,
    project: Project,
) -> Result<Option<Project>, MethodError> {
    let context = request.context;
    let (visible, _) = policy::visible_projects(
        &context.database,
        &context.config,
        &request.viewer,
        vec![project],
        request.now,
    )
    .await
    .map_err(MethodError::internal)?;
    Ok(visible.into_iter().next())
}

/// `newObjectFromIdentifier()` with `CAN_VIEW`: a project by ID or PHID,
/// which the viewer must see.
async fn load_project(
    request: &ApiRequest<'_>,
    identifier: &Identifier,
) -> Result<Project, MethodError> {
    let context = request.context;
    let database = &context.database;
    let found = match identifier {
        Identifier::Id(id) => storage::load_by_id(database, *id).await?,
        Identifier::Phid(phid) => storage::load_by_phid(database, &[Phid::new(phid.as_str())])
            .await?
            .into_iter()
            .next(),
    };
    // PHP raises an exception for unknown and hidden projects.
    let project = found.ok_or_else(|| edit::missing_object(request, identifier))?;
    match visible(request, project.clone()).await? {
        Some(project) => Ok(project),
        None => Err(view_rejection(request, &project).await?),
    }
}

/// The policy exception `executeOne()` raises for a root project the
/// viewer can't see, as `project.search`'s cursors do: the opaque
/// explanation of its view policy and its special rule. Subprojects and
/// milestones (their parents' policies) and projects in spaces (the
/// space's rejection first) stay PHP's.
async fn view_rejection(
    request: &ApiRequest<'_>,
    project: &Project,
) -> Result<MethodError, MethodError> {
    let unported = || unsupported("projects the viewer can't see");
    if project.parent_phid.is_some() || project.space_phid.is_some() {
        return Err(unported());
    }
    let explanation =
        edit::opaque_policy_explanation(&request.context.database, &project.view_policy)
            .await?
            .ok_or_else(unported)?;
    Ok(edit::policy_exception(
        &request.context.config,
        "Restricted Project",
        (
            "Can View",
            "You do not have permission to view this object.",
        ),
        &[&explanation, "Members of a project can always view it."],
    ))
}

/// Forms configured in the web UI may change the fields.
pub(crate) async fn check_configuration(request: &ApiRequest<'_>) -> Result<(), MethodError> {
    let database = &request.context.database;
    let sql = format!(
        "SELECT id FROM {} WHERE engineKey = ? LIMIT 1",
        database.table("search", "search_editengineconfiguration")
    );
    if phab_db::sqlx::query(&sql)
        .bind(ENGINE_KEY)
        .fetch_optional(database.pool())
        .await?
        .is_some()
    {
        return Err(unsupported("configured project forms"));
    }
    Ok(())
}

/// `project.edit`.
pub struct ProjectEdit;

impl ProjectEdit {
    async fn run(request: &ApiRequest<'_>) -> Result<Value, MethodError> {
        check_configuration(request).await?;
        let raw = edit::raw_transactions(request)?;
        let hashtag = match request.value("objectIdentifier") {
            Some(Value::String(text)) => hashtag(text).map(|slug| (text, slug)),
            _ => None,
        };
        let project = if let Some((text, slug)) = hashtag {
            Some(load_by_hashtag(request, text, &slug).await?)
        } else if let Some(identifier) = edit::identifier(request)? {
            Some(load_project(request, &identifier).await?)
        } else {
            editor::check_create_capability(request).await?;
            None
        };
        let mut changes = changes(&raw, editor::has_custom_fields(request))?;
        resolve_usernames(request, &mut changes).await?;
        check_policies(request, project.as_ref(), &changes).await?;
        // An edit without transactions saves the project as one whose
        // transactions have no effect.
        if project.is_none() {
            changes.insert(0, Change::Create);
        }
        let target = Target { project };
        let outcome = editor::apply(request, target, changes, Source::Conduit).await?;
        Ok(json!({
            "object": {"id": outcome.id, "phid": outcome.phid},
            "transactions": outcome
                .transactions
                .iter()
                .map(|phid| json!({"phid": phid}))
                .collect::<Vec<_>>(),
        }))
    }
}

impl Method for ProjectEdit {
    fn name(&self) -> &'static str {
        "project.edit"
    }

    fn params(&self) -> &'static [&'static str] {
        &["transactions", "objectIdentifier"]
    }

    fn application(&self) -> Option<phab_conduit::Application> {
        Some(search::APPLICATION)
    }

    fn execute<'a>(&'a self, request: &'a ApiRequest<'a>) -> MethodFuture<'a> {
        Box::pin(Self::run(request))
    }
}
