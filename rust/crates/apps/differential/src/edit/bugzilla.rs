//! The question `DifferentialBugzillaBugIDValidator::validate()` asks BMO
//! for an actor who isn't an administrator: whether the bug exists and the
//! actor's BMO account may see it
//! (`GET {bugzilla.url}/rest/phabbugz/check_bug/{bug}/{bmo user id}`).
//!
//! Only a yes is ported: BMO answering 200 with a `result` of `'1'`. Every
//! other outcome is a validation error in PHP (an actor without a BMO
//! account or identifier, a `result` of `'0'`, any other status, a failed
//! or timed out request, and the `MozLogger` entries of the unexpected
//! ones), so it is left to PHP before anything is written, and PHP asks
//! again. The automation API key goes in the `X-Bugzilla-API-Key` header,
//! as `BugStore` sends it, and is never logged.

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
    let config = &request.context.config;
    let Some(user_id) = bmo_user_id(request, actor).await? else {
        return Err(MethodError::Unsupported(
            "Bugzilla bug IDs of users without a BMO account",
        ));
    };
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
    let response = match response {
        Ok(response) if response.status().as_u16() == 200 => response,
        _ => return Err(MethodError::Unsupported(REFUSED)),
    };
    let body = response
        .bytes()
        .await
        .map_err(|_| MethodError::Unsupported(REFUSED))?;
    match serde_json::from_slice::<Value>(&body) {
        Ok(answer) if confirms(&answer) => Ok(()),
        _ => Err(MethodError::Unsupported(REFUSED)),
    }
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
