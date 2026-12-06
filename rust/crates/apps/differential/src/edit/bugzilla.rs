//! The question `DifferentialBugzillaBugIDValidator::validate()` asks BMO
//! for an actor who isn't an administrator: whether the bug exists and the
//! actor's BMO account may see it
//! (`GET {bugzilla.url}/rest/phabbugz/check_bug/{bug}/{bmo user id}`).
//!
//! The editor plans the edit on a yes: BMO answering 200 with a `result` of
//! `'1'`. Every other outcome is a validation error in PHP; [`validate()`]
//! words those of an actor without a BMO account or identifier, a
//! `result` PHP can't find equal to `'1'`, and BMO's documented statuses
//! (404, 500, ...), which [`super::refusals`] answers. Failed or timed out
//! requests, other statuses and the `MozLogger` entries of the unexpected
//! ones are left to PHP, before anything is written, and PHP asks again.
//! The automation API key goes in the `X-Bugzilla-API-Key` header, as
//! `BugStore` sends it, and is never logged.

use std::time::Duration;

use phab_app_people::external_account::{self, AccountFilter};
use phab_conduit::{ApiRequest, MethodError};
use phab_core::Config;
use serde_json::Value;

/// What PHP answers with a validation error, or may answer so.
const REFUSED: &str = "Bugzilla bug IDs BMO doesn't confirm";
/// `bugzilla.timeout`'s default, in seconds.
const DEFAULT_TIMEOUT: u64 = 15;

/// `HTTPSFuture::setTimeout(bugzilla.timeout)`; values PHP's cURL may read
/// otherwise (none, a fraction) are left to PHP.
fn timeout(config: &Config) -> Result<Duration, MethodError> {
    match config.value("bugzilla.timeout") {
        None | Some(Value::Null) => Ok(Duration::from_secs(DEFAULT_TIMEOUT)),
        Some(Value::Number(number)) => number
            .as_u64()
            .filter(|seconds| *seconds > 0)
            .map(Duration::from_secs)
            .ok_or(MethodError::Unsupported("an unusual bugzilla.timeout")),
        Some(_) => Err(MethodError::Unsupported("an unusual bugzilla.timeout")),
    }
}

/// `bugzilla.url` as `PhutilURI` keeps it once `setPath()` replaced its
/// path: only a scheme and an authority are ported.
fn bugzilla_origin(config: &Config) -> Result<String, MethodError> {
    let unusual = || MethodError::Unsupported("an unusual bugzilla.url");
    let url = config
        .string("bugzilla.url")
        .ok_or(MethodError::Unsupported("no bugzilla.url"))?;
    let (scheme, rest) = url.split_once("://").ok_or_else(unusual)?;
    let authority = rest.strip_suffix('/').unwrap_or(rest);
    let simple = |text: &str| {
        !text.is_empty()
            && text
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || b".-:".contains(&byte))
    };
    if !matches!(scheme, "http" | "https") || !simple(authority) {
        return Err(unusual());
    }
    Ok(format!("{scheme}://{authority}"))
}

/// `$json['result'] != '1'` is false: PHP's loose comparison, for the
/// values which equal `'1'` without a doubt (numeric strings other than
/// `"1"` are left to PHP).
fn confirms(answer: &Value) -> bool {
    match answer.get("result") {
        Some(Value::String(text)) => text == "1",
        Some(Value::Number(number)) => number.as_f64() == Some(1.0),
        Some(Value::Bool(value)) => *value,
        _ => false,
    }
}

/// The raw identifier of the actor's BMO account, as the validator reads
/// it: the newest account of the BMO provider linked to the actor, and its
/// newest identifier. `None` where PHP fails or refuses, and for
/// identifiers which aren't BMO user ids.
async fn bmo_user_id(request: &ApiRequest<'_>, actor: &str) -> Result<Option<String>, MethodError> {
    let database = &request.context.database;
    // executeOne() of the provider configuration, which PHP dereferences.
    let Some(provider) = external_account::bmo_provider_config(database).await? else {
        return Ok(None);
    };
    let users = [actor.to_owned()];
    let accounts =
        external_account::load_accounts(database, &provider, AccountFilter::UserPhids(&users))
            .await?;
    // reset($users).
    let Some(account) = accounts.into_iter().next() else {
        return Ok(None);
    };
    let identifiers =
        external_account::first_identifiers(database, std::slice::from_ref(&account)).await?;
    // head($identifiers)->getIdentifierRaw(), and `!$user_bmo_id`.
    Ok(identifiers.get(&account.phid).cloned().filter(|raw| {
        raw != "0" && !raw.is_empty() && raw.bytes().all(|byte| byte.is_ascii_digit())
    }))
}

/// Asks BMO whether `actor` may see `bug_id` (digits, as the validator
/// formatted them): `Ok` only when BMO confirms.
pub(super) async fn check_bug(
    request: &ApiRequest<'_>,
    bug_id: &str,
    actor: &str,
) -> Result<(), MethodError> {
    let Some(user_id) = bmo_user_id(request, actor).await? else {
        return Err(MethodError::Unsupported(
            "Bugzilla bug IDs of users without a BMO account",
        ));
    };
    match ask(request, bug_id, &user_id).await? {
        Some((200, body)) => match serde_json::from_slice::<Value>(&body) {
            Ok(answer) if confirms(&answer) => Ok(()),
            _ => Err(MethodError::Unsupported(REFUSED)),
        },
        _ => Err(MethodError::Unsupported(REFUSED)),
    }
}

/// `$json['result'] != '1'` is true without a doubt: no result PHP's loose
/// comparison could find equal to `'1'`.
fn refuses(answer: &Value) -> bool {
    match answer.get("result") {
        Some(Value::String(text)) => !text.bytes().any(|byte| byte.is_ascii_digit()) || text == "0",
        Some(Value::Number(number)) => number.as_f64() == Some(0.0),
        Some(Value::Bool(value)) => !value,
        Some(Value::Null) => true,
        _ => false,
    }
}

/// `DifferentialBugzillaBugIDValidator::validate()` of the bug ID `value`
/// set by `actor`: its errors, which `DifferentialBugzillaBugIDField`
/// reports as they are. `None` when Rust can't tell what PHP says: BMO's
/// answers other than the documented ones (which PHP logs), failed
/// requests, unusual accounts.
pub(super) async fn validate(
    request: &ApiRequest<'_>,
    value: &str,
    actor: &str,
) -> Result<Option<Vec<String>>, MethodError> {
    let config = &request.context.config;
    let database = &request.context.database;
    let error = |message: &str| Ok(Some(vec![message.to_owned()]));
    // formatBugID(): trim(str_replace('#', '', $id)).
    let bug = value
        .replace('#', "")
        .trim_matches([' ', '\t', '\n', '\r', '\0', '\x0B'])
        .to_owned();
    if bug.is_empty() {
        if config.value("bugzilla.require_bugs") == Some(&Value::Bool(true)) {
            return error("Bugzilla Bug ID is required");
        }
        return Ok(Some(Vec::new()));
    }
    if !bug.bytes().all(|byte| byte.is_ascii_digit()) || bug == "0" {
        return error("Bugzilla Bug ID must be a valid bug number");
    }
    // Administrators aren't checked with BMO.
    let users =
        phab_auth::user::load_users_by_phid(database, &[phab_core::Phid::new(actor)]).await?;
    if users.iter().any(|user| user.is_admin) {
        return Ok(Some(Vec::new()));
    }
    // executeOne() of the provider configuration, which PHP dereferences.
    let Some(provider) = external_account::bmo_provider_config(database).await? else {
        return Ok(None);
    };
    let actors = [actor.to_owned()];
    let accounts =
        external_account::load_accounts(database, &provider, AccountFilter::UserPhids(&actors))
            .await?;
    let Some(account) = accounts.into_iter().next() else {
        return error("This transaction's user's account ID could not be found.");
    };
    let identifiers =
        external_account::first_identifiers(database, std::slice::from_ref(&account)).await?;
    // head($identifiers) of none is false, which PHP dereferences.
    let Some(user_id) = identifiers.get(&account.phid) else {
        return Ok(None);
    };
    if user_id.is_empty() || user_id == "0" {
        return error("No Bugzilla account identifier found for current Phabricator user.");
    }
    if !user_id.bytes().all(|byte| byte.is_ascii_digit()) {
        return Ok(None);
    }
    Ok(match ask(request, &bug, user_id).await? {
        Some((200, body)) => match serde_json::from_slice::<Value>(&body) {
            Ok(answer) if confirms(&answer) => Some(Vec::new()),
            Ok(answer) if answer.is_object() && refuses(&answer) => Some(vec![
                "Bugzilla Bug ID:  You do not have permission to view this bug or the bug does \
                 not exist."
                    .to_owned(),
            ]),
            _ => None,
        },
        Some((status @ (100 | 101 | 404), _)) => Some(vec![format!(
            "Bugzilla Bug ID: {bug} does not exist ({status})."
        )]),
        Some((102, _)) => Some(vec![
            "Bugzilla Bug ID: You do not have permission to view this bug.".to_owned(),
        ]),
        Some((500, _)) => Some(vec![
            "Bugzilla Bug ID: Bugzilla responded with a 500 error.".to_owned(),
        ]),
        _ => None,
    })
}

/// `GET {bugzilla.url}/rest/phabbugz/check_bug/{bug}/{bmo user id}`: the
/// status and body of BMO's answer, `None` when the request failed or was
/// redirected (cURL follows redirects for PHP).
async fn ask(
    request: &ApiRequest<'_>,
    bug_id: &str,
    user_id: &str,
) -> Result<Option<(u16, Vec<u8>)>, MethodError> {
    let config = &request.context.config;
    let mut api_key = config
        .string("bugzilla.automation_api_key")
        .and_then(|key| reqwest::header::HeaderValue::from_str(key).ok())
        .ok_or(MethodError::Unsupported("an unusual Bugzilla API key"))?;
    api_key.set_sensitive(true);
    let url = format!(
        "{}/rest/phabbugz/check_bug/{bug_id}/{user_id}",
        bugzilla_origin(config)?
    );
    // cURL follows redirects for PHP; a redirect is left to it.
    let client = reqwest::Client::builder()
        .timeout(timeout(config)?)
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .map_err(MethodError::internal)?;
    let response = client
        .get(&url)
        .header("X-Bugzilla-API-Key", api_key)
        .header(reqwest::header::ACCEPT, "application/json")
        .header(reqwest::header::USER_AGENT, "Phabricator")
        .send()
        .await;
    let Ok(response) = response else {
        return Ok(None);
    };
    let status = response.status().as_u16();
    if response.status().is_redirection() {
        return Ok(None);
    }
    Ok(response
        .bytes()
        .await
        .ok()
        .map(|body| (status, body.to_vec())))
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn reads_the_result_like_php() {
        for answer in [
            json!({"result": "1"}),
            json!({"result": 1}),
            json!({"result": 1.0}),
            json!({"result": true}),
        ] {
            assert!(confirms(&answer), "{answer}");
        }
        for answer in [
            json!({"result": "0"}),
            json!({"result": 0}),
            json!({"result": ""}),
            json!({"result": null}),
            json!({"result": false}),
            json!({"result": ["1"]}),
            json!({"result": "01"}),
            json!({}),
            json!(["1"]),
            json!("1"),
        ] {
            assert!(!confirms(&answer), "{answer}");
        }
        // What surely differs from '1'; "01" and 1.5 are PHP's to judge.
        for answer in [
            json!({"result": "0"}),
            json!({"result": ""}),
            json!({"result": "no"}),
            json!({"result": 0}),
            json!({"result": null}),
            json!({"result": false}),
        ] {
            assert!(refuses(&answer), "{answer}");
        }
        for answer in [
            json!({"result": "1"}),
            json!({"result": "01"}),
            json!({"result": 1.5}),
            json!({"result": true}),
            json!({}),
        ] {
            assert!(!refuses(&answer), "{answer}");
        }
    }

    #[test]
    fn keeps_the_origin_of_bugzilla_url() {
        let config = |url: &str| {
            let mut config = Config::default();
            let Value::Object(values) = json!({"bugzilla.url": url}) else {
                unreachable!()
            };
            config.push_layer("test", values);
            config
        };
        assert_eq!(
            bugzilla_origin(&config("http://bmo.test")).ok().as_deref(),
            Some("http://bmo.test")
        );
        assert_eq!(
            bugzilla_origin(&config("https://bugzilla.mozilla.org/"))
                .ok()
                .as_deref(),
            Some("https://bugzilla.mozilla.org")
        );
        assert!(bugzilla_origin(&config("https://bmo.test/path")).is_err());
        assert!(bugzilla_origin(&config("ftp://bmo.test")).is_err());
        assert_eq!(
            bugzilla_origin(&Config::default()).ok().as_deref(),
            Some("https://bugzilla.allizom.org")
        );
    }
}
