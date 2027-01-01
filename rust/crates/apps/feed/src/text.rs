//! The `text` view of `feed.query` and `feed.query_id`:
//! `PhabricatorApplicationTransactionFeedStory::renderText()`, the title of
//! the story's primary transaction (`getTitleForFeed()`) rendered with
//! `TARGET_TEXT`: handles by their link names (`getLinkName()`) as the
//! viewer sees them, values and policies quoted.
//!
//! Ported: the stories about revisions, commits, projects and
//! applications whose titles [`phab_app_differential::title`] renders,
//! naming users, revisions, projects and commits ([`crate::handles`]),
//! and, through the pages' handles ([`TitleNames`], when the service
//! registers them), applications, buildables and the other objects
//! Harbormaster's pages name; global, user, project and custom policies, and the
//! capabilities of applications. Left to PHP: other titles and handles,
//! object policies, calls without a user.

use std::collections::HashMap;
use std::future::Future;
use std::pin::Pin;

use phab_app_differential::title::{self, Part, Title};
use phab_conduit::{ApiRequest, MethodError};
use phab_core::Phid;

use crate::handles::{self, Handle};
use crate::story::{self, StoryError, StoryRow, Unported, VisibleStory};

/// The handles of a call's titles, see [`TitleNames::handles()`].
pub type HandlesFuture<'a> =
    Pin<Box<dyn Future<Output = Result<HashMap<Phid, Handle>, MethodError>> + Send + 'a>>;

/// What the pages know of the objects titles name, which this crate
/// doesn't load: applications, buildables and the others of
/// `PhabricatorHandleQuery` (`phab_web` implements it).
pub trait TitleNames: Send + Sync {
    /// The handles of `phids` as the call's viewer sees them; a fallback
    /// for objects the pages don't load.
    fn handles<'a>(&'a self, request: &'a ApiRequest<'a>, phids: &'a [Phid]) -> HandlesFuture<'a>;

    /// `getCapabilityLabel()` of an application capability, `None` for a
    /// capability the pages don't name.
    fn capability_label(&self, capability: &str) -> Option<String>;
}

/// What a title can't be rendered as text for.
const UNSUPPORTED: StoryError = StoryError::Unsupported("feed titles Rust can't render as text");

/// `getTitleForFeed()` of the story's primary transaction, `None` where
/// PHP's is `null`; project icons are named by `projects.icons`.
fn story_title(
    config: &phab_core::Config,
    story: &VisibleStory,
) -> Result<Option<Title>, StoryError> {
    let primary = story.primary_transaction().ok_or(UNSUPPORTED)?;
    // Objects of an application with a configured view policy are PHP's.
    if !crate::story::application_view_is_default(config, story.object.phid_type()) {
        return Err(UNSUPPORTED);
    }
    if story.object.phid_type() == phab_core::PhidType::PROJECT {
        return title::project_feed_title_with_icons(primary, |key| {
            phab_app_project::web::icon_label(config, key)
        })
        .map_err(|_| UNSUPPORTED);
    }
    title::object_feed_title(&story.object, primary).map_err(|_| UNSUPPORTED)
}

/// `getPolicyDisplayName()` of a policy: `getFullName()` of
/// `PhabricatorPolicy::newFromPolicyAndHandle()`.
fn policy_name(policy: &str, handles: &HashMap<Phid, Handle>) -> Result<String, StoryError> {
    let handle = || handles.get(&Phid::new(policy)).ok_or(UNSUPPORTED);
    Ok(match policy {
        "public" => "Public (No Login Required)".to_owned(),
        "users" => "All Users".to_owned(),
        "admin" => "Administrators".to_owned(),
        "no-one" => "No One".to_owned(),
        _ if policy.starts_with("PHID-PROJ-") => {
            format!("Members of Project: {}", handle()?.short_name)
        }
        _ if policy.starts_with("PHID-USER-") => {
            format!("Only User: {}", handle()?.full_name)
        }
        // A custom policy has no name or type: `getName()`'s default.
        _ if policy.starts_with("PHID-PLCY-") => "Custom Policy".to_owned(),
        // Object policies (`obj.*`) and other objects are PHP's.
        _ => return Err(UNSUPPORTED),
    })
}

/// A title as `TARGET_TEXT` renders it.
fn render(
    title: &Title,
    handles: &HashMap<Phid, Handle>,
    names: Option<&dyn TitleNames>,
) -> Result<String, StoryError> {
    let name = |phid: &Phid| {
        handles
            .get(phid)
            .map(|handle| handle.name.clone())
            .ok_or(UNSUPPORTED)
    };
    let mut text = String::new();
    for part in &title.0 {
        match part {
            Part::Text(piece) | Part::Literal(piece) => text.push_str(piece),
            Part::Handle(phid) => text.push_str(&name(phid)?),
            Part::HandleList(list) => {
                let names = list.iter().map(name).collect::<Result<Vec<_>, _>>()?;
                text.push_str(&names.join(", "));
            }
            // `renderValue()`: quoted.
            Part::Value(value) => {
                text.push('"');
                text.push_str(value);
                text.push('"');
            }
            Part::Policy { policy, .. } => {
                text.push('"');
                text.push_str(&policy_name(policy, handles)?);
                text.push('"');
            }
            // `renderValue()` of `getCapabilityLabel()`.
            Part::Capability(capability) => {
                let label = names
                    .and_then(|names| names.capability_label(capability))
                    .ok_or(UNSUPPORTED)?;
                text.push('"');
                text.push_str(&label);
                text.push('"');
            }
        }
    }
    Ok(text)
}

/// `renderText()` of each story of `rows` the call's viewer can see, by
/// story ID: `None` where the title is `null`.
pub async fn story_texts(
    request: &ApiRequest<'_>,
    names: Option<&dyn TitleNames>,
    rows: &[StoryRow],
) -> Result<HashMap<u64, Option<String>>, MethodError> {
    let context = request.context;
    let (database, config, viewer, now) = (
        &context.database,
        &context.config,
        &request.viewer,
        request.now,
    );
    let stories =
        story::load_visible(database, config, viewer, rows.to_vec(), now, Unported::Fail).await?;
    let mut titles = Vec::with_capacity(stories.visible.len());
    let mut phids = Vec::new();
    for story in &stories.visible {
        let title = story_title(config, story)?;
        if let Some(title) = &title {
            // `getRequiredHandlePHIDs()`, with the users and projects of
            // policies.
            phids.extend(title.handles());
        }
        titles.push((story.row.id, title));
    }
    phids.sort();
    phids.dedup();
    let (own, others): (Vec<Phid>, Vec<Phid>) =
        phids.into_iter().partition(handles::is_title_handle);
    let mut handles = handles::load_title_handles(database, config, viewer, &own, now).await?;
    if !others.is_empty() {
        let names = names.ok_or(StoryError::Unsupported(
            "feed title names an object whose handle is not ported",
        ))?;
        handles.extend(names.handles(request, &others).await?);
    }
    titles
        .into_iter()
        .map(|(id, title)| {
            Ok((
                id,
                title
                    .map(|title| render(&title, &handles, names))
                    .transpose()?,
            ))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn handle(name: &str, short_name: &str, full_name: &str) -> Handle {
        Handle {
            name: name.to_owned(),
            short_name: short_name.to_owned(),
            full_name: full_name.to_owned(),
            uri: None,
        }
    }

    #[test]
    fn renders_titles_as_text() {
        let handles = HashMap::from([
            (
                Phid::new("PHID-USER-a"),
                handle("alice", "alice", "alice (Alice A)"),
            ),
            (
                Phid::new("PHID-DREV-1"),
                handle("D1: Fix it", "D1", "D1: Fix it"),
            ),
            (Phid::new("PHID-PROJ-p"), handle("Core", "Core", "Core")),
        ]);
        let xaction = Phid::new("PHID-XACT-DREV-x");
        let title = Title(vec![
            Part::Handle(Phid::new("PHID-USER-a")),
            Part::Text(" changed ".to_owned()),
            Part::Handle(Phid::new("PHID-DREV-1")),
            Part::Text(" from ".to_owned()),
            Part::Policy {
                policy: "users".to_owned(),
                transaction: xaction.clone(),
                mode: "old",
            },
            Part::Text(" to ".to_owned()),
            Part::Policy {
                policy: "PHID-PROJ-p".to_owned(),
                transaction: xaction.clone(),
                mode: "new",
            },
            Part::Text(", ".to_owned()),
            Part::Policy {
                policy: "PHID-USER-a".to_owned(),
                transaction: xaction.clone(),
                mode: "new",
            },
            Part::Text(" ".to_owned()),
            Part::Value("x".to_owned()),
            Part::Text(" ".to_owned()),
            Part::HandleList(vec![Phid::new("PHID-USER-a"), Phid::new("PHID-PROJ-p")]),
        ]);
        assert_eq!(
            render(&title, &handles, None).unwrap(),
            "alice changed D1: Fix it from \"All Users\" to \"Members of Project: Core\", \
             \"Only User: alice (Alice A)\" \"x\" alice, Core"
        );
        let custom = Title(vec![Part::Policy {
            policy: "PHID-PLCY-c".to_owned(),
            transaction: xaction.clone(),
            mode: "new",
        }]);
        assert_eq!(
            render(&custom, &handles, None).unwrap(),
            "\"Custom Policy\""
        );
        let object = Title(vec![Part::Policy {
            policy: "obj.subscriptions.subscribers".to_owned(),
            transaction: xaction,
            mode: "new",
        }]);
        assert!(render(&object, &handles, None).is_err());
        assert!(
            render(
                &Title(vec![Part::Capability("view".to_owned())]),
                &handles,
                None
            )
            .is_err()
        );
        assert!(
            render(
                &Title(vec![Part::Handle(Phid::new("PHID-USER-b"))]),
                &handles,
                None
            )
            .is_err()
        );
    }
}
