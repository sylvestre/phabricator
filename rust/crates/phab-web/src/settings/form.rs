//! The panels of `PhabricatorEditEngineSettingsPanel`: a form of the
//! panel's settings, saved through the edit engine
//! (`PhabricatorEditEngine::buildEditResponse()`).

use axum::response::Response;
use phab_app_settings::editor::{self, Change};
use phab_app_settings::editor_uri;
use phab_app_settings::preferences::Preferences;
use phab_app_settings::setting::{self, Control, Setting};
use phab_core::php;
use serde_json::{Map, Value};

use super::{Content, PanelRequest, html};
use crate::cookies;
use crate::error::PageError;
use crate::state::WebState;

/// `PhabricatorSettingsEditEngine::ENGINECONST`, for the submit cookie.
const ENGINE_KEY: &str = "settings.settings";

/// An option of a select.
pub(crate) struct OptionView {
    pub(super) value: String,
    pub(super) label: String,
    pub(super) selected: bool,
}

/// Options, in an `<optgroup>` when they have a label.
pub(crate) struct GroupView {
    pub(super) label: Option<String>,
    pub(super) options: Vec<OptionView>,
}

/// A field of the form.
pub(crate) struct FieldView {
    pub(super) key: &'static str,
    pub(super) label: &'static str,
    pub(super) instructions: Option<String>,
    /// The options of a select.
    pub(super) select: Option<Vec<GroupView>>,
    /// The value of a text field.
    pub(super) text: Option<String>,
    /// Whether the field holds the value of a refused post.
    pub(super) invalid: bool,
    /// The field's value (stored, or posted and refused): a select marks
    /// the option of that key, none when it offers no such option.
    pub(super) value: String,
}

/// A post PHP refuses: the form shows the posted values (`posted`, by
/// setting; a missing field shows none), the setting refused (`invalid`)
/// marked "Invalid", and the editor's message.
struct Refused {
    posted: Vec<(&'static str, String)>,
    invalid: &'static str,
    message: String,
}

/// The form of a panel.
pub(crate) struct FormView {
    pub(super) title: &'static str,
    pub(super) action: String,
    pub(super) saved: bool,
    pub(super) fields: Vec<FieldView>,
    /// What the External Editor panel adds around its form.
    pub(super) editor: Option<EditorView>,
    /// The error of a post PHP refused, which the form shows again with
    /// the posted value marked "Invalid".
    pub(super) refusal: Option<String>,
}

/// `PhabricatorExternalEditorSettingsPanel`'s head and tail content.
pub(crate) struct EditorView {
    /// Why the stored pattern no longer works.
    pub(super) warning: Option<String>,
    /// `getVariableDefinitions()`.
    pub(super) variables: Vec<(&'static str, &'static str, &'static str)>,
    /// The allowed protocols and their labels (`None`: "Supported
    /// Protocol").
    pub(super) protocols: Vec<(String, Option<&'static str>)>,
    /// Whether the "View Configuration" button is enabled.
    pub(super) can_configure: bool,
}

/// `newSettingsPanelEditFormTailContent()`'s labels of protocols.
fn protocol_label(protocol: &str) -> Option<&'static str> {
    Some(match protocol {
        "http" => "Hypertext Transfer Protocol",
        "https" => "Hypertext Transfer Protocol over SSL",
        "txmt" => "TextMate",
        "mvim" => "MacVim",
        "subl" => "Sublime Text",
        "vim" => "Vim",
        "emacs" => "Emacs",
        "vscode" => "Visual Studio Code",
        "editor" => "Generic Editor",
        "idea" => "IntelliJ IDEA",
        "zed" => "Zed",
        _ => return None,
    })
}

/// The External Editor panel's content: a warning when the pattern the
/// viewer uses no longer validates (`newSettingsPanelEditFormHeadContent()`),
/// and the tables of variables and protocols.
fn editor_view<S: WebState>(
    panel: &PanelRequest<'_, S>,
    current: &Value,
) -> Result<EditorView, PageError> {
    let config = panel.state.config();
    let pattern = php::string_cast(current);
    let warning = if pattern.is_empty() {
        None
    } else {
        match editor_uri::validate(config, &pattern) {
            Ok(()) => None,
            Err(Some(message)) => Some(message),
            Err(None) => return Err(PageError::Fallback("an editor pattern PHP can't parse")),
        }
    };
    Ok(EditorView {
        warning,
        variables: editor_uri::VARIABLES.to_vec(),
        protocols: editor_uri::allowed_protocols(config)
            .into_iter()
            .map(|protocol| {
                let label = protocol_label(&protocol);
                (protocol, label)
            })
            .collect(),
        can_configure: panel.viewer.user.is_admin,
    })
}

/// The settings of the panel; `None` when one of them needs PHP.
fn panel_settings<S: WebState>(panel: &PanelRequest<'_, S>) -> Option<Vec<&'static Setting>> {
    let context = panel.context();
    let settings = setting::for_panel(panel.panel.key);
    settings
        .iter()
        .all(|setting| setting.is_supported(&context))
        .then_some(settings)
}

/// The value the form starts with: `getDefaultValue()` of the
/// preferences, the global setting if there is one.
fn effective_default(
    setting: &Setting,
    context: &setting::Context<'_>,
    global: Option<&Map<String, Value>>,
) -> Value {
    global
        .and_then(|global| global.get(setting.key))
        .cloned()
        .unwrap_or_else(|| setting.default_value(context))
}

/// The value a field reads from the form (`readValueFromSubmit()`):
/// `null` when it is missing, newlines normalized (`getStr()`).
fn submitted<S: WebState>(panel: &PanelRequest<'_, S>, key: &str) -> Value {
    panel.request.str(key).map_or(Value::Null, |value| {
        Value::String(value.replace("\r\n", "\n").replace('\r', "\n"))
    })
}

#[expect(
    clippy::too_many_lines,
    reason = "the panel's fields, then the editor panel's tables, as PHP builds them"
)]
async fn render<S: WebState>(
    panel: PanelRequest<'_, S>,
    settings: &[&'static Setting],
    (preferences, global): (&Preferences, Option<&Map<String, Value>>),
    refusal: Option<Refused>,
) -> Result<Response, PageError> {
    // `getSubmitKey()`: the cookie `cookies::ephemeral()` clears.
    let saved = panel.request.cookie(cookies::SUBMIT_COOKIE)
        == Some(cookies::submit_key(ENGINE_KEY).as_str());
    let instructions: Vec<&str> = settings
        .iter()
        .map(|setting| setting.instructions.unwrap_or_default())
        .collect();
    let rendered = crate::remarkup::render_instructions(
        panel.state,
        &panel.viewer.user.viewer(),
        &instructions,
    )
    .await?;
    let context = panel.context();
    let fields = settings
        .iter()
        .zip(rendered)
        .map(|(setting, instructions)| {
            let stored = preferences.get(setting.key);
            let current = match &refusal {
                // The form of a refused post shows the posted values.
                Some(refused) => std::borrow::Cow::Borrowed(
                    refused
                        .posted
                        .iter()
                        .find(|(key, _)| *key == setting.key)
                        .map_or("", |(_, posted)| posted.as_str()),
                ),
                None => php::string_cast(stored),
            };
            let default = effective_default(setting, &context, global);
            let (select, text) = match setting.control(&context, &default) {
                Some(Control::Select(groups)) => (
                    Some(
                        groups
                            .into_iter()
                            .map(|group| GroupView {
                                label: group.label,
                                options: group
                                    .options
                                    .into_iter()
                                    .map(|(value, label)| OptionView {
                                        selected: value == current,
                                        value,
                                        label,
                                    })
                                    .collect(),
                            })
                            .collect(),
                    ),
                    None,
                ),
                Some(Control::Text) => (None, Some(current.to_string())),
                None => (None, None),
            };
            FieldView {
                key: setting.key,
                label: setting.name,
                instructions: setting.instructions.map(|_| html(&instructions)),
                select,
                text,
                invalid: refusal
                    .as_ref()
                    .is_some_and(|refused| refused.invalid == setting.key),
                value: current.into_owned(),
            }
        })
        .collect();
    let editor = if panel.panel.key == "editor" {
        // `getUserSetting()`: the viewer's value, or the global default;
        // the viewer's own on the page of the global defaults too.
        let own = if panel.global {
            let database = panel.state.database();
            Some((
                phab_app_settings::preferences::load(database, &panel.viewer.user.phid).await?,
                phab_app_settings::preferences::load_global(database).await?,
            ))
        } else {
            None
        };
        let (preferences, global) = own.as_ref().map_or((preferences, global), |(own, global)| {
            (own, global.as_ref())
        });
        let current = match preferences.get(setting::EDITOR) {
            Value::Null => setting::find(setting::EDITOR)
                .map(|editor| effective_default(editor, &context, global))
                .unwrap_or_default(),
            value => value.clone(),
        };
        Some(editor_view(&panel, &current)?)
    } else {
        None
    };
    let form = FormView {
        title: panel.panel.name,
        action: panel.uri(),
        saved,
        fields,
        editor,
        refusal: refusal.map(|refused| refused.message),
    };
    panel
        .render(Content {
            form: Some(form),
            ..Content::default()
        })
        .await
}

/// Whether Rust saves the form: the global defaults' saves are PHP's (the
/// editor below writes the viewer's own preferences).
fn check_save(global: bool) -> Result<(), PageError> {
    if global {
        return Err(PageError::Fallback("global default settings"));
    }
    Ok(())
}

/// `GET` shows the form, a post of it (`editEngine=true`) saves it and
/// goes back to the panel.
pub(super) async fn handle<S: WebState>(
    mut panel: PanelRequest<'_, S>,
) -> Result<Response, PageError> {
    let settings =
        panel_settings(&panel).ok_or(PageError::Fallback("the translations of developer mode"))?;
    let (preferences, global) = panel.preferences().await?;
    // `isFormOrHisecPost()` and the edit engine's own marker.
    let is_save = panel.request.is_post()
        && panel.request.exists("__form__")
        && panel.request.bool("editEngine");
    if !is_save {
        return render(panel, &settings, (&preferences, global.as_ref()), None).await;
    }
    check_save(panel.global)?;
    panel.require_csrf()?;
    panel.require_writable()?;
    let changes = settings
        .iter()
        .map(|setting| {
            let value = submitted(&panel, setting.key);
            // `setIsDefaultTransaction()`: the value the form started with.
            let is_default =
                phab_app_settings::preferences::identical(&value, preferences.get(setting.key));
            Change {
                key: setting.key,
                value,
                is_default,
            }
        })
        .collect();
    let context = panel.context();
    let viewer = &panel.viewer.user.phid;
    let saved = editor::apply(
        panel.state.database(),
        &context,
        (viewer, viewer),
        changes,
        panel.state.now(),
    )
    .await?;
    if saved.is_err() {
        // PHP shows the form again with the error, the posted values and
        // the refused field marked (in either style).
        let refused = refusal(&panel, &settings, &context)
            .ok_or(PageError::Fallback("settings PHP refuses"))?;
        let response = render(
            panel,
            &settings,
            (&preferences, global.as_ref()),
            Some(refused),
        )
        .await?;
        return Ok(crate::style::unwritten(response));
    }
    let (config, now) = (panel.state.config(), panel.state.now());
    let uri = panel.uri();
    panel.request.set_submit_cookie(config, ENGINE_KEY, now);
    Ok(panel.request.redirect(config, &uri))
}

/// The refusal Rust draws as PHP does, when one setting of the post is
/// refused: the editor pattern (the External Editor panel's only field;
/// the message of the pattern's exception) and the monospaced font of the
/// Display panel (`PhabricatorMonospacedFontSetting::validateTransactionValue()`,
/// a text users fill), and values a select doesn't offer. Other refusals
/// (several at once: PHP lists each) are PHP's.
fn refusal<S: WebState>(
    panel: &PanelRequest<'_, S>,
    settings: &[&'static Setting],
    context: &setting::Context<'_>,
) -> Option<Refused> {
    let posted: Vec<(&'static str, Value)> = settings
        .iter()
        .map(|setting| (setting.key, submitted(panel, setting.key)))
        .collect();
    let mut refused = posted
        .iter()
        .zip(settings)
        .filter(|((_, value), setting)| setting.validate(context, value).is_err());
    let ((key, value), _) = refused.next()?;
    if refused.next().is_some() {
        return None;
    }
    let Value::String(text) = value else {
        return None;
    };
    // `wip/system-tail-5`: a value a select doesn't offer (an unknown time
    // zone or translation): PHP's exception lists the options' keys. The
    // form shows it again selecting no option, unless a numeric text
    // (`01`, ` 1`, `1e0`) matches a key loosely (`==`): PHP's.
    if (!looks_numeric(text) || is_canonical_integer(text))
        && let Some(message) = settings
            .iter()
            .find(|setting| setting.key == *key)
            .and_then(|setting| setting.select_refusal(context, value))
    {
        return Some(Refused {
            posted: posted
                .iter()
                .map(|(key, value)| (*key, php::string_cast(value).into_owned()))
                .collect(),
            invalid: key,
            message,
        });
    }
    let message = match *key {
        setting::EDITOR => editor_uri::validate(panel.state.config(), text).err()??,
        setting::MONOSPACED => format!(
            "Monospaced font value \"{text}\" is unsafe. You may only enter letters, numbers, \
             spaces, commas, periods, hyphens, forward slashes, and double quotes"
        ),
        _ => return None,
    };
    Some(Refused {
        posted: posted
            .iter()
            .map(|(key, value)| (*key, php::string_cast(value).into_owned()))
            .collect(),
        invalid: key,
        message,
    })
}

/// Whether PHP 8 could read `text` as a number (a numeric string, with
/// leading or trailing whitespace), broadly: anything a float parse takes.
fn looks_numeric(text: &str) -> bool {
    let trimmed = text.trim_matches([' ', '\t', '\n', '\r', '\x0b', '\x0c']);
    trimmed.parse::<f64>().is_ok() || trimmed.starts_with('.') || trimmed.ends_with('.')
}

/// `0`, `7`, `-3`: an integer in the form PHP prints it, which `==`
/// matches to the same key only.
fn is_canonical_integer(text: &str) -> bool {
    text.parse::<i64>()
        .is_ok_and(|number| number.to_string() == text)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `wip/system-tail-5`: the refusals Rust draws are those whose value
    /// no key matches loosely either.
    #[test]
    fn numeric_texts_which_match_loosely_are_told_apart() {
        for text in ["7", "0", "-3", "Mars/Olympus", "bogus", "1a"] {
            assert!(!looks_numeric(text) || is_canonical_integer(text), "{text}");
        }
        for text in ["01", " 1", "1 ", "1e0", "1.0", "+1", ".5", "1."] {
            assert!(looks_numeric(text) && !is_canonical_integer(text), "{text}");
        }
    }

    /// `wip/people-tail-5` review: a save of the global defaults never
    /// reaches the editor, which writes the viewer's preferences.
    #[test]
    fn global_defaults_are_not_saved() {
        assert!(matches!(
            check_save(true),
            Err(PageError::Fallback("global default settings"))
        ));
        assert!(check_save(false).is_ok());
    }
}
