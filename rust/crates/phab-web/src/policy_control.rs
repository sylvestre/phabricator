//! The options of `AphrontFormPolicyControl` on an object's edit form:
//! the policies `PhabricatorPolicyQuery` loads for the object
//! (`loadObjectPolicyPHIDs()`: the viewer's default projects, the viewer,
//! the object's policies, the global policies and the object policies of
//! its rules), sorted by `getSortKey()`, then each control's groups
//! (`getOptions()`).
//!
//! Left to PHP (`421`): viewers with favorite policy projects (the
//! `policy.favorites` setting), installs with Spaces (the control's space
//! menu), and policies which are neither global, object, user, project
//! nor custom policies, or which the viewer can't see.

use phab_app_project::Project;
use phab_core::{Phid, PhidType};
use phab_db::DbError;
use serde_json::Value;

use crate::error::PageError;
use crate::phui::form::PolicyChoice;
use crate::state::WebState;
use crate::viewer::WebUser;

/// `PhabricatorPolicyType`'s types, in `getPolicyTypeOrder()`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Kind {
    Global,
    Object,
    User,
    Custom,
    Project,
}

impl Kind {
    fn key(self) -> &'static str {
        match self {
            Self::Global => "global",
            Self::Object => "object",
            Self::User => "user",
            Self::Custom => "custom",
            Self::Project => "project",
        }
    }
}

/// A policy of the query.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Policy {
    phid: String,
    kind: Kind,
    name: String,
    icon: String,
}

impl Policy {
    /// `getSortKey()`: the type's order, then the global policies' order
    /// or the name.
    fn sort_key(&self) -> String {
        let name = match (self.kind, self.phid.as_str()) {
            (Kind::Global, "public") => "0".to_owned(),
            (Kind::Global, "users") => "1".to_owned(),
            (Kind::Global, "admin") => "2".to_owned(),
            (Kind::Global, "no-one") => "3".to_owned(),
            _ => self.name.clone(),
        };
        format!("{:02}{name}", self.kind as u8)
    }
}

/// The global policies (`getGlobalPolicies()`): PHID, name and icon.
const GLOBAL: [(&str, &str, &str); 4] = [
    ("public", "Public (No Login Required)", "fa-globe"),
    ("users", "All Users", "fa-users"),
    ("admin", "Administrators", "fa-eye"),
    ("no-one", "No One", "fa-ban"),
];

/// Whether the object of a form may be in a space, whose policy controls
/// then have a space menu when spaces exist (left to PHP).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Spaced {
    Yes,
    No,
}

/// The policies of an object's form.
#[derive(Debug, Clone, Default)]
pub(crate) struct Policies {
    /// The policies `loadPage()` lists, sorted.
    listed: Vec<Policy>,
    /// The posted values the object doesn't list, which `getOptions()`
    /// adds to their own control only.
    submitted: Vec<String>,
    /// The posted values no handle describes (custom policies which don't
    /// exist, object policies whose rule doesn't exist or doesn't apply),
    /// which their control shows without a label and doesn't list.
    unknown: Vec<String>,
}

/// Whether the custom policy `phid` exists.
pub(crate) async fn custom_policy_exists<S: WebState>(
    state: &S,
    phid: &str,
) -> Result<bool, PageError> {
    let database = state.database();
    let sql = format!(
        "SELECT 1 FROM {} WHERE phid = ?",
        database.table("policy", "policy")
    );
    Ok(phab_db::sqlx::query(&sql)
        .bind(phid)
        .fetch_optional(database.pool())
        .await
        .map_err(DbError::from)?
        .is_some())
}

/// Whether the project `phid` exists.
pub(crate) async fn project_exists<S: WebState>(state: &S, phid: &str) -> Result<bool, PageError> {
    let database = state.database();
    let sql = format!(
        "SELECT 1 FROM {} WHERE phid = ?",
        database.table("project", "project")
    );
    Ok(phab_db::sqlx::query(&sql)
        .bind(phid)
        .fetch_optional(database.pool())
        .await
        .map_err(DbError::from)?
        .is_some())
}

/// `getDefaultLimit()` of the projects the viewer is a member of.
const DEFAULT_PROJECTS: usize = 5;

/// Whether a setting holds favorites: an array with items.
fn has_favorites(value: Option<&Value>) -> bool {
    match value {
        Some(Value::Array(items)) => !items.is_empty(),
        Some(Value::Object(items)) => !items.is_empty(),
        _ => false,
    }
}

impl Policies {
    /// The policies of an object whose policies are `values`, with the
    /// object policies of its rules (`obj.<key>`, the name and the icon).
    pub(crate) async fn load<S: WebState>(
        state: &S,
        viewer: &WebUser,
        values: &[&str],
        rules: &[(&str, &str, &str)],
    ) -> Result<Self, PageError> {
        Self::load_in(state, viewer, values, rules, Spaced::Yes).await
    }

    /// [`Self::load()`] where values naming projects which don't exist
    /// (a form posted with one, which PHP refuses) aren't listed: PHP's
    /// control keeps such a value without an option for it.
    pub(crate) async fn load_with_missing_projects<S: WebState>(
        state: &S,
        viewer: &WebUser,
        values: &[&str],
        rules: &[(&str, &str, &str)],
    ) -> Result<Self, PageError> {
        let mut kept = Vec::new();
        let mut unknown = Vec::new();
        for value in values {
            if Phid::new(*value).phid_type() == PhidType::PROJECT
                && !project_exists(state, value).await?
            {
                unknown.push((*value).to_owned());
            } else {
                kept.push(*value);
            }
        }
        let mut policies = Self::load(state, viewer, &kept, rules).await?;
        policies.unknown = unknown;
        Ok(policies)
    }

    /// [`Self::load()`] for an object which isn't in a space (spaces
    /// themselves): its controls have no space menu
    /// (`buildSpacesControl()`), whether spaces exist or not.
    pub(crate) async fn load_unspaced<S: WebState>(
        state: &S,
        viewer: &WebUser,
        values: &[&str],
    ) -> Result<Self, PageError> {
        Self::load_in(state, viewer, values, &[], Spaced::No).await
    }

    async fn load_in<S: WebState>(
        state: &S,
        viewer: &WebUser,
        values: &[&str],
        rules: &[(&str, &str, &str)],
        spaced: Spaced,
    ) -> Result<Self, PageError> {
        let database = state.database();
        let config = state.config();
        if spaced == Spaced::Yes && crate::hovercard::spaces_exist(state).await? {
            return Err(PageError::Fallback("policy controls with spaces"));
        }
        // `loadObjectPolicyPHIDs()`: a logged-out visitor has no projects
        // nor a user policy of their own.
        let projects = if viewer.is_anonymous() {
            Vec::new()
        } else {
            let preferences = phab_app_settings::preferences::load(database, &viewer.user.phid)
                .await
                .map_err(|error| PageError::Internal(Box::new(error)))?;
            let globals = phab_app_settings::preferences::load_global(database)
                .await
                .map_err(|error| PageError::Internal(Box::new(error)))?;
            if has_favorites(preferences.values.get("policy.favorites"))
                || has_favorites(
                    globals
                        .as_ref()
                        .and_then(|globals| globals.get("policy.favorites")),
                )
            {
                return Err(PageError::Fallback("favorite policy projects"));
            }
            default_projects(state, viewer).await?
        };
        let mut wanted: Vec<String> = projects
            .iter()
            .map(|project| project.phid.as_str().to_owned())
            .collect();
        if !viewer.is_anonymous() {
            wanted.push(viewer.user.phid.as_str().to_owned());
        }
        wanted.extend(values.iter().map(|value| (*value).to_owned()));
        let show_public = config
            .value("policy.allow-public")
            .is_some_and(phab_core::php::is_truthy);
        for (phid, ..) in GLOBAL {
            if phid != "public" || show_public {
                wanted.push(phid.to_owned());
            }
        }
        let object_rules: Vec<(String, &str, &str)> = rules
            .iter()
            .map(|(key, name, icon)| (format!("obj.{key}"), *name, *icon))
            .collect();
        wanted.extend(object_rules.iter().map(|(key, ..)| key.clone()));
        let mut unique = Vec::new();
        for phid in wanted {
            if !unique.contains(&phid) {
                unique.push(phid);
            }
        }

        // `loadPage()`: the global and object policies, then the handles
        // and the custom policies.
        let mut policies = Vec::new();
        let mut rest = Vec::new();
        for phid in unique {
            if let Some((_, name, icon)) = GLOBAL.iter().find(|(global, ..)| *global == phid) {
                policies.push(Policy {
                    phid,
                    kind: Kind::Global,
                    name: (*name).to_owned(),
                    icon: (*icon).to_owned(),
                });
            } else if let Some((_, name, icon)) = object_rules.iter().find(|(key, ..)| *key == phid)
            {
                policies.push(Policy {
                    phid,
                    kind: Kind::Object,
                    name: (*name).to_owned(),
                    icon: (*icon).to_owned(),
                });
            } else {
                rest.push(Phid::new(phid));
            }
        }
        policies.extend(handle_policies(state, viewer, &rest, &projects).await?);
        // `msort()`, stable.
        policies.sort_by_cached_key(Policy::sort_key);
        Ok(Self {
            listed: policies,
            submitted: Vec::new(),
            unknown: Vec::new(),
        })
    }

    /// The policies of the form of a refused post: those of the object
    /// whose stored policies are `stored`, with the `posted` values it
    /// doesn't list, which the control adds from their handles
    /// (`getOptions()`, after the sorted ones): custom policies and
    /// projects, whose place doesn't depend on that order (a custom policy
    /// is its group's only option, projects are sorted by name). Other
    /// values go to PHP.
    pub(crate) async fn load_submitted<S: WebState>(
        state: &S,
        viewer: &WebUser,
        (stored, posted): (&[&str], &[&str]),
        rules: &[(&str, &str, &str)],
    ) -> Result<Self, PageError> {
        Self::load_submitted_in(state, viewer, (stored, posted), rules, Spaced::Yes).await
    }

    /// [`Self::load_submitted()`] for an object which isn't in a space
    /// ([`Self::load_unspaced()`]).
    pub(crate) async fn load_submitted_unspaced<S: WebState>(
        state: &S,
        viewer: &WebUser,
        (stored, posted): (&[&str], &[&str]),
    ) -> Result<Self, PageError> {
        Self::load_submitted_in(state, viewer, (stored, posted), &[], Spaced::No).await
    }

    async fn load_submitted_in<S: WebState>(
        state: &S,
        viewer: &WebUser,
        (stored, posted): (&[&str], &[&str]),
        rules: &[(&str, &str, &str)],
        spaced: Spaced,
    ) -> Result<Self, PageError> {
        let mut policies = Self::load_in(state, viewer, stored, rules, spaced).await?;
        let mut wanted = stored.to_vec();
        let mut unknown = Vec::new();
        for value in posted {
            let listed = policies.listed.iter().any(|policy| policy.phid == *value);
            if listed || wanted.contains(value) || unknown.contains(&(*value).to_owned()) {
                continue;
            }
            if value.starts_with("obj.") {
                // The object policies the object has are listed; those
                // whose rule doesn't exist have no handle.
                if phab_app_differential::edit::is_unknown_object_policy(value) {
                    unknown.push((*value).to_owned());
                    continue;
                }
                return Err(PageError::Fallback("a policy value the form doesn't list"));
            }
            match Phid::new(*value).phid_type() {
                PhidType::POLICY if !custom_policy_exists(state, value).await? => {
                    unknown.push((*value).to_owned());
                }
                PhidType::POLICY | PhidType::PROJECT => wanted.push(value),
                _ => return Err(PageError::Fallback("a policy value the form doesn't list")),
            }
        }
        if wanted.len() != stored.len() {
            policies = Self::load_in(state, viewer, &wanted, rules, spaced).await?;
            policies.submitted = wanted[stored.len()..]
                .iter()
                .map(|value| (*value).to_owned())
                .collect();
        }
        policies.unknown = unknown;
        Ok(policies)
    }

    /// `getOptions()` of the control of `capability` whose value is
    /// `value`: the groups, in order, with their options.
    pub(crate) fn groups(
        &self,
        capability: &str,
        value: &str,
    ) -> Result<Vec<(&'static str, Vec<PolicyChoice>)>, PageError> {
        let listed = self.listed.iter().any(|policy| policy.phid == value);
        if !listed && !self.unknown.iter().any(|unknown| unknown == value) {
            return Err(PageError::Fallback("a policy value the form doesn't list"));
        }
        let choice = |policy: &Policy| PolicyChoice {
            key: policy.phid.clone(),
            name: policy.name.clone(),
            icon: policy.icon.clone(),
            sort: Some(policy.name.to_lowercase()),
        };
        let mut groups: Vec<(Kind, Vec<PolicyChoice>)> = Vec::new();
        for kind in [
            Kind::Global,
            Kind::Object,
            Kind::User,
            Kind::Custom,
            Kind::Project,
        ] {
            let mut choices: Vec<PolicyChoice> = self
                .listed
                .iter()
                .filter(|policy| policy.kind == kind)
                // Only the view capability may be public.
                .filter(|policy| policy.phid != "public" || capability == "view")
                .filter(|policy| kind != Kind::Custom || policy.phid == value)
                .filter(|policy| !self.submitted.contains(&policy.phid) || policy.phid == value)
                .map(choice)
                .collect();
            match kind {
                Kind::Project => {
                    // `isort()`, stable.
                    choices.sort_by(|left, right| left.sort.cmp(&right.sort));
                    choices.push(PolicyChoice {
                        key: "select:project".to_owned(),
                        name: "Other Project...".to_owned(),
                        icon: "fa-search".to_owned(),
                        sort: None,
                    });
                }
                Kind::Custom if choices.is_empty() => choices.push(PolicyChoice {
                    key: "select:custom".to_owned(),
                    name: "Custom Policy...".to_owned(),
                    icon: "fa-certificate".to_owned(),
                    sort: None,
                }),
                _ => {}
            }
            if !choices.is_empty() {
                groups.push((kind, choices));
            }
        }
        Ok(groups
            .into_iter()
            .map(|(kind, choices)| (kind.key(), choices))
            .collect())
    }
}

/// The active projects the viewer is a member of, by name (in the column's
/// collation, `PhabricatorProjectQuery`'s default order), up to
/// [`DEFAULT_PROJECTS`] the viewer can see.
async fn default_projects<S: WebState>(
    state: &S,
    viewer: &WebUser,
) -> Result<Vec<Project>, PageError> {
    let database = state.database();
    // `PhabricatorProjectQuery`'s default order: by name, in the
    // column's collation, which decides which projects the limit keeps.
    let sql = format!(
        "SELECT e.src FROM {} e JOIN {} p ON p.phid = e.src \
         WHERE e.type = ? AND e.dst = ? ORDER BY p.name ASC",
        database.table("project", "edge"),
        database.table("project", "project")
    );
    let rows = phab_db::sqlx::query(&sql)
        .bind(phab_db::edges::PROJECT_MATERIALIZED_MEMBER)
        .bind(viewer.user.phid.as_str())
        .fetch_all(database.pool())
        .await
        .map_err(DbError::from)?;
    let phids = rows
        .iter()
        .map(|row| phab_db::rows::text(row, "src").map(Phid::new))
        .collect::<Result<Vec<_>, _>>()?;
    let mut loaded = phab_app_project::storage::load_by_phid(database, &phids).await?;
    let mut projects = Vec::with_capacity(loaded.len());
    for phid in &phids {
        if let Some(index) = loaded.iter().position(|project| project.phid == *phid) {
            projects.push(loaded.swap_remove(index));
        }
    }
    // Subprojects and their parents are listed as root projects are (a
    // parent's materialized members are its subprojects'); the policy
    // query drops those whose ancestors the viewer can't see.
    projects.retain(|project| !project.is_milestone() && !project.is_archived());
    let (mut projects, _) = phab_app_project::policy::visible_projects(
        database,
        state.config(),
        &viewer.user.viewer(),
        projects,
        state.now(),
    )
    .await
    .map_err(|error| PageError::Internal(Box::new(error)))?;
    projects.truncate(DEFAULT_PROJECTS);
    Ok(projects)
}

/// The policies of users, projects and custom policies
/// (`newFromPolicyAndHandle()`, and the custom policies' rows).
async fn handle_policies<S: WebState>(
    state: &S,
    viewer: &WebUser,
    phids: &[Phid],
    known: &[Project],
) -> Result<Vec<Policy>, PageError> {
    let database = state.database();
    let mut policies = Vec::new();
    let users: Vec<Phid> = phids
        .iter()
        .filter(|phid| phid.phid_type() == PhidType::USER)
        .cloned()
        .collect();
    let loaded = phab_auth::user::load_users_by_phid(database, &users).await?;
    let projects: Vec<Phid> = phids
        .iter()
        .filter(|phid| phid.phid_type() == PhidType::PROJECT)
        .filter(|phid| !known.iter().any(|project| project.phid == **phid))
        .cloned()
        .collect();
    let others = phab_app_project::storage::load_by_phid(database, &projects).await?;
    let (others, _) = phab_app_project::policy::visible_projects(
        database,
        state.config(),
        &viewer.user.viewer(),
        others,
        state.now(),
    )
    .await
    .map_err(|error| PageError::Internal(Box::new(error)))?;
    let icons = phab_app_project::typeahead::Icons::load(state.config());
    for phid in phids {
        match phid.phid_type() {
            PhidType::USER => {
                let user = loaded
                    .iter()
                    .find(|user| user.phid == *phid)
                    .ok_or(PageError::Fallback("policies of users who don't exist"))?;
                policies.push(Policy {
                    phid: phid.as_str().to_owned(),
                    kind: Kind::User,
                    name: if user.real_name.is_empty() {
                        user.user_name.clone()
                    } else {
                        format!("{} ({})", user.user_name, user.real_name)
                    },
                    icon: "fa-user".to_owned(),
                });
            }
            PhidType::PROJECT => {
                let project = known
                    .iter()
                    .chain(others.iter())
                    .find(|project| project.phid == *phid)
                    .ok_or(PageError::Fallback(
                        "policies of projects the viewer can't see",
                    ))?;
                if project.is_milestone() {
                    return Err(PageError::Fallback("policies of milestones"));
                }
                let Some(Value::String(icon)) = icons.display_icon(project) else {
                    return Err(PageError::Fallback("unusual project icons"));
                };
                policies.push(Policy {
                    phid: phid.as_str().to_owned(),
                    kind: Kind::Project,
                    name: project.name.clone(),
                    icon,
                });
            }
            _ if phid.as_str().starts_with("PHID-PLCY-") => {
                let sql = format!(
                    "SELECT 1 FROM {} WHERE phid = ?",
                    database.table("policy", "policy")
                );
                let exists = phab_db::sqlx::query(&sql)
                    .bind(phid.as_str())
                    .fetch_optional(database.pool())
                    .await
                    .map_err(DbError::from)?
                    .is_some();
                if !exists {
                    return Err(PageError::Fallback("custom policies which don't exist"));
                }
                policies.push(Policy {
                    phid: phid.as_str().to_owned(),
                    kind: Kind::Custom,
                    name: "Custom Policy".to_owned(),
                    icon: "fa-certificate".to_owned(),
                });
            }
            _ => return Err(PageError::Fallback("policies Rust can't describe")),
        }
    }
    Ok(policies)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn policy(phid: &str, kind: Kind, name: &str) -> Policy {
        Policy {
            phid: phid.to_owned(),
            kind,
            name: name.to_owned(),
            icon: "fa-user".to_owned(),
        }
    }

    #[test]
    fn policies_sort_by_type_then_name() {
        let mut policies = [
            policy("PHID-PROJ-b", Kind::Project, "beta"),
            policy("no-one", Kind::Global, "No One"),
            policy("PHID-PLCY-a", Kind::Custom, "Custom Policy"),
            policy("users", Kind::Global, "All Users"),
            policy("obj.subscriptions.subscribers", Kind::Object, "Subscribers"),
            policy("obj.differential.reviewers", Kind::Object, "Reviewers"),
            policy("PHID-USER-a", Kind::User, "alice"),
        ];
        policies.sort_by_cached_key(Policy::sort_key);
        let phids: Vec<&str> = policies.iter().map(|policy| policy.phid.as_str()).collect();
        assert_eq!(
            phids,
            [
                "users",
                "no-one",
                "obj.differential.reviewers",
                "obj.subscriptions.subscribers",
                "PHID-USER-a",
                "PHID-PLCY-a",
                "PHID-PROJ-b",
            ]
        );
    }

    #[test]
    fn controls_list_their_custom_policy_or_a_placeholder() {
        let policies = Policies {
            submitted: Vec::new(),
            unknown: Vec::new(),
            listed: vec![
                policy("public", Kind::Global, "Public (No Login Required)"),
                policy("users", Kind::Global, "All Users"),
                policy("PHID-PLCY-view", Kind::Custom, "Custom Policy"),
                policy("PHID-PROJ-b", Kind::Project, "beta"),
                policy("PHID-PROJ-a", Kind::Project, "Alpha"),
            ],
        };
        let groups = policies.groups("view", "PHID-PLCY-view").unwrap();
        let keys: Vec<(&str, Vec<&str>)> = groups
            .iter()
            .map(|(kind, choices)| {
                (
                    *kind,
                    choices.iter().map(|choice| choice.key.as_str()).collect(),
                )
            })
            .collect();
        assert_eq!(
            keys,
            [
                ("global", vec!["public", "users"]),
                ("custom", vec!["PHID-PLCY-view"]),
                (
                    "project",
                    vec!["PHID-PROJ-a", "PHID-PROJ-b", "select:project"]
                ),
            ]
        );
        let groups = policies.groups("edit", "users").unwrap();
        assert_eq!(groups[0].1.len(), 1, "no public edit policy");
        assert_eq!(groups[1].1[0].key, "select:custom");
        assert_eq!(groups[1].1[0].sort, None);
        assert!(policies.groups("edit", "PHID-USER-x").is_err());
    }
}
