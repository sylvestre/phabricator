//! `policy.create` (moz-extensions `CreatePolicyConduitAPIMethod`): a new
//! custom policy, which Lisk saves as one `policy` row, without
//! transactions.
//!
//! Ported: policies for revisions (`DREV`), projects (`PROJ`) and users
//! (`USER`), with the rules which can apply to them, types no application
//! has (an `Aphront404Response`, which Conduit answers as an empty
//! dictionary), `PhutilTypeSpec`'s exceptions for scalar values and
//! MySQL's for a missing default action. Left to PHP: the other object
//! types, other values `PhutilTypeSpec` refuses, values with floats, which
//! PHP encodes its own way, and default actions the column refuses.
//!
//! The same rules and storage serve the custom policy dialog of the web
//! interface (`PhabricatorPolicyEditController`), through [`create()`].

use phab_conduit::{ApiRequest, Method, MethodError, MethodFuture};
use phab_core::{Phid, PhidType, php};
use phab_policy::loader::{self, NoExtendedObjects};
use serde_json::{Value, json};

/// How `getValueForStorage()` stores a rule's value.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Storage {
    /// `PhutilTypeSpec` checks a `list<string>`, `array_values()` stores it,
    /// and an empty list has no effect.
    Strings,
    /// The value as given, which always has an effect.
    AsGiven,
}

/// The concrete `PhabricatorPolicyRule` classes, their storage and the
/// object types `canApplyToObject()` accepts (`None` for every object).
const RULES: &[(&str, Storage, Option<&[&str]>)] = &[
    ("PhabricatorUsersPolicyRule", Storage::Strings, None),
    (
        "PhabricatorAdministratorsPolicyRule",
        Storage::AsGiven,
        None,
    ),
    ("PhabricatorProjectsPolicyRule", Storage::Strings, None),
    ("PhabricatorProjectsAllPolicyRule", Storage::Strings, None),
    ("PhabricatorLunarPhasePolicyRule", Storage::AsGiven, None),
    // `PhabricatorSubscribableInterface`.
    (
        "PhabricatorSubscriptionsSubscribersPolicyRule",
        Storage::AsGiven,
        Some(&["DREV", "CEVT", "HRUL", "CMIT", "HMCP", "FILE"]),
    ),
    (
        "PhabricatorProjectMembersPolicyRule",
        Storage::AsGiven,
        Some(&["PROJ"]),
    ),
    (
        "PhabricatorDifferentialReviewersPolicyRule",
        Storage::AsGiven,
        Some(&["DREV"]),
    ),
    (
        "PhabricatorCalendarEventHostPolicyRule",
        Storage::AsGiven,
        Some(&["CEVT"]),
    ),
    (
        "PhabricatorCalendarEventInviteesPolicyRule",
        Storage::AsGiven,
        Some(&["CEVT"]),
    ),
];

/// The object types ported, with the application of their PHID type.
pub const OBJECT_TYPES: &[(&str, &str)] = &[
    ("DREV", "PhabricatorDifferentialApplication"),
    ("PROJ", "PhabricatorProjectApplication"),
    ("USER", "PhabricatorPeopleApplication"),
    ("REPO", "PhabricatorDiffusionApplication"),
    ("CMIT", "PhabricatorDiffusionApplication"),
    ("HMCP", "PhabricatorHarbormasterApplication"),
    ("DSHB", "PhabricatorDashboardApplication"),
];

/// Every PHID type of the install (`PhabricatorPHIDType::getAllTypes()`,
/// Phabricator's and moz-extensions'), installed or not.
const PHID_TYPES: &[&str] = &[
    "ABND", "ADEV", "AFTR", "AINT", "AINV", "AKEY", "AMSG", "ANAM", "ANET", "APAS", "APPS", "ASRV",
    "AUTH", "BULK", "CEVT", "CEXP", "CHAL", "CIMP", "CMIT", "CONF", "CXNV", "DCNG", "DIFF", "DREV",
    "DSHB", "DSHP", "EADR", "FILE", "FORM", "FPRV", "HLXS", "HMBA", "HMBB", "HMBD", "HMBT", "HMCL",
    "HMCP", "HMCS", "HRUL", "HWBH", "HWBR", "MTAM", "PANL", "PLCY", "PROJ", "PRTL", "PSET", "REPO",
    "RIDT", "RREF", "RURI", "SPCE", "SSSN", "SYNE", "TRIG", "USER", "XACT", "XIDT", "XUSR",
];

/// The byte length of the `defaultAction` column (`text32`).
const DEFAULT_ACTION_LENGTH: usize = 32;

fn unsupported(what: &'static str) -> MethodError {
    MethodError::Unsupported(what)
}

/// `ERR-INVALID-PARAMETER` with a description.
fn invalid(info: String) -> MethodError {
    MethodError::Conduit {
        code: "ERR-INVALID-PARAMETER".to_owned(),
        info: Some(info),
    }
}

/// A value as Lisk's `phutil_json_encode()` stores it, once PHP decoded
/// it: floats and integers beyond PHP's are left to PHP.
fn storable(value: &Value) -> Result<Value, MethodError> {
    fn is_plain(value: &Value) -> bool {
        match value {
            Value::Number(number) => number.is_i64(),
            Value::Array(items) => items.iter().all(is_plain),
            Value::Object(entries) => entries.values().all(is_plain),
            _ => true,
        }
    }
    if is_plain(value) {
        Ok(php::round_trip(value))
    } else {
        Err(unsupported("values with floats"))
    }
}

/// `getValueForStorage()` and `ruleHasEffect()`.
fn store_value(storage: Storage, value: &Value) -> Result<(Value, bool), MethodError> {
    let value = storable(value)?;
    match storage {
        Storage::AsGiven => Ok((value, true)),
        Storage::Strings => match &value {
            Value::Array(items) if items.iter().all(Value::is_string) => {
                let effect = !items.is_empty();
                Ok((value, effect))
            }
            // `PhutilTypeSpec::check()`'s exception, for scalars (lists and
            // maps of other values are named by their contents).
            Value::Null | Value::Bool(_) | Value::Number(_) | Value::String(_) => {
                let given = match &value {
                    Value::Null => "null",
                    Value::Bool(_) => "bool",
                    Value::Number(number) if number.is_i64() => "int",
                    Value::Number(_) => "float",
                    _ => "string",
                };
                Err(phab_conduit::pager::core_error(format!(
                    "Parameter has invalid type. Expected type 'list<string>', got type \
                     '{given}'."
                )))
            }
            _ => Err(unsupported("rule values which are not lists of strings")),
        },
    }
}

/// `idx($rule, $key)` on a rule given as a dictionary or a list.
fn field<'a>(rule: &'a Value, key: &str) -> Result<Option<&'a Value>, MethodError> {
    match rule {
        Value::Object(entries) => Ok(entries.get(key).filter(|value| !value.is_null())),
        Value::Array(_) => Ok(None),
        // `idx()` takes arrays only.
        _ => Err(unsupported("rules which are not dictionaries")),
    }
}

/// A string field, `''` when missing.
fn text_field<'a>(rule: &'a Value, key: &str) -> Result<&'a str, MethodError> {
    match field(rule, key)? {
        None => Ok(""),
        Some(Value::String(text)) => Ok(text),
        Some(_) => Err(unsupported("rule fields which are not strings")),
    }
}

/// The rule classes which can apply to objects of `object_type`, by
/// `getRuleOrder()`, then library (Phabricator's, then Mozilla's), then
/// name, with their `getRuleDescription()` and
/// their value control (`getValueControlType()`). The lunar phase rule,
/// which Mozilla doesn't use, is left out: policies with it go to PHP.
#[must_use]
pub fn rule_classes(object_type: &str) -> Vec<(&'static str, &'static str, &'static str)> {
    const DESCRIPTIONS: &[(&str, &str, &str, i64)] = &[
        ("PhabricatorUsersPolicyRule", "users", "tokenizer", 100),
        (
            "PhabricatorProjectsPolicyRule",
            "members of any project",
            "tokenizer",
            200,
        ),
        (
            "PhabricatorProjectsAllPolicyRule",
            "members of all projects",
            "tokenizer",
            205,
        ),
        (
            "PhabricatorAdministratorsPolicyRule",
            "administrators",
            "none",
            500,
        ),
        (
            "PhabricatorDifferentialReviewersPolicyRule",
            "reviewers",
            "none",
            500,
        ),
        (
            "PhabricatorProjectMembersPolicyRule",
            "members of project",
            "none",
            500,
        ),
        (
            "PhabricatorSubscriptionsSubscribersPolicyRule",
            "subscribers",
            "none",
            500,
        ),
    ];
    let mut classes: Vec<&(&str, &str, &str, i64)> = DESCRIPTIONS
        .iter()
        .filter(|(class, ..)| {
            RULES.iter().any(|(name, _, types)| {
                name == class && types.is_none_or(|types| types.contains(&object_type))
            })
        })
        .collect();
    // `msort()` is stable over the class map, which lists Phabricator's
    // library before Mozilla's extensions, each by name.
    classes.sort_by_key(|(class, _, _, order)| {
        let is_extension = *class == "PhabricatorDifferentialReviewersPolicyRule";
        (*order, is_extension, *class)
    });
    classes
        .into_iter()
        .map(|(class, description, control, _)| (*class, *description, *control))
        .collect()
}

/// Whether the viewer can see the application of the object type
/// (`PhabricatorPHIDType::getAllInstalledTypes()`).
pub async fn can_see_application(
    request: &ApiRequest<'_>,
    class: &str,
) -> Result<bool, MethodError> {
    let context = request.context;
    let subject = phab_policy::ApplicationPolicies::from_config(&context.config)
        .subject(class, context.config.allow_public());
    let facts = loader::load_facts(
        &context.database,
        &context.config,
        &request.viewer,
        &[&subject],
        &NoExtendedObjects,
        request.now,
    )
    .await?;
    Ok(phab_policy::filter::can_see_application(
        &request.viewer,
        class,
        &facts,
    )?)
}

/// The rules of the request, checked and stored as PHP does, with whether
/// each has an effect.
fn rules(object_type: &str, given: &[Value]) -> Result<Vec<(Value, bool)>, MethodError> {
    let applies = |types: Option<&[&str]>| types.is_none_or(|types| types.contains(&object_type));
    let mut stored = Vec::with_capacity(given.len());
    for rule in given {
        let action = text_field(rule, "action")?;
        if action != "allow" && action != "deny" {
            return Err(invalid(format!("Invalid action '{action}'!")));
        }
        let class = text_field(rule, "rule")?;
        let Some((_, storage, _)) = RULES
            .iter()
            .find(|(name, _, types)| *name == class && applies(*types))
        else {
            return Err(invalid(format!("Invalid rule class '{class}'!")));
        };
        let value = field(rule, "value")?.unwrap_or(&Value::Null);
        let (value, effect) = store_value(*storage, value)?;
        stored.push((
            json!({"action": action, "rule": class, "value": value}),
            effect,
        ));
    }
    Ok(stored)
}

/// `policy.create`.
pub struct PolicyCreate;

impl PolicyCreate {
    async fn run(request: &ApiRequest<'_>) -> Result<Value, MethodError> {
        let object_type = match request.value("objectType") {
            Some(value) if php::is_truthy(value) => value
                .as_str()
                .ok_or_else(|| unsupported("object types which are not strings"))?,
            _ => return Err(invalid("objectType is required.".to_owned())),
        };
        let Some((_, application)) = OBJECT_TYPES
            .iter()
            .find(|(phid_type, _)| *phid_type == object_type)
        else {
            // A type no installed application has: the method returns an
            // `Aphront404Response`, which Conduit encodes as an empty
            // dictionary.
            if !PHID_TYPES.contains(&object_type) {
                return Ok(json!({}));
            }
            return Err(unsupported("object types not ported"));
        };
        if !can_see_application(request, application).await? {
            return Err(unsupported(
                "object types of applications the viewer can't see",
            ));
        }

        let Some(Value::Array(given)) = request.value("policy") else {
            return Err(unsupported("policies which are not lists"));
        };
        let phid = create(request, object_type, given, request.value("default")).await?;
        Ok(json!({
            "phid": phid,
            "name": "Custom Policy",
            "full": "Custom Policy",
            "icon": "fa-certificate",
        }))
    }
}

/// Saves a new custom policy for objects of `object_type` with the rules
/// `given` and the `default` action, as both `policy.create` and the custom
/// policy dialog do: the rules checked and stored as `getValueForStorage()`
/// stores them, without those which have no effect. Returns its PHID.
///
/// # Errors
///
/// [`MethodError::Conduit`] for what PHP refuses (an invalid action or
/// rule class: an exception; no rule with an effect), with `policy.create`'s
/// words; [`MethodError::Unsupported`] for what is left to PHP.
pub async fn create(
    request: &ApiRequest<'_>,
    object_type: &str,
    given: &[Value],
    default: Option<&Value>,
) -> Result<String, MethodError> {
    let valid: Vec<Value> = rules(object_type, given)?
        .into_iter()
        .filter(|(_, effect)| *effect)
        .map(|(rule, _)| rule)
        .collect();
    if valid.is_empty() {
        return Err(invalid("Rules do not have any effect.".to_owned()));
    }

    // `setDefaultAction()` takes anything; the column doesn't.
    let default = match default {
        Some(Value::String(text)) if text.is_ascii() && text.len() <= DEFAULT_ACTION_LENGTH => text,
        // `getValue()` gives null, which the column refuses.
        None | Some(Value::Null) => {
            return Err(phab_conduit::pager::core_error(
                "#1048: Column 'defaultAction' cannot be null".to_owned(),
            ));
        }
        _ => return Err(unsupported("default actions the column refuses")),
    };
    let phid = Phid::generate(PhidType::POLICY, None).into_string();
    let database = &request.context.database;
    phab_db::sqlx::query(&format!(
        "INSERT INTO {} (phid, rules, defaultAction, dateCreated, dateModified) VALUES (?, ?, ?, \
         ?, ?)",
        database.table("policy", "policy")
    ))
    .bind(&phid)
    .bind(php::json_encode(&Value::Array(valid)))
    .bind(default)
    .bind(request.now)
    .bind(request.now)
    .execute(database.pool())
    .await?;
    Ok(phid)
}

impl Method for PolicyCreate {
    fn name(&self) -> &'static str {
        "policy.create"
    }

    fn params(&self) -> &'static [&'static str] {
        &["objectType", "default", "policy"]
    }

    /// The method belongs to no application.
    fn application(&self) -> Option<phab_conduit::Application> {
        None
    }

    fn error_types(&self) -> &'static [(&'static str, &'static str)] {
        &[("ERR-INVALID-PARAMETER", "Missing or malformed parameter.")]
    }

    fn execute<'a>(&'a self, request: &'a ApiRequest<'a>) -> MethodFuture<'a> {
        Box::pin(Self::run(request))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stores_values_like_php() {
        assert_eq!(
            store_value(Storage::Strings, &json!(["PHID-USER-a"])).unwrap(),
            (json!(["PHID-USER-a"]), true)
        );
        assert_eq!(
            store_value(Storage::Strings, &json!({"0": "PHID-USER-a"})).unwrap(),
            (json!(["PHID-USER-a"]), true)
        );
        assert_eq!(
            store_value(Storage::Strings, &json!([])).unwrap(),
            (json!([]), false)
        );
        assert!(store_value(Storage::Strings, &json!("PHID-USER-a")).is_err());
        assert!(store_value(Storage::Strings, &json!([1])).is_err());
        assert_eq!(
            store_value(Storage::AsGiven, &json!({})).unwrap(),
            (json!([]), true)
        );
        assert!(store_value(Storage::AsGiven, &json!(1.5)).is_err());
    }

    #[test]
    fn lists_the_rules_of_an_object_type_in_order() {
        let classes = |object_type| -> Vec<&str> {
            rule_classes(object_type)
                .into_iter()
                .map(|(class, ..)| class)
                .collect()
        };
        assert_eq!(
            classes("DREV"),
            [
                "PhabricatorUsersPolicyRule",
                "PhabricatorProjectsPolicyRule",
                "PhabricatorProjectsAllPolicyRule",
                "PhabricatorAdministratorsPolicyRule",
                "PhabricatorSubscriptionsSubscribersPolicyRule",
                // Mozilla's extension, after Phabricator's library.
                "PhabricatorDifferentialReviewersPolicyRule",
            ]
        );
        // Subscribable objects; dashboards aren't.
        for subscribable in ["CMIT", "HMCP"] {
            assert_eq!(
                classes(subscribable),
                [
                    "PhabricatorUsersPolicyRule",
                    "PhabricatorProjectsPolicyRule",
                    "PhabricatorProjectsAllPolicyRule",
                    "PhabricatorAdministratorsPolicyRule",
                    "PhabricatorSubscriptionsSubscribersPolicyRule",
                ]
            );
        }
        assert_eq!(
            classes("DSHB"),
            [
                "PhabricatorUsersPolicyRule",
                "PhabricatorProjectsPolicyRule",
                "PhabricatorProjectsAllPolicyRule",
                "PhabricatorAdministratorsPolicyRule",
            ]
        );
        assert_eq!(
            classes("PROJ"),
            [
                "PhabricatorUsersPolicyRule",
                "PhabricatorProjectsPolicyRule",
                "PhabricatorProjectsAllPolicyRule",
                "PhabricatorAdministratorsPolicyRule",
                "PhabricatorProjectMembersPolicyRule",
            ]
        );
    }

    #[test]
    fn checks_rules_in_order() {
        let rule = |action: &str, class: &str| json!({"action": action, "rule": class});
        assert_eq!(
            rules("DREV", &[rule("maybe", "x")]),
            Err(invalid("Invalid action 'maybe'!".to_owned()))
        );
        assert_eq!(
            rules("DREV", &[json!({"rule": "x"})]),
            Err(invalid("Invalid action ''!".to_owned()))
        );
        assert_eq!(
            rules(
                "USER",
                &[rule("allow", "PhabricatorDifferentialReviewersPolicyRule")]
            ),
            Err(invalid(
                "Invalid rule class 'PhabricatorDifferentialReviewersPolicyRule'!".to_owned()
            ))
        );
        assert_eq!(
            rules(
                "DREV",
                &[rule("deny", "PhabricatorDifferentialReviewersPolicyRule")]
            ),
            Ok(vec![(
                json!({
                    "action": "deny",
                    "rule": "PhabricatorDifferentialReviewersPolicyRule",
                    "value": null,
                }),
                true
            )])
        );
    }
}
