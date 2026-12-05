//! Policy names and explanations (`PhabricatorPolicy`), and
//! `/policy/explain/<phid>/<capability>/` (`PhabricatorPolicyExplainController`)
//! for applications. Other objects have special rules, extended policies
//! and spaces Rust doesn't describe, and go to PHP.

use std::collections::HashMap;
use std::fmt::Write as _;
use std::sync::Arc;

use axum::extract::{Path, State};
use axum::http::Uri;
use phab_core::Phid;
use phab_db::rows;
use phab_policy::loader::{self, NoExtendedObjects};
use phab_policy::{ApplicationPolicies, Capability};
use serde_json::Value;

use super::catalog::{self, Application};
use super::{Body, Link, PageBuilder, Section, SystemPage, no_query};
use crate::diff_html::escape;
use crate::error::PageError;
use crate::harbormaster::{self, Scope};
use crate::response::Page;
use crate::state::WebState;
use crate::viewer::WebUser;

/// `PhabricatorPolicyApplication`.
pub(crate) const APPLICATION: &str = "PhabricatorPolicyApplication";

/// A policy, as the pages show it.
#[derive(Debug, Clone)]
pub(crate) struct Described {
    /// `getShortName()`.
    pub(crate) short_name: String,
    /// `getIcon()`.
    pub(crate) icon: &'static str,
    /// `getPolicyExplanation()`.
    pub(crate) explanation: String,
    /// Custom policies have rules Rust doesn't show.
    pub(crate) is_custom: bool,
}

impl Described {
    /// `PhabricatorPolicyRef::newCapabilityLink()`: the policy's name,
    /// linking to its explanation.
    pub(crate) fn capability_link(&self, object: &str, capability: &str) -> String {
        format!(
            "<a href=\"/policy/explain/{}/{}/\"><span class=\"fa {}\" aria-hidden=\"true\">\
             </span> {}</a>",
            escape(object),
            escape(capability),
            self.icon,
            escape(&self.short_name)
        )
    }
}

/// `PhabricatorPolicyQuery` and `PhabricatorPolicy::getPolicyExplanation()`
/// of each of `identifiers`.
pub(crate) async fn describe<S: WebState>(
    state: &S,
    viewer: &WebUser,
    identifiers: &[String],
) -> Result<HashMap<String, Described>, PageError> {
    let objects: Vec<Phid> = identifiers
        .iter()
        .filter(|identifier| identifier.starts_with("PHID-"))
        .filter(|identifier| matches!(identifier.get(5..9), Some("PROJ" | "USER")))
        .map(Phid::new)
        .collect();
    let handles = if objects.is_empty() {
        HashMap::new()
    } else {
        harbormaster::load_handles(state, &Scope::new(state, viewer), &objects).await?
    };
    let mut described = HashMap::new();
    for identifier in identifiers {
        let (short_name, icon, explanation, is_custom) = match identifier.as_str() {
            "public" => (
                "Public".to_owned(),
                "fa-globe",
                "This object is public and can be viewed by anyone, even if they do not have \
                 an account on this server."
                    .to_owned(),
                false,
            ),
            "users" => (
                "All Users".to_owned(),
                "fa-users",
                "Logged in users can take this action.".to_owned(),
                false,
            ),
            "admin" => (
                "Administrators".to_owned(),
                "fa-eye",
                "Administrators can take this action.".to_owned(),
                false,
            ),
            "no-one" => (
                "No One".to_owned(),
                "fa-ban",
                "By default, no one can take this action.".to_owned(),
                false,
            ),
            other if other.get(5..9) == Some("PROJ") => {
                let handle = harbormaster::handle(&handles, &Phid::new(other));
                (
                    handle.name.clone(),
                    "fa-briefcase",
                    if handle.uri.is_some() {
                        format!(
                            "Members of the project \"{}\" can take this action.",
                            handle.full_name
                        )
                    } else {
                        "Members of a particular project can take this action. (You can not see \
                         this object, so the name of this project is restricted.)"
                            .to_owned()
                    },
                    false,
                )
            }
            other if other.get(5..9) == Some("USER") => {
                let handle = harbormaster::handle(&handles, &Phid::new(other));
                (
                    handle.full_name.clone(),
                    "fa-user",
                    format!("{} can take this action.", handle.full_name),
                    false,
                )
            }
            other if other.get(5..9) == Some("PLCY") => (
                "Custom Policy".to_owned(),
                "fa-certificate",
                "This object has a custom policy controlling who can take this action.".to_owned(),
                true,
            ),
            _ => return Err(PageError::Fallback("an unusual policy")),
        };
        described.insert(
            identifier.clone(),
            Described {
                short_name,
                icon,
                explanation,
                is_custom,
            },
        );
    }
    Ok(described)
}

/// Whether the viewer can edit an application (configure its policies).
pub(crate) async fn can_edit_application<S: WebState>(
    state: &S,
    viewer: &WebUser,
    application: &Application,
) -> Result<bool, PageError> {
    let config = state.config();
    let subject =
        ApplicationPolicies::from_config(config).subject(&application.class, config.allow_public());
    let as_viewer = viewer.user.viewer();
    let facts = loader::load_facts(
        state.database(),
        config,
        &as_viewer,
        &[&subject],
        &NoExtendedObjects,
        state.now(),
    )
    .await
    .map_err(|error| PageError::Internal(Box::new(error)))?;
    phab_policy::filter::has_capability(&as_viewer, &subject, Capability::EDIT, &facts)
        .map_err(|error| PageError::Internal(Box::new(error)))
}

/// `PhabricatorPolicyCapability::getCapabilityName()`.
fn capability_name(application: &Application, capability: &str) -> String {
    match capability {
        "view" => "Can View".to_owned(),
        "edit" => "Can Edit".to_owned(),
        other => application
            .capabilities
            .iter()
            .find(|custom| custom.key == other)
            .and_then(|custom| custom.label.clone())
            .unwrap_or_else(|| other.to_owned()),
    }
}

/// `GET /policy/explain/<phid>/<capability>/`.
pub(crate) async fn explain<S: WebState>(
    State(state): State<Arc<S>>,
    viewer: WebUser,
    Path((phid, capability)): Path<(String, String)>,
    uri: Uri,
) -> Result<Page<SystemPage>, PageError> {
    viewer.require_application(&*state, APPLICATION).await?;
    no_query(&uri)?;
    let state = state.as_ref();
    let Some(class) = phid.strip_prefix("PHID-APPS-") else {
        return Err(PageError::Fallback("the policies of an object not ported"));
    };
    // `PhabricatorObjectQuery`: applications the viewer can see.
    let application = catalog::application(class).ok_or(PageError::NotFound)?;
    if !viewer
        .can_view_applications(state, &[class])
        .await?
        .first()
        .copied()
        .unwrap_or(false)
    {
        return Err(PageError::NotFound);
    }
    if !super::applications::capabilities(application)
        .iter()
        .any(|(key, _)| *key == capability)
    {
        return Err(PageError::NotFound);
    }
    let config = state.config();
    let policies = ApplicationPolicies::from_config(config);
    let identifier = super::applications::application_policy(
        application,
        &policies,
        &capability,
        config.allow_public(),
    );
    let described = describe(state, &viewer, std::slice::from_ref(&identifier)).await?;
    let policy = &described[&identifier];
    if policy.is_custom {
        // `PhabricatorPolicyRulesView`.
        return Err(PageError::Fallback("the rules of a custom policy"));
    }
    let body = format!(
        "<p><strong>{}:</strong> {}</p><p>In detail, this means that these users can take \
         this action, provided they pass all of the checks described above first:</p>\
         <ul><li>{}</li></ul>",
        escape(&capability_name(application, &capability)),
        escape(&policy.short_name),
        escape(&policy.explanation)
    );
    let done = application
        .base_uri
        .clone()
        .unwrap_or_else(|| "/".to_owned());
    Ok(
        PageBuilder::new(format!("Policy Details: {}", application.name))
            .icon("fa-lock")
            .section(Section::new("Object Policy", Body::Html(body)))
            .side(Link::new("Done", done).icon("fa-check"))
            .build(state, &viewer, &uri),
    )
}

/// `getRuleDescription()` of the `PhabricatorPolicyRule` classes, and
/// whether their value is a tokenizer's PHIDs
/// (`getRequiredHandlePHIDsForSummary()`).
const RULE_DESCRIPTIONS: &[(&str, &str, bool)] = &[
    ("PhabricatorUsersPolicyRule", "users", true),
    (
        "PhabricatorAdministratorsPolicyRule",
        "administrators",
        false,
    ),
    (
        "PhabricatorProjectsPolicyRule",
        "members of any project",
        true,
    ),
    (
        "PhabricatorProjectsAllPolicyRule",
        "members of all projects",
        true,
    ),
    ("PhabricatorLunarPhasePolicyRule", "when the moon", false),
    (
        "PhabricatorSubscriptionsSubscribersPolicyRule",
        "subscribers",
        false,
    ),
    (
        "PhabricatorProjectMembersPolicyRule",
        "members of project",
        false,
    ),
    (
        "PhabricatorDifferentialReviewersPolicyRule",
        "reviewers",
        false,
    ),
    (
        "PhabricatorCalendarEventHostPolicyRule",
        "event host",
        false,
    ),
    (
        "PhabricatorCalendarEventInviteesPolicyRule",
        "event invitees",
        false,
    ),
];

/// A custom policy (`PHID-PLCY-...`): its rules and default action, or
/// `None` if there is no such policy (`PhabricatorPolicyQuery`).
pub(crate) async fn load_custom<S: WebState>(
    state: &S,
    phid: &str,
) -> Result<Option<(Value, String)>, PageError> {
    let database = state.database();
    let sql = format!(
        "SELECT rules, defaultAction FROM {} WHERE phid = ?",
        database.table("policy", "policy")
    );
    let row = phab_db::sqlx::query(&sql)
        .bind(phid)
        .fetch_optional(database.pool())
        .await
        .map_err(phab_db::DbError::from)?;
    let Some(row) = row else {
        return Ok(None);
    };
    Ok(Some((
        rows::json(&row, "rules")?,
        rows::text(&row, "defaultAction")?,
    )))
}

/// A rule of a custom policy, as the rules view shows it.
struct ShownRule<'a> {
    action: &'a str,
    description: &'static str,
    /// The objects of a tokenizer's value, shown as handles.
    phids: Option<Vec<Phid>>,
    /// Any other value, as HTML.
    text: String,
}

/// The rules of a custom policy as the rules view shows them, or PHP's
/// for rules of classes PHP doesn't have (on which it fails) and values it
/// would render other than as text.
fn shown_rules(rules: &Value) -> Result<Vec<ShownRule<'_>>, PageError> {
    let unusual = || PageError::Fallback("an unusual custom policy");
    let rules = rules.as_array().ok_or_else(unusual)?;
    let mut shown = Vec::with_capacity(rules.len());
    for rule in rules {
        let class = rule
            .get("rule")
            .and_then(Value::as_str)
            .ok_or_else(unusual)?;
        let &(_, description, tokenizer) = RULE_DESCRIPTIONS
            .iter()
            .find(|(known, ..)| *known == class)
            .ok_or_else(unusual)?;
        let action = rule
            .get("action")
            .and_then(Value::as_str)
            .ok_or_else(unusual)?;
        let value = rule.get("value").unwrap_or(&Value::Null);
        let (phids, text) = match value {
            Value::Array(list) if tokenizer && !list.is_empty() => {
                let phids = list
                    .iter()
                    .map(|phid| phid.as_str().map(Phid::new))
                    .collect::<Option<Vec<_>>>()
                    .ok_or_else(unusual)?;
                (Some(phids), String::new())
            }
            Value::Null => (None, String::new()),
            Value::Array(list) if list.is_empty() => (None, String::new()),
            Value::String(text) if !tokenizer => (None, escape(text)),
            _ => return Err(unusual()),
        };
        shown.push(ShownRule {
            action,
            description,
            phids,
            text,
        });
    }
    Ok(shown)
}

/// `PhabricatorPolicyRulesView` in PHP's markup: the rules, their handle
/// lists (inline `PHUIHandleListView`s) and the default action.
pub(crate) struct RulesView {
    rules: Vec<(String, &'static str, Option<Vec<Phid>>, String)>,
    default_action: String,
    handles: crate::revision_view::Handles,
}

impl RulesView {
    /// Loads the handles of the rules.
    pub(crate) async fn load<S: WebState>(
        state: &S,
        viewer: &WebUser,
        rules: &Value,
        default_action: &str,
    ) -> Result<Self, PageError> {
        let shown = shown_rules(rules)?;
        let objects: Vec<Phid> = shown
            .iter()
            .filter_map(|rule| rule.phids.as_ref())
            .flatten()
            .cloned()
            .collect();
        let handles = crate::revision_view::load_handles(state, viewer, &objects).await?;
        Ok(Self {
            rules: shown
                .into_iter()
                .map(|rule| {
                    (
                        rule.action.to_owned(),
                        rule.description,
                        rule.phids,
                        rule.text,
                    )
                })
                .collect(),
            default_action: default_action.to_owned(),
            handles,
        })
    }

    /// `render()`.
    pub(crate) fn render(
        &self,
        resources: &mut crate::phui::Resources,
    ) -> Result<String, PageError> {
        use crate::phui::views::Icon;
        resources.require("policy-transaction-detail-css");
        let mut html =
            "<p class=\"policy-transaction-detail-intro\">These rules are processed in order:</p>"
                .to_owned();
        for (action, description, phids, text) in &self.rules {
            let icon = if action == "allow" {
                "fa-check-circle green"
            } else {
                "fa-minus-circle red"
            };
            // `ucfirst()`.
            let mut verb = action.clone();
            if let Some(first) = verb.get_mut(0..1) {
                first.make_ascii_uppercase();
            }
            let icon = Icon {
                text: Some(format!("{verb} {description}")),
                ..Icon::new(icon)
            }
            .render(resources);
            let value = match phids {
                Some(phids) => {
                    let links = phids
                        .iter()
                        .map(|phid| self.handles.hovercard(resources, phid, None))
                        .collect::<Result<Vec<_>, _>>()?;
                    format!("<span class=\"\">{}</span>", links.join(", "))
                }
                None => text.clone(),
            };
            let _ = write!(
                html,
                "<div class=\"policy-transaction-detail-row\">{icon}{value}</div>"
            );
        }
        let _ = write!(
            html,
            "<p class=\"policy-transaction-detail-end\">If no rules match, <b>{}</b> all other \
             users.</p>",
            escape(&self.default_action)
        );
        Ok(html)
    }
}

/// `PhabricatorPolicyRulesView`: the rules of a custom policy, in order,
/// with what they apply to, and its default action. Rules of classes PHP
/// doesn't have (on which it fails) and values it would render other than
/// as text go to PHP.
pub(crate) async fn rules_html<S: WebState>(
    state: &S,
    viewer: &WebUser,
    rules: &Value,
    default_action: &str,
) -> Result<String, PageError> {
    let shown = shown_rules(rules)?;
    let objects: Vec<Phid> = shown
        .iter()
        .filter_map(|rule| rule.phids.as_ref())
        .flatten()
        .cloned()
        .collect();
    let handles = if objects.is_empty() {
        HashMap::new()
    } else {
        harbormaster::load_handles(state, &Scope::new(state, viewer), &objects).await?
    };
    let mut html =
        "<p class=\"policy-transaction-detail-intro\">These rules are processed in order:</p>"
            .to_owned();
    for rule in shown {
        let icon = if rule.action == "allow" {
            "fa-check-circle green"
        } else {
            "fa-minus-circle red"
        };
        // `ucfirst()`.
        let mut verb = rule.action.to_owned();
        if let Some(first) = verb.get_mut(0..1) {
            first.make_ascii_uppercase();
        }
        let value = match &rule.phids {
            Some(phids) => phids
                .iter()
                .map(|phid| harbormaster::handle(&handles, phid).short_link_html())
                .collect::<Vec<_>>()
                .join(", "),
            None => rule.text,
        };
        let _ = write!(
            html,
            "<div class=\"policy-transaction-detail-row\"><span class=\"fa {icon}\" \
             aria-hidden=\"true\"></span> {} {}",
            escape(&verb),
            rule.description
        );
        if !value.is_empty() {
            let _ = write!(html, " <span>{value}</span>");
        }
        html.push_str("</div>");
    }
    let _ = write!(
        html,
        "<p class=\"policy-transaction-detail-end\">If no rules match, <b>{}</b> all other \
         users.</p>",
        escape(default_action)
    );
    Ok(html)
}
