//! `project.create` (`ProjectCreateConduitAPIMethod`, frozen): a name,
//! then an icon, a color and hashtags when given, then members, applied by
//! [`crate::editor`] without a `core:create` transaction.
//!
//! A missing name or `members` list is a null one (an empty name, which
//! PHP refuses, and no members). Left to PHP: values of other types, and
//! what the editor leaves to it.

use phab_conduit::{ApiRequest, Method, MethodError, MethodFuture};
use phab_core::php;
use serde_json::{Value, json};

use crate::edit::strings;
use crate::editor::{self, Change, Operation, Source, Target};
use crate::search;

fn unsupported(what: &'static str) -> MethodError {
    MethodError::Unsupported(what)
}

/// `project.create`.
pub struct ProjectCreate;

impl ProjectCreate {
    async fn run(request: &ApiRequest<'_>) -> Result<Value, MethodError> {
        editor::check_create_capability(request).await?;
        // A missing name is a null one, which validates as an empty one.
        let name = match request.value("name") {
            Some(Value::String(name)) => name.clone(),
            None | Some(Value::Null) => String::new(),
            Some(_) => return Err(unsupported("names which are not strings")),
        };
        // `array_fuse()` of a missing list is an empty array.
        let members = match request.value("members") {
            Some(value @ Value::Array(_)) => strings(value)?,
            None | Some(Value::Null) => Vec::new(),
            _ => return Err(unsupported("members which are not lists")),
        };
        // `if ($request->getValue(...))`.
        let given = |key| request.value(key).filter(|value| php::is_truthy(value));
        let text = |value: &Value| {
            value
                .as_str()
                .map(str::to_owned)
                .ok_or_else(|| unsupported("values which are not strings"))
        };
        let mut changes = vec![Change::Name(name)];
        if let Some(icon) = given("icon") {
            changes.push(Change::Icon(text(icon)?));
        }
        if let Some(color) = given("color") {
            changes.push(Change::Color(text(color)?));
        }
        if let Some(tags) = given("tags") {
            changes.push(Change::Slugs(strings(tags)?));
        }
        changes.push(Change::Members(Operation::Add, members));
        let outcome =
            editor::apply(request, Target { project: None }, changes, Source::Conduit).await?;
        // `buildProjectInfoDictionary()` of the object the editor saved,
        // whose members and slugs are still the empty lists
        // `initializeNewProject()` attached.
        Ok(json!({
            "id": outcome.id,
            "phid": outcome.phid,
            "name": outcome.name,
            "profileImagePHID": null,
            "icon": outcome.icon,
            "color": outcome.color,
            "members": [],
            "slugs": [],
            "dateCreated": request.now,
            "dateModified": request.now,
        }))
    }
}

impl Method for ProjectCreate {
    fn name(&self) -> &'static str {
        "project.create"
    }

    fn params(&self) -> &'static [&'static str] {
        &["name", "members", "icon", "color", "tags"]
    }

    fn application(&self) -> Option<phab_conduit::Application> {
        Some(search::APPLICATION)
    }

    fn execute<'a>(&'a self, request: &'a ApiRequest<'a>) -> MethodFuture<'a> {
        Box::pin(Self::run(request))
    }
}
