//! PHP's views, for the pages of the Phabricator style
//! ([`crate::style`]): the same markup, classes, Javelin metadata and
//! behaviors as `phutil_tag()`, `javelin_tag()` and the `PHUI*` views
//! render, in the same order, so a page is PHP's byte for byte (CSRF
//! tokens aside).
//!
//! PHP renders a view when the tag around it is built, and numbers the
//! metadata (`data-meta`) and the node IDs (`UQ0_n`) as it goes: the
//! functions here render when PHP does, so callers build the pieces of a
//! page in the order PHP renders them. Every function takes the page's
//! [`Resources`], which counts the IDs and collects the metadata, the
//! behaviors and the resources the views require.

pub(crate) mod comment;
pub(crate) mod edit_page;
pub(crate) mod form;
pub(crate) mod fuel;
pub(crate) mod layout;
pub(crate) mod page;
pub(crate) mod source;
pub(crate) mod timeline;
pub(crate) mod views;

use std::fmt::Write as _;

use serde_json::Value;

pub(crate) use crate::celerity::Resources;
use crate::diff_html::escape;

/// A tag attribute, as PHP's attribute arrays hold them.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum A {
    /// `null`: not rendered (and not `isset()`).
    Null,
    Text(String),
    /// `meta`: Javelin metadata.
    Meta(Value),
    /// `mustcapture`, `aural` and `print`.
    Flag(bool),
    /// A `PhutilSafeHTML` value, which `phutil_tag()` doesn't escape.
    Html(String),
}

impl From<&str> for A {
    fn from(text: &str) -> Self {
        Self::Text(text.to_owned())
    }
}

impl From<String> for A {
    fn from(text: String) -> Self {
        Self::Text(text)
    }
}

impl From<&String> for A {
    fn from(text: &String) -> Self {
        Self::Text(text.clone())
    }
}

impl<T: Into<Self>> From<Option<T>> for A {
    fn from(value: Option<T>) -> Self {
        value.map_or(Self::Null, Into::into)
    }
}

impl From<bool> for A {
    fn from(flag: bool) -> Self {
        Self::Flag(flag)
    }
}

impl From<Value> for A {
    fn from(meta: Value) -> Self {
        Self::Meta(meta)
    }
}

/// A PHP array of attributes: keys keep the place they were first set
/// at.
#[derive(Debug, Clone, Default, PartialEq)]
pub(crate) struct Attrs(Vec<(&'static str, A)>);

impl Attrs {
    pub(crate) fn new() -> Self {
        Self::default()
    }

    /// Sets `key`, in place when it is there.
    pub(crate) fn set(&mut self, key: &'static str, value: impl Into<A>) {
        let value = value.into();
        match self.0.iter_mut().find(|(known, _)| *known == key) {
            Some((_, old)) => *old = value,
            None => self.0.push((key, value)),
        }
    }

    pub(crate) fn with(mut self, key: &'static str, value: impl Into<A>) -> Self {
        self.set(key, value);
        self
    }

    pub(crate) fn get(&self, key: &str) -> Option<&A> {
        self.0
            .iter()
            .find(|(known, _)| *known == key)
            .map(|(_, value)| value)
    }

    /// `isset($attributes[$key])`.
    pub(crate) fn isset(&self, key: &str) -> bool {
        self.get(key).is_some_and(|value| *value != A::Null)
    }

    fn text(&self, key: &str) -> Option<&str> {
        match self.get(key) {
            Some(A::Text(text)) => Some(text),
            _ => None,
        }
    }

    fn remove(&mut self, key: &str) {
        self.0.retain(|(known, _)| *known != key);
    }
}

/// Tags which close themselves when they have no content.
const SELF_CLOSING: [&str; 17] = [
    "area", "base", "br", "col", "command", "embed", "frame", "hr", "img", "input", "keygen",
    "link", "meta", "param", "source", "track", "wbr",
];

/// `phutil_tag()`: `content` is HTML, escaped by the caller; `None` closes
/// the tags which can close themselves.
pub(crate) fn phutil_tag(tag: &str, attributes: &Attrs, content: Option<&str>) -> String {
    let mut html = format!("<{tag}");
    for (key, value) in &attributes.0 {
        let text = match value {
            A::Null => continue,
            A::Text(text) => escape(text),
            A::Html(html) => html.clone(),
            A::Flag(flag) => if *flag { "1" } else { "" }.to_owned(),
            A::Meta(_) => "Array".to_owned(),
        };
        let _ = write!(html, " {key}=\"{text}\"");
    }
    match content {
        None if SELF_CLOSING.contains(&tag) => {
            html.push_str(" />");
            return html;
        }
        content => {
            html.push('>');
            html.push_str(content.unwrap_or_default());
        }
    }
    let _ = write!(html, "</{tag}>");
    html
}

/// `phutil_tag()` of a `div` with a class (`phutil_tag_div()`).
pub(crate) fn div(class: &str, content: &str) -> String {
    phutil_tag("div", &Attrs::new().with("class", class), Some(content))
}

/// `javelin_tag()`: `sigil`, `meta` and `mustcapture` become `data-`
/// attributes (the metadata goes to `resources`), `aural` and `print`
/// classes.
pub(crate) fn javelin_tag(
    resources: &mut Resources,
    tag: &str,
    attributes: Attrs,
    content: Option<&str>,
) -> String {
    javelin_tag_lazy(resources, tag, attributes, |_| content.map(str::to_owned))
}

/// [`javelin_tag()`] whose content renders after the tag's metadata, as
/// PHP renders views passed as content.
pub(crate) fn javelin_tag_lazy(
    resources: &mut Resources,
    tag: &str,
    mut attributes: Attrs,
    content: impl FnOnce(&mut Resources) -> Option<String>,
) -> String {
    if attributes.isset("sigil") || attributes.isset("meta") || attributes.isset("mustcapture") {
        let keys: Vec<&'static str> = attributes.0.iter().map(|(key, _)| *key).collect();
        for key in keys {
            match key {
                "sigil" => {
                    if let Some(A::Text(sigil)) = attributes.get("sigil").cloned() {
                        attributes.set("data-sigil", sigil);
                    }
                    attributes.remove("sigil");
                }
                "meta" => {
                    if let Some(A::Meta(meta)) = attributes.get("meta").cloned() {
                        let id = resources.add_metadata(meta);
                        attributes.set("data-meta", id);
                    }
                    attributes.remove("meta");
                }
                "mustcapture" => {
                    if attributes.get("mustcapture") == Some(&A::Flag(true)) {
                        attributes.set("data-mustcapture", "1");
                    } else {
                        attributes.remove("data-mustcapture");
                    }
                    attributes.remove("mustcapture");
                }
                _ => {}
            }
        }
    }
    for (key, on, off, hidden_when) in [
        ("aural", "aural-only ", "visual-only ", false),
        ("print", "print-only ", "screen-only ", true),
    ] {
        if let Some(A::Flag(flag)) = attributes.get(key).cloned() {
            let class = attributes.text("class").unwrap_or_default().to_owned();
            let prefix = if flag { on } else { off };
            attributes.set("class", format!("{prefix}{class}").trim_end().to_owned());
            if flag == hidden_when {
                attributes.set("aria-hidden", "true");
            }
            attributes.remove(key);
        }
    }
    let content = content(resources);
    phutil_tag(tag, &attributes, content.as_deref())
}

/// What `AphrontTagView` adds to the attributes of its tag.
#[derive(Debug, Clone, Default)]
pub(crate) struct TagView {
    pub(crate) id: Option<String>,
    pub(crate) classes: Vec<String>,
    pub(crate) style: Option<String>,
    pub(crate) metadata: Option<Value>,
    pub(crate) sigils: Vec<String>,
    pub(crate) workflow: bool,
}

impl TagView {
    /// `AphrontTagView::render()`: `attributes` are the view's own
    /// (`getTagAttributes()`), with lists of classes and sigils joined.
    pub(crate) fn render(
        &self,
        resources: &mut Resources,
        tag: &str,
        attributes: Attrs,
        content: Option<&str>,
    ) -> String {
        self.render_lazy(resources, tag, attributes, |_| content.map(str::to_owned))
    }

    /// [`TagView::render()`] whose content renders after the tag's
    /// metadata (views `getTagContent()` returns unrendered).
    pub(crate) fn render_lazy(
        &self,
        resources: &mut Resources,
        tag: &str,
        mut attributes: Attrs,
        content: impl FnOnce(&mut Resources) -> Option<String>,
    ) -> String {
        let mut sigils = self.sigils.clone();
        if self.workflow {
            sigils.push("workflow".to_owned());
        }
        let own: [(&'static str, A); 5] = [
            ("id", self.id.clone().into()),
            ("class", A::Text(self.classes.join(" "))),
            ("style", self.style.clone().into()),
            ("meta", self.metadata.clone().map_or(A::Null, A::Meta)),
            (
                "sigil",
                if sigils.is_empty() {
                    A::Null
                } else {
                    A::Text(sigils.join(" "))
                },
            ),
        ];
        for (key, value) in own {
            if value == A::Null {
                continue;
            }
            if !attributes.isset(key) {
                attributes.set(key, value);
                continue;
            }
            match (key, attributes.text(key), &value) {
                ("class" | "sigil", Some(old), A::Text(new)) => {
                    let joined = format!("{old} {new}");
                    attributes.set(key, joined);
                }
                _ => attributes.set(key, value),
            }
        }
        javelin_tag_lazy(resources, tag, attributes, content)
    }
}
