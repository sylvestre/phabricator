//! The settings PHP's pages change and read with Ajax calls:
//! `/settings/adjust/` (`PhabricatorSettingsAdjustController`, one
//! setting, saved by the preferences editor), `/settings/timezone/<offset>/`
//! (`PhabricatorSettingsTimezoneController`, the dialog which reconciles
//! the browser's time zone with the profile's: its form writes the time
//! zone or the offset to ignore) and `/settings/issue/`
//! (`PhabricatorSettingsIssueController`, the account setup issues of the
//! main menu, byte for byte).
//!
//! Left to PHP (`421`): settings Rust's editor doesn't know (but keys no
//! setting has, PHP's validation error) or values PHP refuses, requests
//! without a valid CSRF token (PHP's write guard), the time zone form as a
//! workflow (its other dialogs are PHP's JSON) and offsets which aren't
//! numbers.

use std::sync::Arc;

use askama::Template;
use axum::body::Bytes;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, Method, Uri};
use axum::response::{IntoResponse, Response};
use phab_app_settings::editor::{self, Change};
use phab_app_settings::setting::{self, Context};
use serde_json::{Value, json};

use crate::celerity::{self, Resources};
use crate::diff_html::escape;
use crate::error::PageError;
use crate::login::request::LoginRequest;
use crate::response::Page;
use crate::shell::Shell;
use crate::state::WebState;
use crate::viewer::WebUser;
use crate::{datasource, hovercard, web_edit};

fn internal(error: impl std::error::Error + Send + Sync + 'static) -> PageError {
    PageError::Internal(Box::new(error))
}

/// Saves settings as `PhabricatorUserPreferencesEditor` does, with
/// `setContinueOnNoEffect(true)`.
async fn save<S: WebState>(
    state: &S,
    viewer: &WebUser,
    settings: Vec<(&str, Value)>,
) -> Result<(), PageError> {
    if state.config().is_read_only() {
        return Err(PageError::Fallback("writes on a read-only install"));
    }
    let changes = settings
        .into_iter()
        .map(|(key, value)| {
            let setting =
                setting::find(key).ok_or(PageError::Fallback("settings Rust doesn't know"))?;
            Ok(Change {
                key: setting.key,
                value,
                is_default: false,
            })
        })
        .collect::<Result<Vec<_>, PageError>>()?;
    // The search scope's options are the viewer's global queries.
    let search_scopes = if changes
        .iter()
        .any(|change| change.key == setting::SEARCH_SCOPE)
    {
        super::global_search_scopes(state, viewer).await?
    } else {
        Vec::new()
    };
    let context = Context {
        config: state.config(),
        viewer_name: &viewer.user.user_name,
        now: state.now(),
        search_scopes: &search_scopes,
    };
    let user = &viewer.user.phid;
    let saved = editor::apply(
        state.database(),
        &context,
        (user, user),
        changes,
        state.now(),
    )
    .await
    .map_err(|error| match error {
        phab_app_settings::Error::Unsupported(reason) => PageError::Fallback(reason),
        phab_app_settings::Error::Db(error) => error.into(),
    })?;
    if saved.is_err() {
        // PHP's validation exception.
        return Err(PageError::Fallback("settings PHP refuses"));
    }
    Ok(())
}

/// The keys of every setting of PHP's (`PhabricatorSetting::SETTINGKEY`),
/// those Rust's editor doesn't know included.
const PHP_SETTINGS: &[&str] = &[
    "app-pinned",
    "date-format",
    "diff-ghosts",
    "diff-unified",
    "diffusion-blame",
    "editor",
    "export.format",
    "filetree.width",
    "html-emails",
    "mailtags",
    "monospaced",
    "monospaced-textareas",
    "nav-collapsed",
    "no-mail",
    "policy.favorites",
    "pronoun",
    "re-prefix",
    "resource-postprocessor",
    "search-scope",
    "self-mail",
    "stamps",
    "time-format",
    "time.offset.ignore",
    "timezone",
    "titles",
    "translation",
    "vary-subject",
    "week-start-day",
];

/// `GET|POST /settings/adjust/`: `key` set to `value`; a key no setting
/// has is PHP's validation error.
pub(crate) async fn adjust<S: WebState>(
    State(state): State<Arc<S>>,
    crate::viewer::UsersOnly(viewer): crate::viewer::UsersOnly,
    method: Method,
    uri: Uri,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, PageError> {
    let state = state.as_ref();
    let request = LoginRequest::new(method, uri, headers.clone(), &body);
    // `JX.Request` (the formation columns, the time zone check, the search
    // scope) sends the token in its header only.
    if !request.exists("__ajax__") || !crate::workflow::has_valid_csrf(state, &viewer, &request)? {
        return Err(PageError::Fallback("adjustments which aren't Ajax calls"));
    }
    let key = request
        .str("key")
        .ok_or(PageError::Fallback("adjustments without a setting"))?;
    let value = request
        .str("value")
        .map_or(Value::Null, |value| json!(value));
    if setting::find(key).is_none() && !PHP_SETTINGS.contains(&key) {
        // The editor's validation exception, as the Ajax exception
        // handler answers it.
        let message = format!(
            "Validation errors:\n  - There is no known application setting with key \"{key}\"."
        );
        let body = format!(
            "for (;;);{}",
            phab_conduit::json::encode(&json!({
                "error": {
                    "code": "PhabricatorApplicationTransactionValidationException",
                    "info": message,
                },
                "payload": null,
            }))
        );
        return Ok(datasource::ajax_response(state, &headers, body));
    }
    save(state, &viewer, vec![(key, value)]).await?;
    let body = format!(
        "for (;;);{}",
        phab_conduit::json::encode(&json!({"error": null, "payload": []}))
    );
    Ok(datasource::ajax_response(state, &headers, body))
}

/// The offset of `zone` now as JavaScript gives it: minutes, the sign
/// inverted.
fn client_offset(zone: &jiff::tz::TimeZone, now: i64) -> Result<i64, PageError> {
    let timestamp = jiff::Timestamp::from_second(now).map_err(internal)?;
    let seconds = i64::from(zone.to_offset(timestamp).seconds());
    Ok(-(seconds / 60))
}

/// `formatOffset()`: a JavaScript offset as `UTC+5:30`.
fn format_offset(offset: i64) -> String {
    let offset = -offset;
    let hours = offset / 60;
    let minutes = (offset % 60).abs();
    if minutes == 0 {
        format!("UTC{hours:+}")
    } else {
        format!("UTC{hours:+}:{minutes:02}")
    }
}

/// The form of the dialog.
pub(crate) struct TimezoneForm {
    /// The profile's zone.
    current: String,
    /// The options, and whether each is selected.
    options: Vec<(String, String, bool)>,
}

#[derive(Template)]
#[template(path = "timezone_dialog.html")]
pub(crate) struct TimezoneDialog {
    shell: Shell,
    title: &'static str,
    paragraphs: Vec<String>,
    form: Option<TimezoneForm>,
    action: String,
}

/// "Ignore Conflict", and the zones PHP lists whose offset is the
/// browser's now, with their names.
fn zone_options(client: i64, now: i64) -> Result<Vec<(String, String)>, PageError> {
    let mut options = vec![("ignore".to_owned(), "Ignore Conflict".to_owned())];
    for identifier in phab_app_settings::zones::IDENTIFIERS {
        let Ok(zone) = jiff::tz::TimeZone::get(identifier) else {
            return Err(PageError::Fallback("time zones Rust doesn't know"));
        };
        if client_offset(&zone, now)? == client {
            options.push(((*identifier).to_owned(), (*identifier).replace('_', " ")));
        }
    }
    Ok(options)
}

/// The paragraph of the dialog which points to the settings.
const SETTINGS_HELP: &str = "You can change your date and time preferences in Settings.";

/// `(int)` of the URI's offset, when it is a number.
fn parse_offset(offset: &str) -> Result<i64, PageError> {
    let digits = offset.strip_prefix('-').unwrap_or(offset);
    if digits.is_empty() || digits.len() > 6 || !digits.bytes().all(|byte| byte.is_ascii_digit()) {
        return Err(PageError::Fallback("offsets which aren't numbers"));
    }
    offset.parse().map_err(internal)
}

/// `GET|POST /settings/timezone/<offset>/`.
#[allow(clippy::too_many_lines)]
pub(crate) async fn timezone<S: WebState>(
    State(state): State<Arc<S>>,
    crate::viewer::UsersOnly(viewer): crate::viewer::UsersOnly,
    Path(offset): Path<String>,
    method: Method,
    uri: Uri,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, PageError> {
    let state = state.as_ref();
    let request = LoginRequest::new(method, uri.clone(), headers, &body);
    let is_workflow = request.exists("__ajax__") || request.exists("__wflow__");
    if is_workflow && !crate::workflow::is_workflow(&request) {
        return Err(PageError::Fallback("Ajax requests without a workflow"));
    }
    let client = parse_offset(&offset)?;
    // The checks of a workflow's answer, before anything is written.
    let mut resources = if is_workflow {
        Some(crate::workflow::resources(state, &viewer, &request).await?)
    } else {
        None
    };
    let now = state.now();
    let options = zone_options(client, now)?;
    let help = SETTINGS_HELP.to_owned();
    let current = uri
        .path_and_query()
        .map_or("/", |path| path.as_str())
        .to_owned();
    let mut dialog = |title: &'static str, paragraphs: Vec<String>, form: Option<TimezoneForm>| {
        if let Some(resources) = resources.take() {
            // PHP's dialog (`newDialog()`), as JSON to the workflow.
            let mut dialog = crate::phui::views::Dialog {
                title: title.to_owned(),
                submit_uri: Some(uri.path().to_owned()),
                paragraphs: paragraphs.iter().map(|text| escape(text)).collect(),
                cancel_uri: "/".to_owned(),
                cancel_text: "Done".to_owned(),
                ..crate::phui::views::Dialog::default()
            };
            if let Some(form) = form {
                // `setWidth(WIDTH_FORM)`, the form (`appendForm()`), then
                // `addCancelButton(pht('Cancel'))`: "Cancel" is its URI.
                let (guess, options): (Vec<_>, Vec<_>) = form
                    .options
                    .into_iter()
                    .map(|(key, name, selected)| (selected.then(|| key.clone()), (key, name)))
                    .unzip();
                let controls = vec![
                    crate::phui::form::Control::Markup {
                        label: "Current Setting".to_owned(),
                        html: format!("<strong>{}</strong>", escape(&form.current)),
                    },
                    crate::phui::form::Control::Select {
                        label: "New Setting".to_owned(),
                        name: "timezone".to_owned(),
                        value: guess.into_iter().flatten().next(),
                        options,
                    },
                ];
                let user_name = viewer.user.user_name.clone();
                dialog.width_form = true;
                dialog.children = Some(crate::phui::views::LazyHtml(Arc::new(move |resources| {
                    crate::phui::form::layout_view(resources, &user_name, &controls)
                })));
                "Cancel".clone_into(&mut dialog.cancel_uri);
                "Cancel".clone_into(&mut dialog.cancel_text);
                dialog.submit = Some("Change Timezone".to_owned());
            }
            return crate::workflow::dialog_in(state, &viewer, &request, resources, &dialog);
        }
        Ok(Page(TimezoneDialog {
            shell: Shell::for_user(state.config(), &viewer, title, &current),
            title,
            paragraphs,
            form,
            action: uri.path().to_owned(),
        })
        .into_response())
    };

    let mut did_calibrate = false;
    if is_workflow && crate::workflow::is_form_post(&request) {
        crate::workflow::check_post(state, &viewer, &request, true).await?;
        if state.config().is_read_only() {
            return Err(PageError::Fallback("writes on a read-only install"));
        }
    }
    if request.is_post() && request.exists("__form__") {
        if !is_workflow {
            web_edit::check_form_post(state, &viewer, &request)?;
        }
        let chosen = request.str("timezone").unwrap_or_default();
        if chosen == "ignore" {
            save(
                state,
                &viewer,
                vec![(setting::TIMEZONE_IGNORE_OFFSET, json!(client))],
            )
            .await?;
            return dialog(
                "Conflict Ignored",
                vec![
                    "The conflict between your browser and profile timezone settings will be \
                     ignored."
                        .to_owned(),
                    help,
                ],
                None,
            );
        }
        if options.iter().any(|(key, _)| key == chosen) {
            save(
                state,
                &viewer,
                vec![
                    (setting::TIMEZONE_IGNORE_OFFSET, Value::Null),
                    (setting::TIMEZONE, json!(chosen)),
                ],
            )
            .await?;
            did_calibrate = true;
        }
    }

    // The profile's zone, as it is now.
    let zone = hovercard::viewer_time_zone(state, &viewer).await?;
    let server = client_offset(&zone, now)?;
    if client == server || did_calibrate {
        return dialog(
            "Timezone Calibrated",
            vec![
                format!(
                    "Your browser timezone and profile timezone are now in agreement ({}).",
                    format_offset(client)
                ),
                help,
            ],
            None,
        );
    }
    let guess = request
        .str("guess")
        .filter(|guess| options.iter().any(|(key, _)| key == guess))
        .unwrap_or("ignore")
        .to_owned();
    let current_zone = zone.iana_name().unwrap_or("UTC").to_owned();
    dialog(
        "Adjust Timezone",
        vec![format!(
            "Your browser timezone ({}) differs from your profile timezone ({}). You can ignore \
             this conflict or adjust your profile setting to match your client.",
            format_offset(client),
            format_offset(server)
        )],
        Some(TimezoneForm {
            current: current_zone,
            options: options
                .into_iter()
                .map(|(key, name)| {
                    let selected = key == guess;
                    (key, name, selected)
                })
                .collect(),
        }),
    )
}

/// `GET|POST /settings/issue/`: the account setup issues of the main menu.
pub(crate) async fn issues<S: WebState>(
    State(state): State<Arc<S>>,
    crate::viewer::UsersOnly(viewer): crate::viewer::UsersOnly,
    method: Method,
    uri: Uri,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, PageError> {
    let state = state.as_ref();
    let request = LoginRequest::new(method, uri, headers.clone(), &body);
    if !request.exists("__ajax__") || request.exists("__quicksand__") {
        return Err(PageError::Fallback("the setup issues as a page"));
    }
    // The viewer's language and postprocessor.
    hovercard::viewer_time_zone(state, &viewer).await?;
    let block =
        hovercard::metadata_block(request.str("__metablock__").map(str::to_owned).as_ref())?;
    let map = celerity::load().ok_or(PageError::Fallback("a Celerity map Rust can't read"))?;
    let setup_uri = format!("/settings/user/{}/page/email/", viewer.user.user_name);
    let mut resources = Resources::new(block);
    let (content, number) = if viewer.user.is_email_verified {
        (
            r#"<div class="phabricator-notification no-notifications">You have no account setup issues.</div>"#
                .to_owned(),
            0,
        )
    } else {
        resources.require("phabricator-notification-menu-css");
        let meta = resources.add_metadata(json!({ "href": setup_uri }));
        (
            format!(
                concat!(
                    r#"<div class="setup-issue-menu"><div class="phabricator-notification "#,
                    r#"phabricator-notification-unread" data-sigil="notification" "#,
                    r#"data-meta="{}"><strong>Primary Email Unverified:</strong> Your primary "#,
                    "email address is unverified. You will not be able to receive email until \
                     you verify it.</div></div>",
                ),
                meta
            ),
            1,
        )
    };
    let content = format!(
        r#"<div class="phabricator-notification-header"><a href="{}">Account Setup Issues</a></div>{content}"#,
        escape(&setup_uri)
    );
    let answer = resources
        .ajax_answer(
            &map,
            state.config(),
            "default",
            json!({"content": content, "number": number}),
        )
        .ok_or(PageError::Fallback(
            "resources missing from the Celerity map",
        ))?;
    let body = format!(
        "for (;;);{}",
        phab_conduit::json::encode(&Value::Object(answer))
    );
    Ok(datasource::ajax_response(state, &headers, body))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn offsets_are_formatted_like_php() {
        assert_eq!(format_offset(0), "UTC+0");
        assert_eq!(format_offset(300), "UTC-5");
        assert_eq!(format_offset(-60), "UTC+1");
        assert_eq!(format_offset(-330), "UTC+5:30");
        assert_eq!(format_offset(210), "UTC-3:30");
    }
}
