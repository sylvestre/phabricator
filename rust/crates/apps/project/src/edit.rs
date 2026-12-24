//! `project.edit` (`ProjectEditConduitAPIMethod`): the transactions of
//! `PhabricatorProjectEditEngine`, through `buildConduitResponse()`, applied
//! by [`crate::editor`].
//!
//! Ported transaction types: `name`, `icon`, `color`, `slugs`,
//! `members.add`, `members.remove` and `members.set` with user PHIDs, once
//! each but for colors and icons, and edits without transactions. Projects
//! are named by IDs, PHIDs or hashtags. Left to PHP: the other types
//! (`description` and other custom fields, policies, `space`, `parent`,
//! `milestone`, ...), usernames, other monograms, projects the viewer
//! can't see, and edit forms configured in the web UI.

use phab_conduit::edit::{self, Identifier, RawTransaction};
use phab_conduit::{ApiRequest, Method, MethodError, MethodFuture};
use phab_core::{Phid, PhidType};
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
            "members.add" => members(Operation::Add)?,
            "members.remove" => members(Operation::Remove)?,
            _ => members(Operation::Set)?,
        };
        changes.push(change);
    }
    Ok(changes)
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
    // PHP raises an exception for unknown and hidden projects; Rust
    // explains the unknown ones.
    let project = found.ok_or_else(|| edit::missing_object(request, identifier))?;
    visible(request, project)
        .await?
        .ok_or_else(|| unsupported("projects the viewer can't see"))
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
