//! `AphrontFormView` and the controls of search forms
//! (`src/view/form/`), rendered as PHP renders them.

use std::fmt::Write as _;

use serde_json::{Map, Value, json};

use super::views::{Button, Icon};
use super::{A, Attrs, Resources, TagView, div, javelin_tag, phutil_tag};
use crate::diff_html::escape;

/// A token of a tokenizer (`PhabricatorTypeaheadTokenView`).
#[derive(Debug, Clone)]
pub(crate) struct Token {
    pub(crate) key: String,
    pub(crate) value: String,
    pub(crate) icon: Option<String>,
    pub(crate) color: Option<String>,
    /// `object`, `function` or `disabled`, or empty for none.
    pub(crate) kind: &'static str,
}

impl Token {
    /// The token's type in the tokenizer's configuration: `null` for the
    /// tokens of datasources without types (an empty `kind`).
    fn type_value(&self) -> Value {
        if self.kind.is_empty() {
            Value::Null
        } else {
            json!(self.kind)
        }
    }

    fn render(&self, resources: &mut Resources, input_name: &str) -> String {
        let mut classes = vec!["jx-tokenizer-token".to_owned()];
        match self.kind {
            "function" => classes.push("jx-tokenizer-token-function".to_owned()),
            "disabled" => classes.push("jx-tokenizer-token-disabled".to_owned()),
            _ => {}
        }
        classes.push(self.color.clone().unwrap_or_default());
        let icon = self.icon.as_ref().map(|icon| {
            phutil_tag(
                "span",
                &Attrs::new().with("class", format!("phui-icon-view phui-font-fa {icon}")),
                Some(""),
            )
        });
        let content = format!(
            "{}{}{}{}",
            icon.unwrap_or_default(),
            escape(&self.value),
            phutil_tag(
                "input",
                &Attrs::new()
                    .with("type", "hidden")
                    .with("name", format!("{input_name}[]"))
                    .with("value", &self.key),
                None,
            ),
            phutil_tag(
                "span",
                &Attrs::new().with("class", "jx-tokenizer-x-placeholder"),
                Some(""),
            ),
        );
        TagView::default().render(
            resources,
            "a",
            Attrs::new().with("class", classes.join(" ")),
            Some(&content),
        )
    }
}

/// Options of a select, in an `<optgroup>` when they have a label: their
/// values and labels.
pub(crate) type OptionGroup = (Option<String>, Vec<(String, String)>);

/// An option of a policy control: its key, name and icon, and its sort
/// key (`None` for the placeholders).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct PolicyChoice {
    pub(crate) key: String,
    pub(crate) name: String,
    pub(crate) icon: String,
    pub(crate) sort: Option<String>,
}

/// A form control.
#[derive(Debug, Clone)]
pub(crate) enum Control {
    Text {
        label: String,
        name: String,
        value: Option<String>,
        placeholder: Option<String>,
    },
    Tokenizer {
        label: String,
        name: String,
        /// The datasource's class.
        datasource: String,
        placeholder: String,
        tokens: Vec<Token>,
    },
    /// `AphrontFormTokenizerControl` of a datasource with parameters,
    /// which can't be browsed: the datasource's URI.
    SourceTokenizer {
        label: String,
        name: String,
        src: String,
        placeholder: String,
        tokens: Vec<Token>,
    },
    Select {
        label: String,
        name: String,
        value: Option<String>,
        options: Vec<(String, String)>,
    },
    /// `AphrontFormCheckboxControl`: value, label and whether it is
    /// checked, for each box, all named `name` (`colors[]` for the
    /// checkboxes of a search field, `unread` for one box).
    Checkboxes {
        label: String,
        name: String,
        boxes: Vec<(String, CheckboxLabel, bool)>,
    },
    /// `AphrontFormCheckboxControl` whose boxes have their own names:
    /// name, value, label and whether it is checked, for each box.
    NamedCheckboxes {
        label: String,
        boxes: Vec<(String, String, CheckboxLabel, bool)>,
    },
    /// `AphrontFormCheckboxControl` of a `PhabricatorBoolEditField`
    /// drawn as a checkbox (`setAsCheckbox(true)`): one box named `name`,
    /// its value `1` and its text, whose ID is the control's (set before
    /// it renders, [`Control::WithId`]), then the hidden `<name>.exists`
    /// input of its checkbox key. It has no label.
    BoolCheckbox {
        name: String,
        text: String,
        checked: bool,
    },
    /// `AphrontFormDateControl`: the day and time of its value, or of the
    /// start it falls back to (today, `12:00 AM`) in the viewer's formats;
    /// whether it is optional (`setAllowNull()`: the checkbox) and off
    /// (no value: `datepicker-disabled`). The control's `setDisabled()`
    /// doesn't apply to it.
    Date {
        label: String,
        name: String,
        date: String,
        time: String,
        /// `getTimeTypeaheadValues()`.
        time_values: Vec<String>,
        /// The `time-format`, `date-format` and `weekstart` settings.
        time_format: String,
        date_format: String,
        week_start: Value,
        allow_null: bool,
        off: bool,
    },
    Submit {
        value: String,
    },
    /// `AphrontFormSubmitControl` with a button (`addButton()`).
    SubmitButton {
        value: String,
        button: Box<Button>,
    },
    /// `AphrontFormSubmitControl` with a cancel button (`addCancelButton()`).
    SubmitCancel {
        value: String,
        cancel_uri: String,
    },
    /// `AphrontFormSubmitControl` with a cancel button of its own text
    /// (`addCancelButton($uri, $text)`).
    SubmitCancelText {
        value: String,
        cancel_uri: String,
        cancel_text: String,
    },
    /// The text control of an edit field: "Required" for a required
    /// field, and a caption (HTML).
    EditText {
        label: String,
        name: String,
        value: Option<String>,
        required: bool,
        caption: Option<String>,
    },
    /// The tokenizer of an edit field (`PhabricatorTokenizerEditField`):
    /// its limit (`1` for single values) and initial values, sent back as
    /// `<name>.initial[]`.
    EditTokenizer {
        label: String,
        name: String,
        datasource: String,
        placeholder: String,
        tokens: Vec<Token>,
        limit: Option<i64>,
        initial: Vec<String>,
    },
    /// `PhabricatorRemarkupControl` of an edit field.
    Remarkup {
        label: String,
        name: String,
        value: String,
        required: bool,
        chunk_threshold: Option<i64>,
    },
    /// `AphrontFormPolicyControl`: the options' groups (policy types) in
    /// order, the value, the capability and the custom policy dialog's
    /// URI (`/policy/edit/<context>/`).
    Policy {
        label: String,
        name: String,
        value: String,
        capability: String,
        groups: Vec<(&'static str, Vec<PolicyChoice>)>,
        edit_uri: String,
    },
    /// `AphrontFormSelectControl` whose options may sit in `<optgroup>`s:
    /// the groups with a label are optgroups, the others options.
    SelectGroups {
        label: String,
        name: String,
        value: String,
        groups: Vec<OptionGroup>,
    },
    /// `PHUIFormIconSetControl`: the value, the icon shown for it (its
    /// Font Awesome class and label, `None` when the set doesn't have
    /// it), the set's select URI and its button's text.
    IconSet {
        label: String,
        name: String,
        value: String,
        display: Option<(String, String)>,
        select_uri: String,
        button_text: String,
    },
    /// `AphrontFormStaticControl`: HTML.
    Static {
        label: String,
        html: String,
    },
    /// `AphrontFormMarkupControl`: HTML.
    Markup {
        label: String,
        html: String,
    },
    /// `appendRemarkupInstructions()`: the rendered remarkup, which takes
    /// no ID.
    Instructions(String),
    /// `PhabricatorFlagSelectControl`: a checkbox per color, its value and
    /// the URI of its flag's image, none checked.
    FlagColors {
        label: String,
        name: String,
        colors: Vec<(String, String)>,
    },
    /// `AphrontFormRadioButtonControl`: each button's value, label, class
    /// (none when empty) and caption (text), the one of `value` checked.
    Radio {
        label: String,
        name: String,
        value: String,
        buttons: Vec<(String, CheckboxLabel, String, Option<String>)>,
    },
    /// `AphrontFormTextAreaControl`, with its name (none for a text only
    /// shown), height (`very-short`...), whether it is read only and its
    /// sigil.
    TextArea {
        label: String,
        name: Option<String>,
        value: String,
        height: Option<&'static str>,
        read_only: bool,
        sigil: Option<&'static str>,
    },
    /// `AphrontFormFileControl`: a file upload.
    File {
        label: String,
        name: String,
    },
    /// `PHUIFormFileControl`: the file input of the `phui-file-upload`
    /// behavior, which uploads to `/file/dropupload/` and posts the
    /// files' PHIDs as `name`; several files when `multiple`, and the
    /// storage's chunk threshold.
    FileUpload {
        label: String,
        name: String,
        multiple: bool,
        chunk_threshold: Option<i64>,
    },
    /// `AphrontFormHandlesControl` without a label: the values as hidden
    /// inputs (`<name>[]`).
    Handles {
        name: String,
        values: Vec<String>,
    },
    /// `AphrontFormHandlesControl` with a label: the handle list
    /// (`renderHandleList()`, HTML drawn by the caller) in a box with a
    /// small top padding, then the values as hidden inputs (`<name>[]`).
    LabeledHandles {
        label: String,
        name: String,
        values: Vec<String>,
        list: String,
    },
    /// `AphrontFormDividerControl`: a rule.
    Divider,
    /// HTML appended to the form as it is (`appendChild()`), which takes
    /// no ID.
    Html(String),
    /// A control marked "Required" (`setError(true)`).
    Required(Box<Self>),
    /// A control with a caption (`setCaption()`): HTML.
    Captioned(Box<Self>, String),
    /// A control with an error (`setError($message)`), like the short
    /// message of a validation error (`setControlError()`): text.
    Error(Box<Self>, String),
    /// A control whose ID was set before it rendered (`setID()`), with
    /// a `celerity_generate_unique_node_id()` made earlier.
    WithId(Box<Self>, String),
    /// A disabled control (`setDisabled(true)`), as the form previews of
    /// edit engines draw every field: the text, select and icon inputs
    /// `disabled`, the tokenizers, policy and remarkup controls with
    /// their behaviors' `disabled`.
    Disabled(Box<Self>),
    /// A control enabled on purpose (`setDisabled(false)`, as the defaults
    /// form of an edit engine's form draws its fields): the behaviors'
    /// `disabled` is `false`, not `null`.
    Enabled(Box<Self>),
    /// A field hidden by its form, in a form preview
    /// (`addClass('aphront-form-preview-hidden')`).
    PreviewHidden(Box<Self>),
}

/// The label of a checkbox, which renders with its row.
#[derive(Debug, Clone)]
pub(crate) enum CheckboxLabel {
    /// An icon, a space and a text.
    Icon { icon: String, text: String },
    /// A shaded `PHUITagView` of a color.
    Shade { color: String, name: String },
    /// Text.
    Text(String),
    /// HTML.
    Html(String),
}

impl CheckboxLabel {
    fn render(&self, resources: &mut Resources) -> String {
        match self {
            Self::Icon { icon, text } => {
                format!(
                    "{} {}",
                    Icon::new(icon.clone()).render(resources),
                    escape(text)
                )
            }
            Self::Text(text) => escape(text),
            Self::Html(html) => html.clone(),
            Self::Shade { color, name } => {
                resources.require("phui-tag-view-css");
                let core = phutil_tag(
                    "span",
                    &Attrs::new().with("class", "phui-tag-core "),
                    Some(&escape(name)),
                );
                TagView::default().render(
                    resources,
                    "span",
                    Attrs::new().with("href", A::Null).with(
                        "class",
                        format!(
                            "phui-tag-view phui-tag-type-shade phui-tag-{color} phui-tag-shade"
                        ),
                    ),
                    Some(&core),
                )
            }
        }
    }
}

impl Control {
    fn label(&self) -> Option<&str> {
        match self {
            Self::Required(inner)
            | Self::Error(inner, _)
            | Self::WithId(inner, _)
            | Self::Disabled(inner)
            | Self::Enabled(inner)
            | Self::PreviewHidden(inner)
            | Self::Captioned(inner, _) => inner.label(),
            Self::Text { label, .. }
            | Self::EditText { label, .. }
            | Self::EditTokenizer { label, .. }
            | Self::Remarkup { label, .. }
            | Self::Policy { label, .. }
            | Self::Tokenizer { label, .. }
            | Self::SourceTokenizer { label, .. }
            | Self::Select { label, .. }
            | Self::Checkboxes { label, .. }
            | Self::NamedCheckboxes { label, .. }
            | Self::Date { label, .. }
            | Self::SelectGroups { label, .. }
            | Self::Static { label, .. }
            | Self::Markup { label, .. }
            | Self::IconSet { label, .. }
            | Self::FlagColors { label, .. }
            | Self::Radio { label, .. }
            | Self::File { label, .. }
            | Self::FileUpload { label, .. }
            | Self::LabeledHandles { label, .. }
            | Self::TextArea { label, .. } => Some(label),
            Self::Submit { .. }
            | Self::SubmitButton { .. }
            | Self::SubmitCancel { .. }
            | Self::SubmitCancelText { .. }
            | Self::Handles { .. }
            | Self::BoolCheckbox { .. }
            | Self::Divider
            | Self::Instructions(_)
            | Self::Html(_) => None,
        }
    }

    fn custom_class(&self) -> &'static str {
        match self {
            Self::Required(inner)
            | Self::Error(inner, _)
            | Self::WithId(inner, _)
            | Self::Disabled(inner)
            | Self::Enabled(inner)
            | Self::PreviewHidden(inner)
            | Self::Captioned(inner, _) => inner.custom_class(),
            Self::Text { .. } | Self::EditText { .. } => "aphront-form-control-text",
            Self::Tokenizer { .. } | Self::SourceTokenizer { .. } | Self::EditTokenizer { .. } => {
                "aphront-form-control-tokenizer"
            }
            Self::Remarkup { .. } | Self::TextArea { .. } => "aphront-form-control-textarea",
            Self::Policy { .. } => "aphront-form-control-policy",
            Self::Select { .. } | Self::SelectGroups { .. } => "aphront-form-control-select",
            Self::Static { .. } => "aphront-form-control-static",
            Self::Markup { .. } => "aphront-form-control-markup",
            Self::FlagColors { .. } => "phabricator-flag-select-control",
            Self::IconSet { .. } => "phui-form-iconset-control",
            Self::Instructions(_) | Self::Html(_) => "",
            Self::Radio { .. } => "aphront-form-control-radio",
            Self::File { .. } => "aphront-form-file-text",
            Self::FileUpload { .. } => "phui-form-file-upload",
            Self::Handles { .. } | Self::LabeledHandles { .. } => "aphront-form-control-handles",
            Self::Divider => "aphront-form-control-divider",
            Self::Checkboxes { .. } | Self::NamedCheckboxes { .. } | Self::BoolCheckbox { .. } => {
                "aphront-form-control-checkbox"
            }
            Self::Date { .. } => "aphront-form-control-date",
            Self::Submit { .. }
            | Self::SubmitButton { .. }
            | Self::SubmitCancel { .. }
            | Self::SubmitCancelText { .. } => "aphront-form-control-submit",
        }
    }

    /// Whether the control shows "Required" (`setError(true)`).
    fn required(&self) -> bool {
        match self {
            Self::WithId(inner, _)
            | Self::Captioned(inner, _)
            | Self::Disabled(inner)
            | Self::Enabled(inner)
            | Self::PreviewHidden(inner) => inner.required(),
            _ => matches!(
                self,
                Self::EditText { required: true, .. }
                    | Self::Remarkup { required: true, .. }
                    | Self::Required(_)
            ),
        }
    }

    /// The caption, as HTML.
    fn caption(&self) -> Option<&str> {
        match self {
            Self::EditText { caption, .. } => caption.as_deref(),
            Self::Captioned(_, caption) => Some(caption),
            Self::Required(inner)
            | Self::Error(inner, _)
            | Self::WithId(inner, _)
            | Self::Disabled(inner)
            | Self::Enabled(inner)
            | Self::PreviewHidden(inner) => inner.caption(),
            _ => None,
        }
    }

    #[expect(
        clippy::too_many_lines,
        reason = "PHP renders it in one method, whose order the metadata follows"
    )]
    fn input(
        &self,
        resources: &mut Resources,
        (id, user_name): (&str, &str),
        disabled: Option<bool>,
    ) -> String {
        let disabled_attr = || {
            if disabled == Some(true) {
                A::from("disabled")
            } else {
                A::Null
            }
        };
        match self {
            Self::Required(inner)
            | Self::Error(inner, _)
            | Self::WithId(inner, _)
            | Self::PreviewHidden(inner)
            | Self::Captioned(inner, _) => inner.input(resources, (id, user_name), disabled),
            Self::Disabled(inner) => inner.input(resources, (id, user_name), Some(true)),
            Self::Enabled(inner) => inner.input(resources, (id, user_name), Some(false)),
            Self::File { name, .. } => phutil_tag(
                "input",
                &Attrs::new().with("type", "file").with("name", name),
                None,
            ),
            Self::FileUpload {
                name,
                multiple,
                chunk_threshold,
                ..
            } => {
                resources.init_behavior_with(
                    "phui-file-upload",
                    json!({
                        "fileInputID": id,
                        "inputName": name,
                        "uploadURI": "/file/dropupload/",
                        "chunkThreshold": chunk_threshold,
                    }),
                );
                // No value: no `<name>_default` input.
                phutil_tag(
                    "input",
                    &Attrs::new()
                        .with("type", "file")
                        .with(
                            "multiple",
                            if *multiple {
                                A::from("multiple")
                            } else {
                                A::Null
                            },
                        )
                        .with("name", format!("{name}_raw"))
                        .with("id", id)
                        .with("disabled", A::Null),
                    None,
                )
            }
            Self::LabeledHandles {
                name, values, list, ..
            } => {
                let hidden: String = values
                    .iter()
                    .map(|value| {
                        phutil_tag(
                            "input",
                            &Attrs::new()
                                .with("type", "hidden")
                                .with("name", format!("{name}[]"))
                                .with("value", value),
                            None,
                        )
                    })
                    .collect();
                format!("{}{hidden}", div("phui-box pst ", list))
            }
            Self::Handles { name, values } => values
                .iter()
                .map(|value| {
                    phutil_tag(
                        "input",
                        &Attrs::new()
                            .with("type", "hidden")
                            .with("name", format!("{name}[]"))
                            .with("value", value),
                        None,
                    )
                })
                .collect(),
            Self::Divider => phutil_tag("hr", &Attrs::new(), None),
            Self::Radio {
                name,
                value,
                buttons,
                ..
            } => {
                let mut rows = String::new();
                for (button, label, class, caption) in buttons {
                    let button_id = resources.unique_id();
                    let radio = phutil_tag(
                        "input",
                        &Attrs::new()
                            .with("id", &button_id)
                            .with("type", "radio")
                            .with("name", name)
                            .with("value", button)
                            .with("checked", (button == value).then_some("checked")),
                        None,
                    );
                    let label = label.render(resources);
                    let label = phutil_tag(
                        "label",
                        &Attrs::new()
                            .with("for", &button_id)
                            .with("class", (!class.is_empty()).then_some(class.as_str())),
                        Some(&label),
                    );
                    let label = match caption {
                        Some(caption) => {
                            format!(
                                "{label}{}",
                                div("aphront-form-radio-caption", &escape(caption))
                            )
                        }
                        None => label,
                    };
                    let _ = write!(rows, "<tr><td>{radio}</td><th>{label}</th></tr>");
                }
                phutil_tag(
                    "table",
                    &Attrs::new().with("class", "aphront-form-control-radio-layout"),
                    Some(&rows),
                )
            }
            Self::TextArea {
                name,
                value,
                height,
                read_only,
                sigil,
                ..
            } => javelin_tag(
                resources,
                "textarea",
                Attrs::new()
                    .with("name", name.clone())
                    .with("readonly", read_only.then_some("readonly"))
                    .with(
                        "class",
                        height.map_or_else(String::new, |height| {
                            format!("aphront-textarea-{height}")
                        }),
                    )
                    .with("id", id)
                    .with("sigil", *sigil),
                Some(&format!("\n{}", escape(value))),
            ),
            Self::EditText { name, value, .. } => javelin_tag(
                resources,
                "input",
                Attrs::new()
                    .with("type", "text")
                    .with("name", name)
                    .with("value", value.clone())
                    .with("disabled", disabled_attr())
                    .with("id", id),
                None,
            ),
            Self::EditTokenizer {
                name,
                datasource,
                placeholder,
                tokens,
                limit,
                initial,
                ..
            } => edit_tokenizer(
                resources,
                (id, user_name),
                (name, datasource, placeholder),
                tokens,
                (*limit, initial, disabled),
            ),
            Self::Remarkup {
                name,
                value,
                chunk_threshold,
                ..
            } => super::comment::remarkup_input(
                resources,
                &super::comment::RemarkupInput {
                    name: Some(name),
                    id,
                    value,
                    chunk_threshold: *chunk_threshold,
                    can_pin: false,
                    sigil: None,
                    disable_full_screen: false,
                    monospaced: false,
                    disabled,
                },
            ),
            Self::Policy {
                name,
                value,
                capability,
                groups,
                edit_uri,
                ..
            } => policy_input(
                resources,
                (name, value, capability),
                groups,
                (edit_uri, disabled),
            ),
            Self::SubmitCancel { value, cancel_uri } => Self::SubmitCancelText {
                value: value.clone(),
                cancel_uri: cancel_uri.clone(),
                cancel_text: "Cancel".to_owned(),
            }
            .input(resources, (id, user_name), disabled),
            Self::SubmitCancelText {
                value,
                cancel_uri,
                cancel_text,
            } => {
                // `if ($this->getValue())`: no value, no submit button.
                let submit = if value.is_empty() {
                    String::new()
                } else {
                    javelin_tag(
                        resources,
                        "button",
                        Attrs::new()
                            .with("type", "submit")
                            .with("name", "__submit__")
                            .with("sigil", A::Null)
                            .with("disabled", A::Null),
                        Some(&escape(value)),
                    )
                };
                let cancel = Button {
                    text: Some(cancel_text.clone()),
                    color: Some("grey"),
                    icon_last: true,
                    ..Button::link(cancel_uri.clone())
                };
                format!("{submit}{}", cancel.render(resources))
            }
            Self::Text {
                name,
                value,
                placeholder,
                ..
            } => javelin_tag(
                resources,
                "input",
                Attrs::new()
                    .with("type", "text")
                    // An empty name stands for no `setName()`.
                    .with("name", (!name.is_empty()).then_some(name.as_str()))
                    .with("value", value.clone())
                    .with("disabled", A::Null)
                    .with("autocomplete", A::Null)
                    .with("id", id)
                    .with("sigil", A::Null)
                    .with("placeholder", placeholder.clone())
                    .with("autofocus", A::Null),
                None,
            ),
            Self::Tokenizer {
                name,
                datasource,
                placeholder,
                tokens,
                ..
            } => basic_tokenizer(
                resources,
                (id, user_name),
                (
                    name,
                    &format!("/typeahead/class/{datasource}/"),
                    placeholder,
                ),
                Some(&format!("/typeahead/browse/{datasource}/")),
                tokens,
            ),
            Self::SourceTokenizer {
                name,
                src,
                placeholder,
                tokens,
                ..
            } => basic_tokenizer(
                resources,
                (id, user_name),
                (name, src, placeholder),
                None,
                tokens,
            ),
            Self::Select {
                name,
                value,
                options,
                ..
            } => {
                let mut selected_already = false;
                let mut rendered = String::new();
                for (key, label) in options {
                    let selected = if !selected_already && value.as_deref() == Some(key.as_str()) {
                        selected_already = true;
                        Some("selected")
                    } else {
                        None
                    };
                    rendered.push_str(&phutil_tag(
                        "option",
                        &Attrs::new()
                            .with("selected", selected)
                            .with("value", key)
                            .with("disabled", A::Null),
                        Some(&escape(label)),
                    ));
                }
                javelin_tag(
                    resources,
                    "select",
                    Attrs::new()
                        .with("name", name)
                        .with("disabled", disabled_attr())
                        .with("id", id),
                    Some(&rendered),
                )
            }
            Self::BoolCheckbox {
                name,
                text,
                checked,
            } => {
                let checkbox = phutil_tag(
                    "input",
                    &Attrs::new()
                        .with("id", id)
                        .with("type", "checkbox")
                        .with("name", name)
                        .with("value", "1")
                        .with("checked", checked.then_some("checked"))
                        .with("disabled", disabled_attr()),
                    None,
                );
                let label = phutil_tag("label", &Attrs::new().with("for", id), Some(&escape(text)));
                let row = phutil_tag(
                    "tr",
                    &Attrs::new(),
                    Some(&format!(
                        "{}{}",
                        phutil_tag("td", &Attrs::new(), Some(&checkbox)),
                        phutil_tag("th", &Attrs::new(), Some(&label))
                    )),
                );
                let exists = phutil_tag(
                    "input",
                    &Attrs::new()
                        .with("type", "hidden")
                        .with("name", format!("{name}.exists"))
                        .with("value", "1"),
                    None,
                );
                phutil_tag(
                    "table",
                    &Attrs::new().with("class", "aphront-form-control-checkbox-layout"),
                    Some(&format!("{row}{exists}")),
                )
            }
            Self::Checkboxes { .. } | Self::NamedCheckboxes { .. } => {
                let boxes: Vec<(&str, &str, &CheckboxLabel, bool)> = match self {
                    Self::Checkboxes { name, boxes, .. } => boxes
                        .iter()
                        .map(|(value, label, checked)| {
                            (name.as_str(), value.as_str(), label, *checked)
                        })
                        .collect(),
                    Self::NamedCheckboxes { boxes, .. } => boxes
                        .iter()
                        .map(|(name, value, label, checked)| {
                            (name.as_str(), value.as_str(), label, *checked)
                        })
                        .collect(),
                    _ => Vec::new(),
                };
                let mut rows = String::new();
                for (name, value, label, checked) in boxes {
                    let id = resources.unique_id();
                    let checkbox = phutil_tag(
                        "input",
                        &Attrs::new()
                            .with("id", &id)
                            .with("type", "checkbox")
                            .with("name", name)
                            .with("value", value)
                            .with("checked", checked.then_some("checked"))
                            .with("disabled", A::Null),
                        None,
                    );
                    let label = phutil_tag(
                        "label",
                        &Attrs::new().with("for", &id),
                        Some(&label.render(resources)),
                    );
                    rows.push_str(&phutil_tag(
                        "tr",
                        &Attrs::new(),
                        Some(&format!(
                            "{}{}",
                            phutil_tag("td", &Attrs::new(), Some(&checkbox)),
                            phutil_tag("th", &Attrs::new(), Some(&label))
                        )),
                    ));
                }
                phutil_tag(
                    "table",
                    &Attrs::new().with("class", "aphront-form-control-checkbox-layout"),
                    Some(&rows),
                )
            }
            Self::Date {
                name,
                date,
                time,
                time_values,
                time_format,
                date_format,
                week_start,
                allow_null,
                off,
                ..
            } => {
                let checkbox = if *allow_null {
                    javelin_tag(
                        resources,
                        "input",
                        Attrs::new()
                            .with("type", "checkbox")
                            .with("name", format!("{name}_e"))
                            .with("sigil", "calendar-enable")
                            .with("class", "aphront-form-date-enabled-input")
                            .with("value", "1")
                            .with("checked", (!*off).then_some("checked")),
                        None,
                    )
                } else {
                    String::new()
                };
                let date_input = javelin_tag(
                    resources,
                    "input",
                    Attrs::new()
                        .with("autocomplete", "off")
                        .with("name", format!("{name}_d"))
                        .with("sigil", "date-input")
                        .with("value", date)
                        .with("type", "text")
                        .with("class", "aphront-form-date-input"),
                    Some(""),
                );
                let date_div = javelin_tag(
                    resources,
                    "div",
                    Attrs::new().with("class", "aphront-form-date-input-container"),
                    Some(&date_input),
                );
                let icon = Icon::new("fa-calendar").render(resources);
                let calendar = javelin_tag(
                    resources,
                    "a",
                    Attrs::new()
                        .with("href", "#")
                        .with("class", "calendar-button")
                        .with("sigil", "calendar-button"),
                    Some(&icon),
                );
                let time_id = resources.unique_id();
                let values: Vec<Value> = time_values
                    .iter()
                    .enumerate()
                    .map(|(key, time)| json!([key, time]))
                    .collect();
                resources.init_behavior_with(
                    "time-typeahead",
                    json!({
                        "startTimeID": time_id,
                        "endTimeID": null,
                        "timeValues": values,
                        "format": time_format,
                    }),
                );
                let time_input = javelin_tag(
                    resources,
                    "input",
                    Attrs::new()
                        .with("autocomplete", "off")
                        .with("name", format!("{name}_t"))
                        .with("sigil", "time-input")
                        .with("value", time)
                        .with("type", "text")
                        .with("class", "aphront-form-time-input"),
                    Some(""),
                );
                let time_div = javelin_tag(
                    resources,
                    "div",
                    Attrs::new()
                        .with("id", &time_id)
                        .with("class", "aphront-form-time-input-container"),
                    Some(&time_input),
                );
                resources.init_behavior_with(
                    "fancy-datepicker",
                    json!({"format": date_format, "weekStart": week_start}),
                );
                javelin_tag(
                    resources,
                    "div",
                    Attrs::new()
                        .with(
                            "class",
                            if *off {
                                "aphront-form-date-container datepicker-disabled"
                            } else {
                                "aphront-form-date-container"
                            },
                        )
                        .with("sigil", "phabricator-date-control")
                        .with("meta", json!({"disabled": off}))
                        .with("id", id),
                    Some(&format!("{checkbox}{date_div}{calendar}{time_div}")),
                )
            }
            Self::SelectGroups {
                name,
                value,
                groups,
                ..
            } => {
                // `renderOptions()`: one selection per optgroup, and one
                // among the options outside them.
                let mut rendered = String::new();
                let mut selected_already = false;
                for (group, options) in groups {
                    let mut group_selected = false;
                    let flag = if group.is_some() {
                        &mut group_selected
                    } else {
                        &mut selected_already
                    };
                    let mut tags = String::new();
                    for (key, label) in options {
                        let selected = (!*flag && key == value).then(|| {
                            *flag = true;
                            "selected"
                        });
                        tags.push_str(&phutil_tag(
                            "option",
                            &Attrs::new()
                                .with("selected", selected)
                                .with("value", key)
                                .with("disabled", A::Null),
                            Some(&escape(label)),
                        ));
                    }
                    match group {
                        Some(group) => rendered.push_str(&phutil_tag(
                            "optgroup",
                            &Attrs::new().with("label", group),
                            Some(&tags),
                        )),
                        None => rendered.push_str(&tags),
                    }
                }
                javelin_tag(
                    resources,
                    "select",
                    Attrs::new()
                        .with("name", name)
                        .with("disabled", A::Null)
                        .with("id", id),
                    Some(&rendered),
                )
            }
            Self::Static { html, .. }
            | Self::Markup { html, .. }
            | Self::Instructions(html)
            | Self::Html(html) => html.clone(),
            Self::IconSet {
                name,
                value,
                display,
                select_uri,
                button_text,
                ..
            } => {
                resources.init_behavior("choose-control");
                let input_id = resources.unique_id();
                let display_id = resources.unique_id();
                let button = javelin_tag(
                    resources,
                    "a",
                    Attrs::new()
                        .with("href", "#")
                        .with(
                            "class",
                            if disabled == Some(true) {
                                "button button-grey disabled"
                            } else {
                                "button button-grey"
                            },
                        )
                        .with("sigil", "phui-form-iconset-button"),
                    Some(&escape(button_text)),
                );
                // `renderIconForControl()`, rendered at once.
                let display = display.as_ref().map(|(icon, label)| {
                    let icon = Icon::new(icon.clone()).render(resources);
                    phutil_tag(
                        "span",
                        &Attrs::new(),
                        Some(&format!("{icon} {}", escape(label))),
                    )
                });
                let display_cell = phutil_tag(
                    "td",
                    &Attrs::new()
                        .with("class", "phui-form-iconset-display-cell")
                        .with("id", &display_id),
                    Some(&display.unwrap_or_default()),
                );
                let button_cell = phutil_tag(
                    "td",
                    &Attrs::new().with("class", "phui-form-iconset-button-cell"),
                    Some(&button),
                );
                let row = phutil_tag(
                    "tr",
                    &Attrs::new(),
                    Some(&format!("{display_cell}{button_cell}")),
                );
                let layout = javelin_tag(
                    resources,
                    "table",
                    Attrs::new()
                        .with("class", "phui-form-iconset-table")
                        .with("sigil", "phui-form-iconset")
                        .with(
                            "meta",
                            json!({
                                "uri": select_uri,
                                "inputID": input_id,
                                "displayID": display_id,
                            }),
                        ),
                    Some(&row),
                );
                let hidden = phutil_tag(
                    "input",
                    &Attrs::new()
                        .with("type", "hidden")
                        .with("disabled", disabled_attr())
                        .with("name", name)
                        .with("value", value)
                        .with("id", &input_id),
                    None,
                );
                format!("{hidden}{layout}")
            }
            Self::FlagColors { name, colors, .. } => {
                resources.require("phabricator-flag-css");
                let mut labels = String::new();
                for (value, uri) in colors {
                    let icon = Icon::image(uri.clone(), None).render(resources);
                    let input = phutil_tag(
                        "input",
                        &Attrs::new()
                            .with("type", "checkbox")
                            .with("name", format!("{name}[]"))
                            .with("value", value)
                            .with("checked", A::Null)
                            .with("class", "phabricator-flag-select-checkbox"),
                        None,
                    );
                    labels.push_str(&phutil_tag(
                        "label",
                        &Attrs::new().with("class", "phabricator-flag-select-label"),
                        Some(&format!("{icon}{input}")),
                    ));
                }
                labels
            }
            Self::Submit { value } => javelin_tag(
                resources,
                "button",
                Attrs::new()
                    .with("type", "submit")
                    .with("name", "__submit__")
                    .with("sigil", A::Null)
                    .with("disabled", A::Null),
                Some(&escape(value)),
            ),
            Self::SubmitButton { value, button } => {
                let submit = javelin_tag(
                    resources,
                    "button",
                    Attrs::new()
                        .with("type", "submit")
                        .with("name", "__submit__")
                        .with("sigil", A::Null)
                        .with("disabled", A::Null),
                    Some(&escape(value)),
                );
                format!("{submit}{}", button.render(resources))
            }
        }
    }

    /// The ID set before rendering ([`Self::WithId`]).
    fn preset_id(&self) -> Option<&str> {
        match self {
            Self::WithId(_, id) => Some(id),
            Self::Required(inner)
            | Self::Error(inner, _)
            | Self::Disabled(inner)
            | Self::Enabled(inner)
            | Self::PreviewHidden(inner)
            | Self::Captioned(inner, _) => inner.preset_id(),
            _ => None,
        }
    }

    /// Whether a form preview hides the field ([`Self::PreviewHidden`]).
    fn preview_hidden(&self) -> bool {
        match self {
            Self::PreviewHidden(_) => true,
            Self::Required(inner)
            | Self::Error(inner, _)
            | Self::Disabled(inner)
            | Self::Enabled(inner)
            | Self::WithId(inner, _)
            | Self::Captioned(inner, _) => inner.preview_hidden(),
            _ => false,
        }
    }

    /// `AphrontFormControl::render()`.
    pub(crate) fn render(&self, resources: &mut Resources, user_name: &str) -> String {
        if let Self::Html(html) = self {
            return html.clone();
        }
        if let Self::Instructions(html) = self {
            // `PHUIRemarkupView` in its `aphront-form-instructions` div.
            return div(
                "aphront-form-instructions",
                &div("phabricator-remarkup", html),
            );
        }
        let id = match self.preset_id() {
            Some(id) => id.to_owned(),
            None => resources.unique_id(),
        };
        let input = div(
            "aphront-form-input",
            &self.input(resources, (&id, user_name), None),
        );
        let mut custom_class = self.custom_class().to_owned();
        if self.preview_hidden() {
            custom_class.push_str(" aphront-form-preview-hidden");
        }
        let error = if let Self::Error(_, message) = self {
            phutil_tag(
                "span",
                &Attrs::new().with("class", "aphront-form-error"),
                Some(&escape(message)),
            )
        } else if self.required() {
            phutil_tag(
                "span",
                &Attrs::new().with("class", "aphront-form-error aphront-form-required"),
                Some("Required"),
            )
        } else {
            String::new()
        };
        let label = match self.label() {
            Some(label) if !label.is_empty() => phutil_tag(
                "label",
                &Attrs::new()
                    .with("class", "aphront-form-label")
                    .with("for", &id),
                Some(&format!("{}{error}", escape(label))),
            ),
            _ => {
                custom_class.push_str(" aphront-form-control-nolabel");
                String::new()
            }
        };
        let caption = self
            .caption()
            .map(|caption| div("aphront-form-caption", caption))
            .unwrap_or_default();
        phutil_tag(
            "div",
            &Attrs::new()
                .with(
                    "class",
                    format!("aphront-form-control grouped {custom_class}"),
                )
                .with("id", A::Null)
                .with("style", A::Null),
            Some(&format!("{label}{error}{input}{caption}")),
        )
    }
}

/// `AphrontFormTokenizerControl` (`AphrontTokenizerTemplateView`): its
/// datasource's URI, its browse URI (`None` for datasources which can't
/// be browsed) and its tokens.
fn basic_tokenizer(
    resources: &mut Resources,
    (id, user_name): (&str, &str),
    (name, src, placeholder): (&str, &str, &str),
    browse: Option<&str>,
    tokens: &[Token],
) -> String {
    let map = |field: &dyn Fn(&Token) -> Value| -> Value {
        if tokens.is_empty() {
            return json!([]);
        }
        Value::Object(
            tokens
                .iter()
                .map(|token| (token.key.clone(), field(token)))
                .collect::<Map<String, Value>>(),
        )
    };
    resources.init_behavior_with(
        "aphront-basic-tokenizer",
        json!({
            "id": id,
            "src": src,
            "value": map(&|token| json!(token.value)),
            "icons": map(&|token| json!(token.icon)),
            "types": map(&|token| token.type_value()),
            "colors": map(&|token| json!(token.color)),
            "availabilityColors": map(&|_| Value::Null),
            "limit": null,
            // A logged-out visitor has no username: `null`.
            "username": (!user_name.is_empty()).then_some(user_name),
            "placeholder": placeholder,
            "browseURI": browse,
            "disabled": null,
        }),
    );
    // `AphrontTokenizerTemplateView`.
    resources.require("aphront-tokenizer-control-css");
    let mut content: String = tokens
        .iter()
        .map(|token| token.render(resources, name))
        .collect();
    content.push_str(&javelin_tag(
        resources,
        "input",
        Attrs::new()
            .with("mustcapture", true)
            .with("name", name)
            .with("class", "jx-tokenizer-input")
            .with("sigil", "tokenizer-input")
            .with("style", "width: 0px;")
            .with("disabled", "disabled")
            .with("type", "text"),
        None,
    ));
    content.push_str(&phutil_tag(
        "div",
        &Attrs::new().with("style", "clear: both;"),
        Some(""),
    ));
    let container = javelin_tag(
        resources,
        "div",
        Attrs::new()
            .with("id", id)
            .with("class", "jx-tokenizer-container")
            .with("sigil", "tokenizer-container"),
        Some(&content),
    );
    let mut button = Button {
        icon: Some(Icon::new("fa-search")),
        color: Some("grey"),
        ..Button::default()
    };
    button.tag = "a";
    button
        .view
        .classes
        .push("tokenizer-browse-button".to_owned());
    button.view.sigils.push("tokenizer-browse".to_owned());
    let browse_button = button.render(resources);
    javelin_tag(
        resources,
        "div",
        Attrs::new()
            .with(
                "class",
                if browse.is_some() {
                    "jx-tokenizer-frame has-browse"
                } else {
                    "jx-tokenizer-frame"
                },
            )
            .with("sigil", "tokenizer-frame"),
        Some(&format!("{container}{browse_button}")),
    )
}

/// `AphrontFormTokenizerControl::renderInput()` of an edit field.
fn edit_tokenizer(
    resources: &mut Resources,
    (id, user_name): (&str, &str),
    (name, datasource, placeholder): (&str, &str, &str),
    tokens: &[Token],
    (limit, initial, disabled): (Option<i64>, &[String], Option<bool>),
) -> String {
    let browse = format!("/typeahead/browse/{datasource}/");
    let map = |field: &dyn Fn(&Token) -> Value| -> Value {
        if tokens.is_empty() {
            return json!([]);
        }
        Value::Object(
            tokens
                .iter()
                .map(|token| (token.key.clone(), field(token)))
                .collect::<Map<String, Value>>(),
        )
    };
    resources.init_behavior_with(
        "aphront-basic-tokenizer",
        json!({
            "id": id,
            "src": format!("/typeahead/class/{datasource}/"),
            "value": map(&|token| json!(token.value)),
            "icons": map(&|token| json!(token.icon)),
            "types": map(&|token| token.type_value()),
            "colors": map(&|token| json!(token.color)),
            "availabilityColors": map(&|_| Value::Null),
            "limit": limit,
            // A logged-out visitor has no username: `null`.
            "username": (!user_name.is_empty()).then_some(user_name),
            "placeholder": placeholder,
            "browseURI": browse,
            "disabled": disabled,
        }),
    );
    // `AphrontTokenizerTemplateView`.
    resources.require("aphront-tokenizer-control-css");
    let mut content: String = tokens
        .iter()
        .map(|token| token.render(resources, name))
        .collect();
    content.push_str(&javelin_tag(
        resources,
        "input",
        Attrs::new()
            .with("mustcapture", true)
            .with("name", name)
            .with("class", "jx-tokenizer-input")
            .with("sigil", "tokenizer-input")
            .with("style", "width: 0px;")
            .with("disabled", "disabled")
            .with("type", "text"),
        None,
    ));
    content.push_str(&phutil_tag(
        "div",
        &Attrs::new().with("style", "clear: both;"),
        Some(""),
    ));
    let container = javelin_tag(
        resources,
        "div",
        Attrs::new()
            .with("id", id)
            .with("class", "jx-tokenizer-container")
            .with("sigil", "tokenizer-container"),
        Some(&content),
    );
    let mut button = Button {
        icon: Some(Icon::new("fa-search")),
        color: Some("grey"),
        ..Button::default()
    };
    button.tag = "a";
    button
        .view
        .classes
        .push("tokenizer-browse-button".to_owned());
    button.view.sigils.push("tokenizer-browse".to_owned());
    let browse_button = button.render(resources);
    // An empty value is a null PHID (a logged-out visitor's, as the
    // invitee of a new calendar event): no `value` attribute.
    let initial: String = initial
        .iter()
        .map(|value| {
            phutil_tag(
                "input",
                &Attrs::new()
                    .with("type", "hidden")
                    .with("name", format!("{name}.initial[]"))
                    .with("value", (!value.is_empty()).then_some(value.as_str())),
                None,
            )
        })
        .collect();
    javelin_tag(
        resources,
        "div",
        Attrs::new()
            .with("class", "jx-tokenizer-frame has-browse")
            .with("sigil", "tokenizer-frame"),
        Some(&format!("{container}{browse_button}{initial}")),
    )
}

/// `PhabricatorPolicyType::getPolicyTypeName()`.
fn policy_type_name(kind: &str) -> &'static str {
    match kind {
        "global" => "Basic Policies",
        "object" => "Object Policies",
        "user" => "User Policies",
        "custom" => "Advanced",
        "project" => "Members of Project...",
        _ => "Other Policies",
    }
}

/// `AphrontFormPolicyControl::renderInput()` without spaces.
fn policy_input(
    resources: &mut Resources,
    (name, value, capability): (&str, &str, &str),
    groups: &[(&'static str, Vec<PolicyChoice>)],
    (edit_uri, disabled): (&str, Option<bool>),
) -> String {
    let control_id = resources.unique_id();
    let input_id = resources.unique_id();
    let mut options = Map::new();
    let mut order = Map::new();
    let mut labels = Map::new();
    for (kind, choices) in groups {
        for choice in choices {
            let mut option = Map::new();
            option.insert("name".to_owned(), json!(choice.name));
            option.insert("full".to_owned(), json!(choice.name));
            option.insert("icon".to_owned(), json!(choice.icon));
            if let Some(sort) = &choice.sort {
                option.insert("sort".to_owned(), json!(sort));
            }
            options.insert(choice.key.clone(), Value::Object(option));
        }
        order.insert(
            (*kind).to_owned(),
            json!(choices.iter().map(|choice| &choice.key).collect::<Vec<_>>()),
        );
        labels.insert((*kind).to_owned(), json!(policy_type_name(kind)));
    }
    let selected = groups
        .iter()
        .flat_map(|(_, choices)| choices)
        .find(|choice| choice.key == value);
    resources.init_behavior_with(
        "policy-control",
        json!({
            "controlID": control_id,
            "inputID": input_id,
            "options": options,
            "groups": groups.iter().map(|(kind, _)| *kind).collect::<Vec<_>>(),
            "order": order,
            "labels": labels,
            "value": value,
            "capability": capability,
            "editURI": edit_uri,
            "customKey": "select:custom",
            "projectKey": "select:project",
            "disabled": disabled,
        }),
    );
    let caret = phutil_tag("span", &Attrs::new().with("class", "caret"), Some(""));
    let (icon, label) = match selected {
        Some(choice) => (
            Icon::new(choice.icon.clone()).render(resources),
            escape(&choice.name),
        ),
        None => (String::new(), String::new()),
    };
    let label = javelin_tag(
        resources,
        "span",
        Attrs::new()
            .with("sigil", "policy-label")
            .with("class", "phui-button-text"),
        Some(&format!("{icon}{label}")),
    );
    let button = javelin_tag(
        resources,
        "a",
        Attrs::new()
            .with(
                "class",
                "button button-grey dropdown has-icon has-text policy-control",
            )
            .with("href", "#")
            .with("mustcapture", true)
            .with("sigil", "policy-control")
            .with("id", &control_id),
        Some(&format!("{caret}{label}")),
    );
    let input = phutil_tag(
        "input",
        &Attrs::new()
            .with("type", "hidden")
            .with("id", &input_id)
            .with("name", name)
            .with("value", value),
        None,
    );
    phutil_tag("div", &Attrs::new(), Some(&format!("{button}{input}")))
}

/// `AphrontFormView::buildLayoutView()`: the controls without the form,
/// as a dialog shows them (`appendForm()`).
pub(crate) fn layout_view(
    resources: &mut Resources,
    user_name: &str,
    controls: &[Control],
) -> String {
    let rendered: String = controls
        .iter()
        .map(|control| control.render(resources, user_name))
        .collect();
    div("phui-form-view", &rendered)
}

/// [`layout_view()`] of a full width form (`setFullWidth(true)`), or a
/// `PHUIFormLayoutView` set so.
pub(crate) fn full_width_layout_view(
    resources: &mut Resources,
    user_name: &str,
    controls: &[Control],
) -> String {
    let rendered: String = controls
        .iter()
        .map(|control| control.render(resources, user_name))
        .collect();
    div("phui-form-view phui-form-full-width", &rendered)
}

/// `AphrontFormView::render()`: a form posted to `action`.
pub(crate) fn form_view(
    resources: &mut Resources,
    csrf_token: &str,
    user_name: &str,
    action: &str,
    controls: &[Control],
) -> String {
    form_view_with(
        resources,
        csrf_token,
        user_name,
        Some(action),
        &[],
        controls,
    )
}

/// `AphrontFormView::render()` of a form posted to `action` (its own URI
/// without one), with hidden inputs (`addHiddenInput()`): names and
/// values.
pub(crate) fn form_view_with(
    resources: &mut Resources,
    csrf_token: &str,
    user_name: &str,
    action: Option<&str>,
    hidden: &[(&str, &str)],
    controls: &[Control],
) -> String {
    form_view_encoded(
        resources,
        (csrf_token, user_name),
        (action, None),
        hidden,
        controls,
    )
}

/// `AphrontFormView::render()` of a form sent with `GET` to the page's
/// own URI (`setMethod('GET')`): no CSRF inputs.
pub(crate) fn get_form_view(
    resources: &mut Resources,
    user_name: &str,
    controls: &[Control],
) -> String {
    resources.require("phui-form-view-css");
    let rendered: String = controls
        .iter()
        .map(|control| control.render(resources, user_name))
        .collect();
    let layout = div("phui-form-view", &rendered);
    super::page::form(
        resources,
        "",
        Attrs::new()
            .with("class", "")
            .with("action", A::Null)
            .with("method", "GET")
            .with("enctype", A::Null)
            .with("sigil", A::Null)
            .with("meta", A::Null)
            .with("id", A::Null),
        &layout,
    )
}

/// [`form_view_with()`] of a form with an encoding (`setEncType()`):
/// `multipart/form-data` for file uploads.
pub(crate) fn form_view_encoded(
    resources: &mut Resources,
    (csrf_token, user_name): (&str, &str),
    (action, enctype): (Option<&str>, Option<&str>),
    hidden: &[(&str, &str)],
    controls: &[Control],
) -> String {
    resources.require("phui-form-view-css");
    let mut rendered: String = hidden
        .iter()
        .map(|(name, value)| {
            phutil_tag(
                "input",
                &Attrs::new()
                    .with("type", "hidden")
                    .with("name", *name)
                    .with("value", *value),
                None,
            )
        })
        .collect();
    for control in controls {
        rendered.push_str(&control.render(resources, user_name));
    }
    let layout = div("phui-form-view", &rendered);
    super::page::form(
        resources,
        csrf_token,
        Attrs::new()
            .with("class", "")
            .with("action", action)
            .with("method", "POST")
            .with("enctype", enctype)
            .with("sigil", A::Null)
            .with("meta", A::Null)
            .with("id", A::Null),
        &layout,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rendered(control: &Control) -> (String, Resources) {
        let mut resources = Resources::new(0);
        let html = control.render(&mut resources, "alice");
        (html, resources)
    }

    #[test]
    fn disabled_controls_render_as_form_previews_draw_them() {
        let text = Control::EditText {
            label: "Name".to_owned(),
            name: "name".to_owned(),
            value: None,
            required: true,
            caption: None,
        };
        let (html, _) = rendered(&Control::Disabled(Box::new(text.clone())));
        assert_eq!(
            html,
            "<div class=\"aphront-form-control grouped aphront-form-control-text\">\
             <label class=\"aphront-form-label\" for=\"UQ0_0\">Name<span class=\"aphront-form-error \
             aphront-form-required\">Required</span></label><span class=\"aphront-form-error \
             aphront-form-required\">Required</span><div class=\"aphront-form-input\"><input \
             type=\"text\" name=\"name\" disabled=\"disabled\" id=\"UQ0_0\" /></div></div>"
        );
        // A hidden field: the class, and "Hidden" in the place of "Required".
        let hidden = Control::Error(
            Box::new(Control::PreviewHidden(Box::new(Control::Disabled(
                Box::new(text.clone()),
            )))),
            "Hidden".to_owned(),
        );
        let (html, _) = rendered(&hidden);
        assert!(
            html.starts_with(
                "<div class=\"aphront-form-control grouped aphront-form-control-text \
                 aphront-form-preview-hidden\"><label class=\"aphront-form-label\" \
                 for=\"UQ0_0\">Name<span class=\"aphront-form-error\">Hidden</span></label>"
            ),
            "{html}"
        );
        // Enabled controls don't change.
        let (html, _) = rendered(&text);
        assert!(!html.contains("disabled"), "{html}");
    }

    #[test]
    fn disabled_selects_icons_and_tokenizers() {
        let select = Control::Disabled(Box::new(Control::Select {
            label: "Color".to_owned(),
            name: "color".to_owned(),
            value: Some("blue".to_owned()),
            options: vec![("blue".to_owned(), "Blue".to_owned())],
        }));
        let (html, _) = rendered(&select);
        assert!(
            html.contains("<select name=\"color\" disabled=\"disabled\" id=\"UQ0_0\">"),
            "{html}"
        );
        let icons = Control::Disabled(Box::new(Control::IconSet {
            label: "Icon".to_owned(),
            name: "icon".to_owned(),
            value: "project".to_owned(),
            display: Some(("fa-briefcase".to_owned(), "Project".to_owned())),
            select_uri: "/file/iconset/projects/select/".to_owned(),
            button_text: "Choose Icon...".to_owned(),
        }));
        let (html, _) = rendered(&icons);
        assert!(
            html.contains("<input type=\"hidden\" disabled=\"disabled\" name=\"icon\""),
            "{html}"
        );
        assert!(
            html.contains("class=\"button button-grey disabled\""),
            "{html}"
        );
        let tokenizer = Control::Disabled(Box::new(Control::EditTokenizer {
            label: "Subscribers".to_owned(),
            name: "subscriberPHIDs".to_owned(),
            datasource: "PhabricatorMetaMTAMailableDatasource".to_owned(),
            placeholder: "Type...".to_owned(),
            tokens: Vec::new(),
            limit: None,
            initial: Vec::new(),
        }));
        let (_, resources) = rendered(&tokenizer);
        let behaviors = format!("{resources:?}");
        assert!(
            behaviors.contains("\"disabled\": Bool(true)"),
            "{behaviors}"
        );
    }
}
