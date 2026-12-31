//! The `PHUI*` views the pages of the Phabricator style use, rendered as
//! PHP renders them (`src/view/phui/`, `src/view/layout/`).

use serde_json::{Value, json};

use super::{A, Attrs, Resources, TagView, div, javelin_tag, javelin_tag_lazy, phutil_tag};

/// `PHUIIconView`.
#[derive(Debug, Clone, Default)]
pub(crate) struct Icon {
    /// The Font Awesome icon, with its color classes (`fa-code grey`).
    pub(crate) name: String,
    /// An image instead of a font icon, and its size class.
    pub(crate) image: Option<(String, Option<&'static str>)>,
    pub(crate) tooltip: Option<String>,
    /// `setHref()`: the icon is a link.
    pub(crate) href: Option<String>,
    /// `setText()`: text after the icon, inside it.
    pub(crate) text: Option<String>,
    pub(crate) view: TagView,
}

impl Icon {
    pub(crate) fn new(name: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            ..Self::default()
        }
    }

    /// `setImage()` with `setHeadSize()`.
    pub(crate) fn image(uri: impl Into<String>, head_size: Option<&'static str>) -> Self {
        Self {
            image: Some((uri.into(), head_size)),
            ..Self::default()
        }
    }

    pub(crate) fn class(mut self, class: &str) -> Self {
        self.view.classes.push(class.to_owned());
        self
    }

    pub(crate) fn sigil(mut self, sigil: &str) -> Self {
        self.view.sigils.push(sigil.to_owned());
        self
    }

    pub(crate) fn metadata(mut self, metadata: Value) -> Self {
        self.view.metadata = Some(metadata);
        self
    }

    pub(crate) fn render(&self, resources: &mut Resources) -> String {
        resources.require("phui-icon-view-css");
        let mut classes = vec!["phui-icon-view".to_owned()];
        let mut style = None;
        match &self.image {
            None => {
                resources.require("phui-font-icon-base-css");
                resources.require("font-fontawesome");
                classes.push("phui-font-fa".to_owned());
                classes.push(self.name.clone());
            }
            Some((uri, head_size)) => {
                if let Some(size) = head_size {
                    classes.push((*size).to_owned());
                }
                style = Some(format!("background-image: url({uri});"));
            }
        }
        let text = self.text.as_deref().filter(|text| !text.is_empty());
        if text.is_some() {
            classes.push("phui-icon-has-text".to_owned());
        }
        let (sigil, meta) = match &self.tooltip {
            Some(tip) => {
                resources.init_behavior("phabricator-tooltips");
                resources.require("aphront-tooltip-css");
                (Some("has-tooltip"), json!({ "tip": tip }))
            }
            None => (None, json!([])),
        };
        let attributes = Attrs::new()
            .with("href", self.href.clone())
            .with("style", style)
            .with("aural", false)
            .with("class", classes.join(" "))
            .with("sigil", sigil)
            .with("meta", meta);
        let tag = if self.href.is_some() { "a" } else { "span" };
        let content = text.map(escape).unwrap_or_default();
        self.view
            .render(resources, tag, attributes, Some(content.as_str()))
    }
}

/// `PHUITagView`: a name, with an icon and a color, of the shade type
/// unless `kind` says otherwise.
#[derive(Debug, Clone, Default)]
pub(crate) struct Tag {
    pub(crate) name: String,
    /// `setName()` with HTML instead of text.
    pub(crate) name_html: Option<String>,
    pub(crate) icon: Option<String>,
    pub(crate) color: Option<String>,
    /// `setType()` other than shade: `outline`.
    pub(crate) kind: Option<&'static str>,
    /// `setSlimShady()`.
    pub(crate) slim: bool,
    /// `setBorder()`: `border-none`.
    pub(crate) border: Option<&'static str>,
    /// `setHref()`: the tag is a link.
    pub(crate) href: Option<String>,
    pub(crate) view: TagView,
}

impl Tag {
    pub(crate) fn render(&self, resources: &mut Resources) -> String {
        resources.require("phui-tag-view-css");
        let kind = self.kind.unwrap_or("shade");
        let mut classes = vec!["phui-tag-view".to_owned(), format!("phui-tag-type-{kind}")];
        if let Some(color) = &self.color {
            classes.push(format!("phui-tag-{color}"));
        }
        if self.slim {
            classes.push("phui-tag-slim".to_owned());
        }
        if kind == "shade" {
            classes.push("phui-tag-shade".to_owned());
        }
        if self.icon.is_some() {
            classes.push("phui-tag-icon-view".to_owned());
        }
        if let Some(border) = self.border {
            classes.push(format!("phui-tag-{border}"));
        }
        // `getTagContent()` renders the icon before the tag's metadata.
        let icon = self
            .icon
            .as_ref()
            .map(|icon| Icon::new(icon.clone()).render(resources));
        let content = phutil_tag(
            "span",
            &Attrs::new().with("class", "phui-tag-core "),
            Some(&format!(
                "{}{}",
                icon.unwrap_or_default(),
                self.name_html.clone().unwrap_or_else(|| escape(&self.name))
            )),
        );
        self.view.render(
            resources,
            if self.href.is_some() { "a" } else { "span" },
            Attrs::new()
                .with("href", self.href.clone())
                .with("class", classes.join(" ")),
            Some(&content),
        )
    }
}

/// `PHUIButtonView`.
#[derive(Debug, Clone)]
pub(crate) struct Button {
    pub(crate) tag: &'static str,
    pub(crate) text: Option<String>,
    pub(crate) href: Option<String>,
    pub(crate) color: Option<&'static str>,
    /// `setSize()`: `small` or `big`.
    pub(crate) size: Option<&'static str>,
    pub(crate) icon: Option<Icon>,
    /// `setIcon($icon, false)`: the icon after the text.
    pub(crate) icon_last: bool,
    pub(crate) dropdown: bool,
    pub(crate) has_caret: bool,
    pub(crate) no_css: bool,
    pub(crate) aural_label: Option<String>,
    /// `setDisabled()`.
    pub(crate) disabled: bool,
    /// `setTabIndex()`.
    pub(crate) tab_index: Option<&'static str>,
    /// `setTooltip()`.
    pub(crate) tooltip: Option<String>,
    /// `setButtonType(BUTTONTYPE_SIMPLE)`.
    pub(crate) simple: bool,
    pub(crate) view: TagView,
}

impl Default for Button {
    fn default() -> Self {
        Self {
            tag: "button",
            text: None,
            href: None,
            color: None,
            size: None,
            icon: None,
            icon_last: false,
            dropdown: false,
            has_caret: false,
            no_css: false,
            aural_label: None,
            disabled: false,
            tab_index: None,
            tooltip: None,
            simple: false,
            view: TagView::default(),
        }
    }
}

impl Button {
    /// A link button (`setTag('a')`).
    pub(crate) fn link(href: impl Into<String>) -> Self {
        Self {
            tag: "a",
            href: Some(href.into()),
            ..Self::default()
        }
    }

    pub(crate) fn class(mut self, class: &str) -> Self {
        self.view.classes.push(class.to_owned());
        self
    }

    /// `setDropdownMenu()`: the menu renders now, into the metadata.
    pub(crate) fn dropdown_menu(mut self, resources: &mut Resources, actions: &[Action]) -> Self {
        resources.init_behavior("phui-dropdown-menu");
        self.view.sigils.push("phui-dropdown-menu".to_owned());
        self.dropdown = true;
        self.view.metadata = Some(dropdown_metadata(resources, actions));
        self
    }

    pub(crate) fn render(&self, resources: &mut Resources) -> String {
        resources.require("phui-button-css");
        resources.require("phui-button-simple-css");
        let mut classes = vec!["button".to_owned()];
        if let Some(color) = self.color {
            classes.push(format!("button-{color}"));
        }
        if let Some(size) = self.size {
            classes.push(size.to_owned());
        }
        if self.dropdown {
            classes.push("dropdown".to_owned());
        }
        if self.icon.is_some() {
            classes.push("has-icon".to_owned());
        }
        if self.text.is_some() {
            classes.push("has-text".to_owned());
        }
        if self.icon_last {
            classes.push("icon-last".to_owned());
        }
        if self.disabled {
            classes.push("disabled".to_owned());
        }
        classes.push(
            if self.simple {
                "phui-button-simple"
            } else {
                "phui-button-default"
            }
            .to_owned(),
        );
        let (sigil, meta) = match &self.tooltip {
            Some(tip) => {
                resources.init_behavior("phabricator-tooltips");
                resources.require("aphront-tooltip-css");
                (A::from("has-tooltip"), A::Meta(json!({ "tip": tip })))
            }
            None => (A::Null, A::Null),
        };
        if self.no_css {
            classes.clear();
        }
        let role = (self.tag != "button" && self.tag != "input").then_some("button");
        let attributes = Attrs::new()
            .with("class", classes.join(" "))
            .with("href", self.href.clone())
            .with("name", A::Null)
            .with("title", A::Null)
            .with("sigil", sigil)
            .with("meta", meta)
            .with("role", role)
            .with("tabindex", self.tab_index);
        self.view
            .render_lazy(resources, self.tag, attributes, |resources| {
                let aural = self.aural_label.as_ref().map(|label| {
                    phutil_tag(
                        "span",
                        &Attrs::new().with("class", "aural-only"),
                        Some(&escape(label)),
                    )
                });
                let icon = self.icon.as_ref().map(|icon| icon.render(resources));
                let text = self
                    .text
                    .as_ref()
                    .map(|text| div("phui-button-text", &escape(text)));
                let caret = (self.dropdown || self.has_caret)
                    .then(|| phutil_tag("span", &Attrs::new().with("class", "caret"), Some("")));
                let pieces = if self.icon_last {
                    [aural, text, icon, caret]
                } else {
                    [aural, icon, text, caret]
                };
                Some(pieces.into_iter().flatten().collect())
            })
    }
}

/// `PhabricatorActionView`.
#[derive(Debug, Clone, Default)]
pub(crate) struct Action {
    pub(crate) name: String,
    pub(crate) href: Option<String>,
    pub(crate) icon: Option<String>,
    pub(crate) workflow: bool,
    /// `setType()`: `type-link`, `type-label`, `type-divider`.
    pub(crate) kind: Option<&'static str>,
    pub(crate) sigils: Vec<&'static str>,
    pub(crate) open_in_new_window: bool,
    /// Children, rendered by the caller (views without metadata or IDs).
    pub(crate) children: Option<String>,
    pub(crate) disabled: bool,
    /// `setMetadata()`.
    pub(crate) metadata: Option<Value>,
    /// `setColor()`: a class (`red`).
    pub(crate) color: Option<&'static str>,
    /// `setSubmenu()`: actions shown under this one, hidden at first.
    pub(crate) submenu: Vec<Self>,
    /// `setRenderAsForm()`: a form posting to the link, with the page's
    /// CSRF token.
    pub(crate) form_csrf: Option<String>,
    /// `getID()` remembers the ID of the action's item: a menu rendered
    /// again keeps it ([`dropdown_metadata_keeping_ids()`]).
    pub(crate) id: Option<String>,
}

impl Action {
    pub(crate) fn link(name: impl Into<String>, href: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            href: Some(href.into()),
            ..Self::default()
        }
    }

    pub(crate) fn divider() -> Self {
        Self {
            kind: Some("type-divider"),
            ..Self::default()
        }
    }

    /// `getItems()` then `render()` of each: this action, then the actions
    /// of its submenu, hidden and indented.
    fn render_items(&self, resources: &mut Resources, depth: usize, id: Option<String>) -> String {
        self.render_items_with_id(resources, depth, id).0
    }

    /// [`Action::render_items()`], and the ID of this action's item.
    #[expect(
        clippy::too_many_lines,
        reason = "PHP renders an action in one method, whose order the metadata follows"
    )]
    fn render_items_with_id(
        &self,
        resources: &mut Resources,
        depth: usize,
        id: Option<String>,
    ) -> (String, String) {
        let caret_id = resources.unique_id();
        let mut sigils: Vec<&str> = Vec::new();
        if self.workflow {
            sigils.push("workflow");
        }
        if !self.submenu.is_empty() {
            sigils.push("keep-open");
        }
        sigils.extend(self.sigils.iter().copied());
        let sigils = (!sigils.is_empty()).then(|| sigils.join(" "));
        let icon = |resources: &mut Resources| {
            self.icon.as_ref().map(|icon| {
                let name = if self.disabled {
                    format!("{icon} grey")
                } else {
                    icon.clone()
                };
                Icon::new(name)
                    .class("phabricator-action-view-icon")
                    .render(resources)
            })
        };
        let name = escape(&self.name);
        let meta = self.metadata.clone().map_or(A::Null, A::Meta);
        let item = if let Some(href) = &self.href {
            if let Some(csrf) = &self.form_csrf {
                let content = format!("{}{name}", icon(resources).unwrap_or_default());
                let button = javelin_tag(
                    resources,
                    "button",
                    Attrs::new().with("class", "phabricator-action-view-item"),
                    Some(&content),
                );
                super::page::form(
                    resources,
                    csrf,
                    Attrs::new()
                        .with("action", href)
                        .with("method", "POST")
                        .with("sigil", sigils)
                        .with("meta", meta),
                    &button,
                )
            } else {
                let (target, rel) = if self.open_in_new_window {
                    (Some("_blank"), Some("noreferrer"))
                } else {
                    (None, None)
                };
                let attributes = Attrs::new()
                    .with("href", href)
                    .with("class", "phabricator-action-view-item")
                    .with("target", target)
                    .with("rel", rel)
                    .with("sigil", sigils)
                    .with("meta", meta);
                javelin_tag_lazy(resources, "a", attributes, |resources| {
                    let caret = (!self.submenu.is_empty()).then(|| {
                        phutil_tag(
                            "span",
                            &Attrs::new()
                                .with("class", "caret-right")
                                .with("id", &caret_id),
                            Some(""),
                        )
                    });
                    Some(format!(
                        "{}{name}{}",
                        icon(resources).unwrap_or_default(),
                        caret.unwrap_or_default()
                    ))
                })
            }
        } else {
            let attributes = Attrs::new()
                .with("class", "phabricator-action-view-item")
                .with("sigil", sigils);
            javelin_tag_lazy(resources, "span", attributes, |resources| {
                Some(format!(
                    "{}{name}{}",
                    icon(resources).unwrap_or_default(),
                    self.children.clone().unwrap_or_default()
                ))
            })
        };
        let mut classes = vec!["phabricator-action-view".to_owned()];
        if self.disabled {
            classes.push("phabricator-action-view-disabled".to_owned());
        }
        if !self.submenu.is_empty() {
            classes.push("phabricator-action-view-submenu".to_owned());
        }
        if self.href.is_some() {
            classes.push("phabricator-action-view-href".to_owned());
        }
        if self.icon.is_some() {
            classes.push("action-has-icon".to_owned());
        }
        if let Some(color) = self.color {
            classes.push(color.to_owned());
        }
        if let Some(kind) = self.kind {
            classes.push(format!("phabricator-action-view-{kind}"));
        }
        let mut style = Vec::new();
        if depth > 0 {
            style.push("display: none;".to_owned());
            style.push(format!("margin-left: {}px;", depth * 16));
        }
        let mut child_ids = Vec::new();
        let (sigil, meta) = if self.submenu.is_empty() {
            (A::Null, A::Null)
        } else {
            resources.init_behavior("phui-submenu");
            child_ids = self.submenu.iter().map(|_| resources.unique_id()).collect();
            (
                A::from("phui-submenu"),
                A::Meta(json!({ "itemIDs": child_ids, "caretID": caret_id })),
            )
        };
        let id = id
            .or_else(|| self.id.clone())
            .unwrap_or_else(|| resources.unique_id());
        let attributes = Attrs::new()
            .with("id", id.clone())
            .with("class", classes.join(" "))
            .with("style", style.join(" "))
            .with("sigil", sigil)
            .with("meta", meta);
        let mut html = javelin_tag(resources, "li", attributes, Some(&item));
        for (child, id) in self.submenu.iter().zip(child_ids) {
            html.push_str(&child.render_items(resources, depth + 1, Some(id)));
        }
        (html, id)
    }
}

/// `PhabricatorActionListView`, or nothing without actions.
pub(crate) fn action_list(resources: &mut Resources, actions: &[Action]) -> String {
    action_list_with_id(resources, actions, None)
}

/// `PhabricatorActionListView` with an ID (`setID()`).
pub(crate) fn action_list_with_id(
    resources: &mut Resources,
    actions: &[Action],
    id: Option<&str>,
) -> String {
    if actions.is_empty() {
        return String::new();
    }
    resources.require("phabricator-action-list-view-css");
    let items: String = actions
        .iter()
        .map(|action| action.render_items(resources, 0, None))
        .collect();
    TagView {
        id: id.map(str::to_owned),
        ..TagView::default()
    }
    .render(
        resources,
        "ul",
        Attrs::new().with("class", "phabricator-action-list-view"),
        Some(&items),
    )
}

/// `getDropdownMenuMetadata()`: the list, rendered now.
pub(crate) fn dropdown_metadata(resources: &mut Resources, actions: &[Action]) -> Value {
    json!({ "items": action_list(resources, actions) })
}

/// [`dropdown_metadata()`] of actions which keep the IDs of their items
/// (`getID()`), for a list PHP renders again.
pub(crate) fn dropdown_metadata_keeping_ids(
    resources: &mut Resources,
    actions: &mut [Action],
) -> Value {
    if actions.is_empty() {
        return json!({ "items": "" });
    }
    resources.require("phabricator-action-list-view-css");
    let mut items = String::new();
    for action in actions.iter_mut() {
        let (html, id) = action.render_items_with_id(resources, 0, None);
        action.id = Some(id);
        items.push_str(&html);
    }
    let list = TagView::default().render(
        resources,
        "ul",
        Attrs::new().with("class", "phabricator-action-list-view"),
        Some(&items),
    );
    json!({ "items": list })
}

/// `PHUIListItemView`.
#[derive(Debug, Clone, Default)]
pub(crate) struct ListItem {
    /// `type-link`, `type-label`, ...
    pub(crate) kind: &'static str,
    pub(crate) name: Option<String>,
    pub(crate) href: Option<String>,
    pub(crate) icon: Option<String>,
    pub(crate) selected: bool,
    pub(crate) disabled: bool,
    /// `setRenderNameAsTooltip()`.
    pub(crate) name_as_tooltip: bool,
    /// `setTooltip()`.
    pub(crate) tooltip: Option<String>,
    /// `setRel()`.
    pub(crate) rel: Option<&'static str>,
    /// Children, rendered by the caller when PHP renders the item.
    pub(crate) children: String,
    /// `setKeyCommand()`: the key shown after the name.
    pub(crate) key_command: Option<&'static str>,
    /// `setActionIcon()`: the icon and the link after the item's.
    pub(crate) action_icon: Option<(&'static str, String)>,
    /// `setDropdownMenu()`: the menu of the action icon, or of the item
    /// with a caret. Without an action icon, `setDropdownMenu()` renders
    /// it at once into the view's metadata too: the caller does that.
    pub(crate) dropdown: Option<Vec<Action>>,
    /// `setStatusColor()`: its class (`phui-list-item-fail`...).
    pub(crate) status_color: Option<&'static str>,
    /// `setIndented()`: a class of the link.
    pub(crate) indented: bool,
    pub(crate) view: TagView,
}

impl ListItem {
    pub(crate) fn label(name: impl Into<String>) -> Self {
        Self {
            kind: "type-label",
            name: Some(name.into()),
            ..Self::default()
        }
    }

    pub(crate) fn link(name: impl Into<String>, href: impl Into<String>) -> Self {
        Self {
            kind: "type-link",
            name: Some(name.into()),
            href: Some(href.into()),
            ..Self::default()
        }
    }

    #[expect(
        clippy::too_many_lines,
        reason = "PHP renders the item in one method, whose order the metadata follows"
    )]
    pub(crate) fn render(&self, resources: &mut Resources) -> String {
        let mut classes = vec![
            "phui-list-item-view".to_owned(),
            format!("phui-list-item-{}", self.kind),
        ];
        if self.icon.is_some() {
            classes.push("phui-list-item-has-icon".to_owned());
        }
        if self.selected {
            classes.push("phui-list-item-selected".to_owned());
        }
        if self.disabled {
            classes.push("phui-list-item-disabled".to_owned());
        }
        if let Some(color) = self.status_color {
            classes.push(color.to_owned());
        }
        if self.action_icon.is_some() {
            classes.push("phui-list-item-has-action-icon".to_owned());
        }
        let (mut sigil, mut metadata) = (A::Null, A::Null);
        if let Some(actions) = &self.dropdown {
            classes.push("dropdown".to_owned());
            if self.action_icon.is_none() {
                classes.push("dropdown-with-caret".to_owned());
                resources.init_behavior("phui-dropdown-menu");
                sigil = A::from("phui-dropdown-menu");
                metadata = A::Meta(dropdown_metadata(resources, actions));
            }
        }
        let attributes = Attrs::new()
            .with("class", classes.join(" "))
            .with("sigil", sigil)
            .with("meta", metadata);
        let (meta, sigil, name) = match &self.name {
            Some(name) if self.name_as_tooltip => {
                resources.init_behavior("phabricator-tooltips");
                (
                    A::Meta(json!({ "tip": name, "align": "E" })),
                    "has-tooltip",
                    None,
                )
            }
            Some(name) => {
                let (meta, sigil) = match &self.tooltip {
                    Some(tooltip) => {
                        resources.init_behavior("phabricator-tooltips");
                        (
                            A::Meta(json!({ "tip": tooltip, "align": "E", "size": 300 })),
                            "has-tooltip",
                        )
                    }
                    None => (A::Null, ""),
                };
                (
                    meta,
                    sigil,
                    Some(phutil_tag(
                        "span",
                        &Attrs::new().with("class", "phui-list-item-name"),
                        Some(&escape(name)),
                    )),
                )
            }
            None => (A::Null, "", None),
        };
        let (meta, sigil) = match self.key_command {
            Some(key) => {
                let mut meta = match meta {
                    A::Meta(Value::Object(map)) => map,
                    _ => serde_json::Map::new(),
                };
                meta.insert("keyCommand".to_owned(), Value::from(key));
                let sigil = if sigil.is_empty() {
                    "has-key-command".to_owned()
                } else {
                    format!("{sigil} has-key-command")
                };
                (A::Meta(Value::Object(meta)), sigil)
            }
            None => (meta, sigil.to_owned()),
        };
        let key_command = self.key_command.map(|key| {
            phutil_tag(
                "span",
                &Attrs::new().with("class", "keyboard-shortcut-key"),
                Some(&escape(key)),
            )
        });
        // `newActionIconView()`, which renders before the item's tag: the
        // menu, the link, then its icon.
        let action = self.action_icon.as_ref().map(|(icon, href)| {
            let (sigil, meta) = match &self.dropdown {
                Some(actions) => {
                    resources.init_behavior("phui-dropdown-menu");
                    (
                        A::from("phui-dropdown-menu"),
                        A::Meta(dropdown_metadata(resources, actions)),
                    )
                }
                None => (A::Null, A::Null),
            };
            javelin_tag_lazy(
                resources,
                "a",
                Attrs::new()
                    .with("href", href.clone())
                    .with("class", "phui-list-item-action-href")
                    .with("sigil", sigil)
                    .with("meta", meta),
                |resources| {
                    Some(
                        Icon::new(*icon)
                            .class("phui-list-item-action-icon")
                            .render(resources),
                    )
                },
            )
        });
        let caret = self.action_icon.is_none() && self.dropdown.is_some();
        let item_attributes = Attrs::new()
            .with("href", self.href.clone())
            .with(
                "class",
                match (self.href.is_some(), self.indented) {
                    (true, true) => "phui-list-item-href phui-list-item-indented",
                    (true, false) => "phui-list-item-href",
                    (false, true) => "phui-list-item-indented",
                    (false, false) => "",
                },
            )
            .with("meta", meta)
            .with("sigil", sigil)
            .with("target", A::Null)
            .with("rel", self.rel);
        let item = javelin_tag_lazy(
            resources,
            if self.href.is_some() { "a" } else { "div" },
            item_attributes,
            |resources| {
                let icon = self.icon.as_ref().map(|icon| {
                    let name = if self.disabled {
                        format!("{icon} grey")
                    } else {
                        icon.clone()
                    };
                    Icon::new(name)
                        .class("phui-list-item-icon")
                        .render(resources)
                });
                let caret = caret.then(|| Icon::new("fa-caret-down").render(resources));
                Some(format!(
                    "{}{}{}{}{}",
                    icon.unwrap_or_default(),
                    self.children,
                    name.unwrap_or_default(),
                    key_command.unwrap_or_default(),
                    caret.unwrap_or_default()
                ))
            },
        );
        let item = format!("{item}{}", action.unwrap_or_default());
        self.view.render(resources, "li", attributes, Some(&item))
    }
}

/// `PHUIListView`.
pub(crate) fn list_view(
    resources: &mut Resources,
    items: &[ListItem],
    view: &TagView,
    kind: Option<&str>,
) -> String {
    resources.require("phui-list-view-css");
    let mut classes = vec!["phui-list-view"];
    if let Some(kind) = kind {
        classes.push(kind);
    }
    let content: String = items.iter().map(|item| item.render(resources)).collect();
    view.render(
        resources,
        "ul",
        Attrs::new().with("class", classes.join(" ")),
        Some(&content),
    )
}

/// `PHUICrumbView`.
#[derive(Debug, Clone)]
pub(crate) struct Crumb {
    pub(crate) name: String,
    pub(crate) href: Option<String>,
    pub(crate) icon: Option<String>,
}

/// An action of `PHUICrumbsView`, from a `PHUIListItemView`.
#[derive(Debug, Clone)]
pub(crate) struct CrumbAction {
    pub(crate) name: String,
    pub(crate) href: String,
    pub(crate) icon: Option<String>,
    pub(crate) workflow: bool,
    /// `setDisabled()`: greyed out.
    pub(crate) disabled: bool,
}

/// `PHUICrumbsView`.
pub(crate) fn crumbs(
    resources: &mut Resources,
    actions: &[CrumbAction],
    crumbs: &[Crumb],
    border: bool,
) -> String {
    resources.require("phui-crumbs-view-css");
    let mut action_view = String::new();
    if !actions.is_empty() {
        let mut rendered = String::new();
        for action in actions {
            let icon = action.icon.as_ref().map(|icon| {
                let icon = if action.disabled {
                    format!("{icon} lightgreytext")
                } else {
                    icon.clone()
                };
                Icon::new(icon).render(resources)
            });
            let name = phutil_tag(
                "span",
                &Attrs::new().with("class", "phui-crumbs-action-name"),
                Some(&escape(&action.name)),
            );
            let attributes = Attrs::new()
                .with("href", &action.href)
                .with(
                    "class",
                    if action.disabled {
                        "phui-crumbs-action phui-crumbs-action-disabled"
                    } else {
                        "phui-crumbs-action"
                    },
                )
                .with("sigil", if action.workflow { "workflow" } else { "" })
                .with("style", A::Null)
                .with("meta", A::Null);
            rendered.push_str(&javelin_tag(
                resources,
                "a",
                attributes,
                Some(&format!("{}{name}", icon.unwrap_or_default())),
            ));
        }
        action_view = div("phui-crumbs-actions", &rendered);
    }
    let mut rendered = String::new();
    for (index, crumb) in crumbs.iter().enumerate() {
        let last = index + 1 == crumbs.len();
        let mut classes = vec!["phui-crumb-view"];
        let icon = crumb.icon.as_ref().map(|icon| {
            classes.push("phui-crumb-has-icon");
            Icon::new(icon.clone()).render(resources)
        });
        let name = format!(
            "{} ",
            phutil_tag(
                "span",
                &Attrs::new().with("class", "phui-crumb-name"),
                Some(&format!(" {}", escape(&crumb.name))),
            )
        );
        if last {
            classes.push("phabricator-last-crumb");
        }
        let attributes = Attrs::new()
            .with("sigil", A::Null)
            .with("href", crumb.href.clone())
            .with("class", classes.join(" "));
        // An empty URI (an application without one) is a `span` too.
        rendered.push_str(&javelin_tag(
            resources,
            if crumb.href.as_deref().is_some_and(|href| !href.is_empty()) {
                "a"
            } else {
                "span"
            },
            attributes,
            Some(&format!("{}{name}", icon.unwrap_or_default())),
        ));
        if !last {
            rendered.push_str(
                &Icon::new("fa-angle-right")
                    .class("phui-crumb-divider")
                    .class("phui-crumb-view")
                    .render(resources),
            );
        }
    }
    let class = if border {
        "phui-crumbs-view phui-crumbs-border"
    } else {
        "phui-crumbs-view"
    };
    div(class, &format!("{action_view}{rendered}"))
}

/// `AphrontDialogView` as a form, with paragraphs, a submit button and a
/// cancel button, shown as a page
/// (`PhabricatorController::willSendResponse()`).
#[derive(Debug, Clone, Default)]
pub(crate) struct Dialog {
    pub(crate) title: String,
    /// `setSubmitURI()`: the request's path, or none.
    pub(crate) submit_uri: Option<String>,
    /// `addHiddenInput()`: names and values (`null` renders no value).
    pub(crate) hidden: Vec<(String, Option<String>)>,
    /// `appendParagraph()`: HTML.
    pub(crate) paragraphs: Vec<String>,
    /// `appendChild()` after the paragraphs, rendered with the dialog.
    pub(crate) children: Option<LazyHtml>,
    /// `addSubmitButton()`: its text.
    pub(crate) submit: Option<String>,
    /// `setWidth(WIDTH_FORM)`.
    pub(crate) width_form: bool,
    /// `setWidth(WIDTH_FULL)`.
    pub(crate) width_full: bool,
    /// `setFlush(true)`.
    pub(crate) flush: bool,
    /// `setObjectList()`: the children hold an object list.
    pub(crate) object_list: bool,
    /// `setIsStandalone()`, which `willSendResponse()` calls on the
    /// dialogs it answers to workflow requests.
    pub(crate) standalone: bool,
    /// `setClass()`.
    pub(crate) class: Option<&'static str>,
    /// `addCancelButton()`: no cancel button when it is empty.
    pub(crate) cancel_uri: String,
    pub(crate) cancel_text: String,
    /// `addFooter()`: HTML, in the tail after the buttons.
    pub(crate) footers: Vec<String>,
    /// `setErrors()` and the messages of `setValidationException()`:
    /// text, in a `PHUIInfoView` before the children.
    pub(crate) errors: Vec<String>,
    /// `setShortTitle()`: the crumb of the dialog's page, instead of the
    /// title.
    pub(crate) short_title: Option<String>,
}

impl Dialog {
    /// The form's classes; the view's own class comes second.
    fn classes(&self) -> String {
        let mut classes = vec!["aphront-dialog-view", self.class.unwrap_or("")];
        if self.flush {
            classes.push("aphront-dialog-flush");
        }
        if self.width_form {
            classes.push("aphront-dialog-view-width-form");
        } else if self.width_full {
            classes.push("aphront-dialog-view-width-full");
        }
        if self.standalone {
            classes.push("aphront-dialog-view-standalone");
        }
        if self.object_list {
            classes.push("aphront-dialog-object-list");
        }
        classes.join(" ")
    }

    /// `render()`: the buttons, then the header and the body, in the
    /// form.
    #[expect(
        clippy::too_many_lines,
        reason = "PHP renders it in one method: the buttons, the inputs, then the body"
    )]
    pub(crate) fn render(&self, resources: &mut Resources, csrf_token: &str) -> String {
        resources.require("aphront-dialog-view-css");
        let submit = self.submit.as_ref().map(|text| {
            javelin_tag(
                resources,
                "button",
                Attrs::new()
                    .with("name", "__submit__")
                    .with("sigil", "__default__")
                    .with("type", "submit")
                    .with("meta", A::Meta(json!([]))),
                Some(&escape(text)),
            )
        });
        let cancel = if self.cancel_uri.is_empty() {
            String::new()
        } else {
            javelin_tag(
                resources,
                "a",
                Attrs::new()
                    .with("href", &self.cancel_uri)
                    .with("class", "button button-grey")
                    .with("name", "__cancel__")
                    .with("sigil", "jx-workflow-button")
                    .with("meta", A::Meta(json!([]))),
                Some(&escape(&self.cancel_text)),
            )
        };
        let mut hidden = phutil_tag(
            "input",
            &Attrs::new()
                .with("type", "hidden")
                .with("name", "__dialog__")
                .with("value", "1"),
            None,
        );
        for (name, value) in &self.hidden {
            hidden.push_str(&javelin_tag(
                resources,
                "input",
                Attrs::new()
                    .with("type", "hidden")
                    .with("name", name)
                    .with("value", value.clone())
                    .with("sigil", "aphront-dialog-application-input"),
                None,
            ));
        }
        let paragraphs: String = self
            .paragraphs
            .iter()
            .map(|paragraph| {
                phutil_tag(
                    "p",
                    &Attrs::new().with("class", "aphront-dialog-view-paragraph"),
                    Some(paragraph),
                )
            })
            .collect();
        let header = Header::new(self.title.clone()).render(resources);
        let errors = if self.errors.is_empty() {
            String::new()
        } else {
            super::layout::info_errors(resources, &self.errors)
        };
        let children = self
            .children
            .as_ref()
            .map(|children| (children.0)(resources))
            .unwrap_or_default();
        let content = format!(
            "{hidden}{}{}{}",
            div("aphront-dialog-head", &header),
            div(
                "aphront-dialog-body grouped",
                &format!("{errors}{paragraphs}{children}")
            ),
            {
                let footer = if self.footers.is_empty() {
                    String::new()
                } else {
                    div("aphront-dialog-foot", &self.footers.concat())
                };
                let buttons = format!("{}{cancel}", submit.unwrap_or_default());
                if buttons.is_empty() && footer.is_empty() {
                    String::new()
                } else {
                    div("aphront-dialog-tail grouped", &format!("{buttons}{footer}"))
                }
            }
        );
        super::page::form(
            resources,
            csrf_token,
            Attrs::new()
                .with("action", self.submit_uri.clone())
                .with("method", "POST")
                .with("id", A::Null)
                .with("class", self.classes())
                .with("sigil", "jx-dialog")
                .with("role", "dialog"),
            &content,
        )
    }
}

/// `PHUIHeaderView`.
#[derive(Debug, Clone, Default)]
pub(crate) struct Header {
    pub(crate) text: String,
    /// `setHeader()` with HTML instead of text.
    pub(crate) text_html: Option<String>,
    /// `setProfileHeader()`.
    pub(crate) profile: bool,
    pub(crate) action_links: Vec<Button>,
    /// `addActionItem()`: rendered HTML, listed after the action links.
    pub(crate) action_items: Vec<String>,
    /// `setHeaderIcon()`.
    pub(crate) icon: Option<String>,
    /// `setActionListID()`: the curtain's actions, which the "Actions"
    /// button shows on small screens.
    pub(crate) action_list_id: Option<String>,
    /// A tag after the text (`setHeader(array($text, $tag))`).
    pub(crate) text_tag: Option<Tag>,
    /// `setStatus()`.
    pub(crate) status: Option<Tag>,
    /// `addTag()`: tags after the status and the policy.
    pub(crate) tags: Vec<Tag>,
    /// `setPolicyObject()`: the object's PHID, and the icon and short name
    /// of its view policy.
    pub(crate) policy: Option<(String, String, String)>,
    /// `setImage()`, and `setImageEditURL()`.
    pub(crate) image: Option<(String, Option<String>)>,
    /// `setHref()`: the header's text links there.
    pub(crate) href: Option<String>,
    /// `addClass()`.
    pub(crate) classes: Vec<String>,
    /// `setSubheader()`, as HTML.
    pub(crate) subheader: Option<String>,
    /// `setTall()`, which `PHUIDocumentView::setHeader()` calls.
    pub(crate) tall: bool,
}

impl Header {
    pub(crate) fn new(text: impl Into<String>) -> Self {
        Self {
            text: text.into(),
            ..Self::default()
        }
    }

    #[expect(
        clippy::too_many_lines,
        reason = "PHP renders the header in one method, whose order the metadata follows"
    )]
    pub(crate) fn render(&self, resources: &mut Resources) -> String {
        resources.require("phui-header-view-css");
        let mut classes = vec!["phui-header-shell"];
        if self.profile {
            classes.push("phui-profile-header");
        }
        if self.tall || self.status.is_some() || self.policy.is_some() || self.subheader.is_some() {
            classes.push("phui-header-tall");
        }
        let mut right = String::new();
        let mut action_links = self.action_links.clone();
        if let Some(id) = &self.action_list_id {
            // `setDropdownMenuID()`.
            resources.init_behavior("phui-dropdown-menu");
            let mut button = Button {
                text: Some("Actions".to_owned()),
                icon: Some(Icon::new("fa-bars")),
                ..Button::link("#")
            }
            .class("phui-mobile-menu");
            button.view.sigils.push("phui-dropdown-menu".to_owned());
            button.view.metadata = Some(json!({ "menuID": id }));
            action_links.push(button);
        }
        if !action_links.is_empty() {
            let mut actions = String::new();
            for button in &action_links {
                let mut button = button.clone();
                if button.color.is_none() {
                    button.color = Some("grey");
                }
                button = button.class("msl").class("phui-header-action-link");
                actions.push_str(&button.render(resources));
            }
            right = div("phui-header-action-links", &actions);
        }
        if !self.action_items.is_empty() {
            let items: String = self
                .action_items
                .iter()
                .map(|item| {
                    phutil_tag(
                        "li",
                        &Attrs::new().with("class", "phui-header-action-item"),
                        Some(item),
                    )
                })
                .collect();
            right.push_str(&phutil_tag(
                "ul",
                &Attrs::new().with("class", "phui-header-action-list"),
                Some(&items),
            ));
        }
        let icon = self.icon.as_ref().map(|icon| {
            Icon::new(icon.clone())
                .class("phui-header-icon")
                .render(resources)
        });
        let text_tag = self.text_tag.as_ref().map(|tag| tag.render(resources));
        let text = self.text_html.clone().unwrap_or_else(|| escape(&self.text));
        let mut text = format!("{text}{}", text_tag.unwrap_or_default());
        if let Some(href) = &self.href {
            text = phutil_tag("a", &Attrs::new().with("href", href), Some(&text));
        }
        let mut left = phutil_tag(
            "span",
            &Attrs::new().with("class", "phui-header-header"),
            Some(&format!("{}{text}", icon.unwrap_or_default())),
        );
        if let Some(subheader) = &self.subheader {
            left.push_str(&div("phui-header-subheader", subheader));
        }
        if self.status.is_some() || self.policy.is_some() || !self.tags.is_empty() {
            // `renderPolicyProperty()` renders now; the status renders with
            // the subheader.
            let policy = self.policy.as_ref().map(|(phid, icon, name)| {
                // The separator of the policy's tiers, which one tier
                // doesn't show.
                Icon::new("fa-angle-right")
                    .class("policy-tier-separator")
                    .render(resources);
                let icon = Icon::new(format!("{icon} bluegrey")).render(resources);
                let link = javelin_tag(
                    resources,
                    "a",
                    Attrs::new()
                        .with("class", "policy-link")
                        .with("href", format!("/policy/explain/{phid}/view/"))
                        .with("sigil", "workflow"),
                    Some(&escape(name)),
                );
                phutil_tag(
                    "span",
                    &Attrs::new().with("class", "policy-header-callout"),
                    Some(&format!("{icon}{link}")),
                )
            });
            let status = self.status.as_ref().map(|tag| tag.render(resources));
            let tags: String = self.tags.iter().map(|tag| tag.render(resources)).collect();
            left.push_str(&div(
                "phui-header-subheader",
                &format!(
                    "{}{}{tags}",
                    status.unwrap_or_default(),
                    policy.unwrap_or_default()
                ),
            ));
        }
        let image = self.image.as_ref().map(|(image, edit)| {
            let mut image = phutil_tag(
                "span",
                &Attrs::new()
                    .with("class", "phui-header-image")
                    .with("style", format!("background-image: url({image})")),
                Some(""),
            );
            if let Some(edit) = edit {
                image.push_str(&phutil_tag(
                    "span",
                    &Attrs::new().with("class", "phui-header-image-edit"),
                    Some("Edit"),
                ));
                image = phutil_tag(
                    "a",
                    &Attrs::new()
                        .with("href", edit)
                        .with("class", "phui-header-image-href"),
                    Some(&image),
                );
            }
            div("phui-header-col1", &image)
        });
        let row = div(
            "phui-header-row",
            &format!(
                "{}{}{}",
                image.unwrap_or_default(),
                div("phui-header-col2", &left),
                div("phui-header-col3", &right)
            ),
        );
        let content = phutil_tag(
            "h1",
            &Attrs::new().with("class", "phui-header-view"),
            Some(&row),
        );
        TagView {
            classes: self.classes.clone(),
            ..TagView::default()
        }
        .render(
            resources,
            "div",
            Attrs::new().with("class", classes.join(" ")),
            Some(&content),
        )
    }
}

/// `PHUIPropertyListView` of properties: labels and values, as HTML.
pub(crate) fn property_list(resources: &mut Resources, properties: &[(&str, String)]) -> String {
    property_list_view(resources, properties, false)
}

/// [`property_list()`], stacked (`setStacked()`) when `stacked`. The
/// list requires its CSS before its values render: callers rendering
/// views as values require it first.
pub(crate) fn property_list_view(
    resources: &mut Resources,
    properties: &[(&str, String)],
    stacked: bool,
) -> String {
    let properties: Vec<(String, String)> = properties
        .iter()
        .map(|(key, value)| (escape(key), value.clone()))
        .collect();
    property_list_view_html(resources, &properties, stacked)
}

/// [`property_list()`] followed by a text part (`addTextContent()`, the
/// blocks of custom fields), HTML rendered by `text` after the properties.
pub(crate) fn property_list_with_text(
    resources: &mut Resources,
    properties: &[(&str, String)],
    text: impl FnOnce(&mut Resources) -> String,
) -> String {
    let properties: Vec<(String, String)> = properties
        .iter()
        .map(|(key, value)| (escape(key), value.clone()))
        .collect();
    let container = property_container(resources, &properties, false);
    let text = div("phui-property-list-text-content", &text(resources));
    div("phui-property-list-section", &format!("{container}{text}"))
}

/// [`property_list()`] followed by raw content (`addRawContent()`, like
/// a table), HTML.
pub(crate) fn property_list_with_raw(
    resources: &mut Resources,
    properties: &[(&str, String)],
    raw: &str,
) -> String {
    let properties: Vec<(String, String)> = properties
        .iter()
        .map(|(key, value)| (escape(key), value.clone()))
        .collect();
    let container = property_container(resources, &properties, false);
    let raw = div("phui-property-list-raw-content", raw);
    div("phui-property-list-section", &format!("{container}{raw}"))
}

/// [`property_list()`] followed by sections (`addSectionHeader()`, then
/// `addTextContent()` of HTML), in one section of the list.
pub(crate) fn property_list_with_sections(
    resources: &mut Resources,
    properties: &[(&str, String)],
    sections: &[(&str, String)],
) -> String {
    let properties: Vec<(String, String)> = properties
        .iter()
        .map(|(key, value)| (escape(key), value.clone()))
        .collect();
    let mut parts = property_container(resources, &properties, false);
    for (header, text) in sections {
        parts.push_str(&div("phui-property-list-section-header", &escape(header)));
        parts.push_str(&div("phui-property-list-text-content", text));
    }
    div("phui-property-list-section", &parts)
}

/// [`property_list_view()`] whose labels are HTML too.
pub(crate) fn property_list_view_html(
    resources: &mut Resources,
    properties: &[(String, String)],
    stacked: bool,
) -> String {
    let container = property_container(resources, properties, stacked);
    div("phui-property-list-section", &container)
}

/// A property part of a `PHUIPropertyListView` alone
/// (`renderPropertyPart()`), for lists of several parts.
pub(crate) fn property_part(resources: &mut Resources, properties: &[(&str, String)]) -> String {
    let properties: Vec<(String, String)> = properties
        .iter()
        .map(|(key, value)| (escape(key), value.clone()))
        .collect();
    property_container(resources, &properties, false)
}

/// The property part of a `PHUIPropertyListView` (`renderPropertyPart()`).
fn property_container(
    resources: &mut Resources,
    properties: &[(String, String)],
    stacked: bool,
) -> String {
    resources.require("phui-property-list-view-css");
    let mut items = String::new();
    for (key, value) in properties {
        items.push_str(&phutil_tag(
            "dt",
            &Attrs::new().with("class", "phui-property-list-key"),
            Some(&format!("{key} ")),
        ));
        items.push_str(&phutil_tag(
            "dd",
            &Attrs::new().with("class", "phui-property-list-value"),
            Some(&format!("{value} ")),
        ));
    }
    let list = phutil_tag(
        "dl",
        &Attrs::new().with("class", "phui-property-list-properties"),
        Some(&items),
    );
    let wrap = div(
        if stacked {
            "phui-property-list-properties-wrap phui-property-list-stacked"
        } else {
            "phui-property-list-properties-wrap "
        },
        &list,
    );
    div("phui-property-list-container grouped", &wrap)
}

/// `PHUIInfoView` with one severity and children.
pub(crate) fn info_view(
    resources: &mut Resources,
    severity: &str,
    title: Option<&str>,
    body: &str,
) -> String {
    resources.require("phui-info-view-css");
    let title = title.map(|title| {
        phutil_tag(
            "h1",
            &Attrs::new().with("class", "phui-info-view-head"),
            Some(&escape(title)),
        )
    });
    let content = format!(
        "{}{}",
        title.unwrap_or_default(),
        div("phui-info-view-body", body)
    );
    TagView::default().render(
        resources,
        "div",
        Attrs::new()
            .with("id", A::Null)
            .with(
                "class",
                format!("phui-info-view phui-info-severity-{severity} grouped"),
            )
            .with("style", A::Null),
        Some(&content),
    )
}

/// `PHUIObjectItemView`, for lists of revisions.
#[derive(Debug, Clone, Default)]
pub(crate) struct ObjectItem {
    /// `PHUISpacesNamespaceContextView`: the object's space before its
    /// name, as HTML ([`crate::system::spaces::ViewerSpaces::context`]).
    pub(crate) space: Option<String>,
    pub(crate) object_name: Option<String>,
    pub(crate) header: String,
    /// `setHeader()` with HTML instead of text.
    pub(crate) header_html: Option<String>,
    /// Whether the link's title is `header_html` as it is, as PHP renders
    /// a header of `PhutilSafeHTML` in the attribute.
    pub(crate) title_html: bool,
    pub(crate) href: Option<String>,
    pub(crate) disabled: bool,
    /// Head icons, rendered by the caller.
    pub(crate) head_icons: String,
    /// The attributes, rendered by the caller at the time PHP renders
    /// them (see [`ObjectItem::render`]).
    pub(crate) attributes: Vec<Attribute>,
    /// Icons: the icon, and its label as HTML.
    pub(crate) icons: Vec<(String, String)>,
    /// Bylines, as HTML.
    pub(crate) bylines: Vec<String>,
    /// `setStatusIcon()`: icon and label.
    pub(crate) status_icon: Option<(String, String)>,
    pub(crate) image_uri: Option<String>,
    /// `setImageIcon()`, when there is no image.
    pub(crate) image_icon: Option<Icon>,
    /// `setClickable()`: the whole item links.
    pub(crate) clickable: bool,
    pub(crate) subhead: Option<String>,
    /// `addAction()`: list items, shown as icons with their name as a
    /// tooltip.
    pub(crate) actions: Vec<ListItem>,
    /// `setSideColumn()` of a `PHUIButtonBarView`: its buttons.
    pub(crate) side_buttons: Vec<Button>,
    /// `setSideColumn()` of a single `PHUIButtonView`.
    pub(crate) side_button: Option<Button>,
    /// `newMapView()`: the property lists, in a grid after the
    /// attributes.
    pub(crate) map_views: Vec<Vec<super::fuel::MapItem>>,
    /// `newMenuItem()`: the menu, in a grid next to the item.
    pub(crate) menu: Vec<super::fuel::MenuItem>,
    /// `appendChild()`: views rendered in the content, after the map
    /// views.
    pub(crate) children: Vec<LazyHtml>,
    /// `setGrippable()`: whether the item can be dragged, when it is set.
    pub(crate) grippable: Option<bool>,
    /// `addSigil()`.
    pub(crate) sigils: Vec<String>,
    /// `setMetadata()`.
    pub(crate) metadata: Option<Value>,
}

/// A view appended to another, which renders when PHP renders it.
#[derive(Clone)]
pub(crate) struct LazyHtml(
    pub(crate) std::sync::Arc<dyn Fn(&mut Resources) -> String + Send + Sync>,
);

impl std::fmt::Debug for LazyHtml {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("LazyHtml")
    }
}

/// An attribute of an object item: HTML rendered before the item
/// renders, or a function rendering it with the item.
#[derive(Debug, Clone)]
pub(crate) enum Attribute {
    Html(String),
    /// Handles of a list, rendered when the attribute is: the
    /// handles' links come from [`crate::hovercard::handle_link`].
    Deferred(Vec<DeferredPiece>),
}

/// A piece of a deferred attribute.
#[derive(Debug, Clone)]
pub(crate) enum DeferredPiece {
    Html(String),
    Icon(Box<Icon>),
    /// A hovercard link of a handle.
    Handle(crate::hovercard::Handle),
    /// The hovercard link of an object the viewer can't see, and its name
    /// ("Restricted Project").
    Restricted(phab_core::Phid, String),
    /// A tag.
    Tag(Box<Tag>),
    /// A behavior the attribute initializes as it renders
    /// (`Javelin::initBehavior()` in a view's `getTagContent()`).
    Behavior(&'static str),
}

impl ObjectItem {
    /// `render()` of the item, with the class its list adds.
    #[expect(
        clippy::too_many_lines,
        reason = "PHP renders it in one method, whose order the metadata follows"
    )]
    pub(crate) fn render(&self, resources: &mut Resources, item_class: &str) -> String {
        let mut classes = vec!["phui-oi"];
        if !self.icons.is_empty() {
            classes.push("phui-oi-with-icons");
        }
        if !self.attributes.is_empty() {
            classes.push("phui-oi-with-attrs");
        }
        classes.push("phui-oi-no-bar");
        let with_actions = format!("phui-oi-with-{}-actions", self.actions.len());
        if !self.actions.is_empty() {
            classes.push("phui-oi-with-actions");
            classes.push(&with_actions);
        }
        classes.push(if self.disabled {
            "phui-oi-disabled"
        } else {
            "phui-oi-enabled"
        });
        if let Some(grippable) = self.grippable {
            classes.push("phui-oi-has-grip");
            classes.push(if grippable {
                "phui-oi-grippable"
            } else {
                "phui-oi-ungrippable"
            });
        }
        if self.image_uri.is_some() {
            classes.push("phui-oi-with-image");
        }
        if self.image_icon.is_some() {
            classes.push("phui-oi-with-image-icon");
        }
        let mut sigil = "";
        if self.clickable {
            resources.init_behavior("linked-container");
            classes.push("phui-oi-linked-container");
            sigil = "linked-container";
        }
        let tag_attributes = Attrs::new()
            .with("class", classes.join(" "))
            .with("sigil", sigil);

        let mut header_name = self.space.clone().unwrap_or_default();
        if let Some(name) = &self.object_name {
            header_name.push_str(&javelin_tag(
                resources,
                "span",
                Attrs::new()
                    .with("class", "phui-oi-objname")
                    .with("sigil", "ungrabbable"),
                Some(&escape(name)),
            ));
            header_name.push(' ');
        }
        let header_link = phutil_tag(
            if self.href.is_some() { "a" } else { "div" },
            &Attrs::new()
                .with("href", self.href.clone())
                .with("class", "phui-oi-link")
                .with(
                    "title",
                    match (&self.href, &self.header_html) {
                        (None, _) => A::Null,
                        (Some(_), Some(html)) if self.title_html => A::Html(html.clone()),
                        (Some(_), _) => A::Text(self.header.clone()),
                    },
                ),
            Some(
                &self
                    .header_html
                    .clone()
                    .unwrap_or_else(|| escape(&self.header)),
            ),
        );
        let header = div(
            "phui-oi-name",
            &format!("{}{header_name}{header_link}", self.head_icons),
        );

        let mut icons = String::new();
        if !self.icons.is_empty() {
            let mut list = String::new();
            for (icon, label) in &self.icons {
                let icon = Icon::new(icon.clone())
                    .class("phui-oi-icon-image")
                    .render(resources);
                let label = phutil_tag(
                    "span",
                    &Attrs::new().with("class", "phui-oi-icon-label"),
                    Some(label),
                );
                list.push_str(&javelin_tag(
                    resources,
                    "li",
                    Attrs::new().with("class", "phui-oi-icon"),
                    Some(&format!("{icon}{label}")),
                ));
            }
            icons = phutil_tag(
                "ul",
                &Attrs::new().with("class", "phui-oi-icons"),
                Some(&list),
            );
        }
        let bylines = (!self.bylines.is_empty()).then(|| {
            let lines: String = self
                .bylines
                .iter()
                .map(|line| div("phui-oi-byline", line))
                .collect();
            div("phui-oi-bylines", &lines)
        });
        let subhead = self
            .subhead
            .as_ref()
            .map(|subhead| div("phui-oi-subhead", subhead));
        if !icons.is_empty() {
            icons = div("phui-object-icon-pane", &icons);
        }
        let mut attrs = String::new();
        if !self.attributes.is_empty() {
            let spacer = phutil_tag(
                "span",
                &Attrs::new().with("class", "phui-oi-attribute-spacer"),
                Some("\u{b7}"),
            );
            let mut list = String::new();
            for (index, attribute) in self.attributes.iter().enumerate() {
                let html = match attribute {
                    Attribute::Html(html) => html.clone(),
                    Attribute::Deferred(pieces) => pieces
                        .iter()
                        .map(|piece| match piece {
                            DeferredPiece::Html(html) => html.clone(),
                            DeferredPiece::Icon(icon) => icon.render(resources),
                            DeferredPiece::Handle(handle) => {
                                crate::hovercard::handle_link(resources, handle, true)
                            }
                            DeferredPiece::Restricted(phid, name) => {
                                crate::page_handles::restricted_link(resources, phid, name, true)
                            }
                            DeferredPiece::Tag(tag) => tag.render(resources),
                            DeferredPiece::Behavior(name) => {
                                resources.init_behavior(name);
                                String::new()
                            }
                        })
                        .collect(),
                };
                list.push_str(&phutil_tag(
                    "li",
                    &Attrs::new().with("class", "phui-oi-attribute"),
                    Some(&format!(
                        "{}{html}",
                        if index == 0 { "" } else { spacer.as_str() }
                    )),
                ));
            }
            attrs = phutil_tag(
                "ul",
                &Attrs::new().with("class", "phui-oi-attributes"),
                Some(&list),
            );
        }
        let status = self.status_icon.as_ref().map(|(icon, label)| {
            resources.init_behavior("phabricator-tooltips");
            let mut attributes = Attrs::new().with("class", "phui-oi-status-icon");
            if !label.is_empty() {
                attributes.set("sigil", "has-tooltip");
                attributes.set("meta", json!({ "tip": label, "size": 300 }));
            }
            javelin_tag_lazy(resources, "div", attributes, |resources| {
                Some(Icon::new(icon.clone()).render(resources))
            })
        });
        let map_views = (!self.map_views.is_empty()).then(|| {
            let cells = self
                .map_views
                .iter()
                .map(|items| {
                    super::fuel::GridCell::new(move |resources: &mut Resources| {
                        super::fuel::map(resources, &["fuel-map-property-list"], items)
                    })
                })
                .collect();
            super::fuel::grid(resources, &["fuel-grid-property-list"], vec![cells])
        });
        let children: String = self
            .children
            .iter()
            .map(|child| (child.0)(resources))
            .collect();
        let content = div(
            "phui-oi-content",
            &format!(
                "{}{attrs}{}{children}",
                subhead.unwrap_or_default(),
                map_views.unwrap_or_default()
            ),
        );
        let image = match (&self.image_uri, &self.image_icon) {
            (Some(uri), _) => Some(phutil_tag(
                "div",
                &Attrs::new()
                    .with("class", "phui-oi-image")
                    .with("style", format!("background-image: url({uri})")),
                Some(""),
            )),
            (None, Some(icon)) => Some(phutil_tag(
                "div",
                &Attrs::new().with("class", "phui-oi-image-icon"),
                Some(&icon.render(resources)),
            )),
            (None, None) => None,
        };
        let image = image.map(|image| match &self.href {
            Some(href) if !href.is_empty() => {
                phutil_tag("a", &Attrs::new().with("href", href), Some(&image))
            }
            _ => image,
        });
        let column0 = status.map(|status| div("phui-oi-col0", &status));
        let column1 = div("phui-oi-col1", &format!("{header}{content}"));
        let column2 = (!icons.is_empty() || bylines.is_some()).then(|| {
            div(
                "phui-oi-col2",
                &format!("{icons}{}", bylines.unwrap_or_default()),
            )
        });
        let column3 = if self.side_buttons.is_empty() {
            self.side_button.as_ref().map(|button| {
                div(
                    "phui-oi-col2 phui-oi-side-column",
                    &button.render(resources),
                )
            })
        } else {
            Some(div(
                "phui-oi-col2 phui-oi-side-column",
                &button_bar(resources, &self.side_buttons),
            ))
        };
        let table = div(
            "phui-oi-table",
            &div(
                "phui-oi-table-row",
                &format!(
                    "{}{column1}{}{}",
                    column0.unwrap_or_default(),
                    column2.unwrap_or_default(),
                    column3.unwrap_or_default()
                ),
            ),
        );
        let mut actions = String::new();
        if !self.actions.is_empty() {
            resources.init_behavior("phabricator-tooltips");
            let items: String = self
                .actions
                .iter()
                .rev()
                .map(|action| {
                    ListItem {
                        name_as_tooltip: true,
                        ..action.clone()
                    }
                    .render(resources)
                })
                .collect();
            actions = phutil_tag(
                "ul",
                &Attrs::new().with("class", "phui-oi-actions"),
                Some(&items),
            );
        }
        let frame_content = div(
            "phui-oi-frame-content",
            &format!(
                "{actions}{}{}",
                image.unwrap_or_default(),
                div(
                    "phui-oi-content-box",
                    &format!(
                        "{}{table}",
                        if self.grippable.is_some() {
                            div("phui-oi-grip", "")
                        } else {
                            String::new()
                        }
                    )
                )
            ),
        );
        let frame_content = if self.menu.is_empty() {
            frame_content
        } else {
            super::fuel::grid(
                resources,
                &["fuel-grid-tablet"],
                vec![vec![
                    super::fuel::GridCell::new(move |_: &mut Resources| frame_content),
                    super::fuel::GridCell {
                        classes: vec!["phui-oi-menu"],
                        content: Box::new(|resources: &mut Resources| {
                            super::fuel::menu(resources, &self.menu)
                        }),
                    },
                ]],
            )
        };
        let frame = div("phui-oi-frame", &frame_content);
        let view = TagView {
            classes: vec![item_class.to_owned()],
            sigils: self.sigils.clone(),
            metadata: self.metadata.clone(),
            ..TagView::default()
        };
        view.render(resources, "li", tag_attributes, Some(&frame))
    }
}

/// `PHUIButtonBarView`: the buttons, the first, middle and last ones
/// marked when there are several.
pub(crate) fn button_bar(resources: &mut Resources, buttons: &[Button]) -> String {
    resources.require("phui-button-bar-css");
    let count = buttons.len();
    let rendered: String = buttons
        .iter()
        .enumerate()
        .map(|(index, button)| {
            let mut button = button.clone();
            if count > 1 {
                button = button.class(if index == 0 {
                    "phui-button-bar-first"
                } else if index + 1 == count {
                    "phui-button-bar-last"
                } else {
                    "phui-button-bar-middle"
                });
            }
            button.render(resources)
        })
        .collect();
    TagView::default().render(
        resources,
        "span",
        Attrs::new().with("class", "phui-button-bar"),
        Some(&rendered),
    )
}

/// `PHUIObjectItemListView`.
#[derive(Debug, Clone, Default)]
pub(crate) struct ObjectList {
    pub(crate) items: Vec<ObjectItem>,
    pub(crate) flush: bool,
    pub(crate) simple: bool,
    /// `setBig()`.
    pub(crate) big: bool,
    pub(crate) no_data: Option<String>,
    /// `newTailButton()`s: text and URI.
    pub(crate) tail: Vec<(String, String)>,
    /// `setHeader()`.
    pub(crate) header: Option<String>,
    /// `setAllowEmptyList()`: no "No data." item.
    pub(crate) allow_empty: bool,
    /// `appendChild()`: HTML after the items and the tail.
    pub(crate) children: String,
    pub(crate) view: TagView,
}

impl ObjectList {
    pub(crate) fn render(&self, resources: &mut Resources) -> String {
        let mut classes = vec!["phui-oi-list-view"];
        if self.flush {
            classes.push("phui-oi-list-flush");
            resources.require("phui-oi-flush-ui-css");
        }
        if self.simple {
            classes.push("phui-oi-list-simple");
            resources.require("phui-oi-simple-ui-css");
        }
        if self.big {
            classes.push("phui-oi-list-big");
            resources.require("phui-oi-big-ui-css");
        }
        resources.require("phui-oi-list-view-css");
        resources.require("phui-oi-color-css");
        // `getTagContent()` renders the empty list and the tail buttons;
        // the items, views, render after it.
        let header = self.header.as_ref().map(|header| {
            phutil_tag(
                "h1",
                &Attrs::new().with("class", "phui-oi-list-header"),
                Some(&escape(header)),
            )
        });
        let empty = (self.items.is_empty() && !self.allow_empty).then(|| {
            let string = self.no_data.as_deref().unwrap_or("No data.");
            let info = info_view(resources, "nodata", None, &escape(string));
            phutil_tag(
                "li",
                &Attrs::new().with("class", "phui-oi-empty"),
                Some(&info),
            )
        });
        let mut tail = String::new();
        if !self.tail.is_empty() {
            let buttons: String = self
                .tail
                .iter()
                .map(|(text, href)| {
                    Button {
                        text: Some(text.clone()),
                        icon: Some(Icon::new("fa-chevron-down")),
                        color: Some("grey"),
                        ..Button::link(href.clone())
                    }
                    .render(resources)
                })
                .collect();
            tail = phutil_tag(
                "li",
                &Attrs::new().with("class", "phui-oi-tail"),
                Some(&buttons),
            );
        }
        let mut items = header.unwrap_or_default();
        items.push_str(&empty.unwrap_or_else(|| {
            self.items
                .iter()
                .map(|item| item.render(resources, "phui-oi-standard"))
                .collect()
        }));
        items.push_str(&tail);
        items.push_str(&self.children);
        self.view.render(
            resources,
            "ul",
            Attrs::new().with("class", classes.join(" ")),
            Some(&items),
        )
    }
}

/// `PHUIObjectBoxView`'s show/hide content: the buttons and the hidden
/// content.
#[derive(Debug, Clone)]
pub(crate) struct ShowHide {
    pub(crate) show: String,
    pub(crate) hide: String,
    /// The hidden content, rendered when the box renders it.
    pub(crate) href: String,
    pub(crate) open: bool,
}

/// Content which renders when PHP renders it.
pub(crate) type Render<'a> = Box<dyn FnOnce(&mut Resources) -> String + 'a>;

/// `PHUIObjectBoxView`. `content` renders the hidden content of
/// `show_hide` (when PHP renders it) and returns it; `children` render
/// after the header.
pub(crate) struct ObjectBox<'a> {
    pub(crate) header: Option<Header>,
    pub(crate) header_text: Option<String>,
    pub(crate) classes: Vec<String>,
    pub(crate) anchor: Option<String>,
    pub(crate) show_hide: Option<(ShowHide, Render<'a>)>,
    pub(crate) background: Option<String>,
    /// `setInfoView()`: a `PHUIInfoView` of a severity, with text.
    pub(crate) info: Option<(&'static str, String)>,
    /// `setValidationException()`: the messages of its errors, in a
    /// `PHUIInfoView` of errors after the info view.
    pub(crate) validation_errors: Vec<String>,
    /// `setFormErrors()`: errors under a title, in a `PHUIInfoView` after
    /// the info view (no title: `None`).
    pub(crate) form_errors: Option<(Option<String>, Vec<String>)>,
    pub(crate) children: Render<'a>,
    pub(crate) object_list: Option<ObjectList>,
    /// `newTailButton()`: grey buttons after the list.
    pub(crate) tail_buttons: Vec<Button>,
    /// `setFlush()`.
    pub(crate) flush: bool,
    /// `setCollapsed()`.
    pub(crate) collapsed: bool,
    /// `setID()`, `addSigil()` and `setMetadata()`.
    pub(crate) view: TagView,
}

impl ObjectBox<'_> {
    pub(crate) fn new() -> Self {
        Self {
            header: None,
            header_text: None,
            classes: Vec::new(),
            anchor: None,
            show_hide: None,
            background: None,
            info: None,
            validation_errors: Vec::new(),
            form_errors: None,
            children: Box::new(|_| String::new()),
            object_list: None,
            tail_buttons: Vec::new(),
            flush: false,
            collapsed: false,
            view: TagView::default(),
        }
    }

    #[expect(
        clippy::too_many_lines,
        reason = "PHP renders the box in one method, whose order the metadata follows"
    )]
    pub(crate) fn render(self, resources: &mut Resources) -> String {
        let mut classes = vec![
            "phui-box",
            "phui-box-border",
            "phui-object-box",
            "mlt mll mlr",
        ];
        if self.flush {
            classes.push("phui-object-box-flush");
        }
        if self.collapsed {
            classes.push("phui-object-box-collapsed");
        }
        if let Some(background) = &self.background {
            classes.push(background);
        }
        let attributes = Attrs::new().with("class", classes.join(" "));
        resources.require("phui-box-css");
        resources.require("phui-object-box-css");
        let view = TagView {
            classes: self.classes,
            ..self.view
        };
        let header = self.header;
        let header_text = self.header_text;
        let show_hide = self.show_hide;
        let anchor = self.anchor;
        let info = self.info;
        let validation_errors = self.validation_errors;
        let form_errors = self.form_errors;
        let children = self.children;
        let object_list = self.object_list;
        let tail_buttons = self.tail_buttons;
        // The content renders after the view's metadata.
        view.render_lazy(resources, "div", attributes, move |resources| {
            let mut header = header;
            if let Some(text) = &header_text {
                header = Some(Header::new(text.clone()));
            }
            let mut show_hide_html = String::new();
            let mut open = false;
            if let Some((show_hide, content)) = show_hide {
                let header = header.get_or_insert_with(Header::default);
                resources.init_behavior("phabricator-reveal-content");
                let hide_action_id = resources.unique_id();
                let show_action_id = resources.unique_id();
                let content_id = resources.unique_id();
                open = show_hide.open;
                let hide_style = show_hide.open.then(|| "display: none;".to_owned());
                let show_style = (!show_hide.open).then(|| "display: none;".to_owned());
                let mut hide_action = Button::link(show_hide.href.clone());
                hide_action.view.sigils.push("reveal-content".to_owned());
                hide_action.view.id = Some(hide_action_id.clone());
                hide_action.view.style = hide_style;
                hide_action.icon = Some(Icon::new("fa-search"));
                hide_action.view.metadata = Some(json!({
                    "hideIDs": [hide_action_id],
                    "showIDs": [content_id, show_action_id],
                }));
                hide_action.text = Some(show_hide.show.clone());
                let mut show_action = Button::link("#");
                show_action.view.sigils.push("reveal-content".to_owned());
                show_action.view.style.clone_from(&show_style);
                show_action.icon = Some(Icon::new("fa-search"));
                show_action.view.id = Some(show_action_id.clone());
                show_action.view.metadata = Some(json!({
                    "hideIDs": [content_id, show_action_id],
                    "showIDs": [hide_action_id],
                }));
                show_action.text = Some(show_hide.hide.clone());
                header.action_links.push(hide_action);
                header.action_links.push(show_action);
                let hidden = content(resources);
                show_hide_html = phutil_tag(
                    "div",
                    &Attrs::new()
                        .with("class", "phui-object-box-hidden-content")
                        .with("id", content_id)
                        .with("style", show_style),
                    Some(&hidden),
                );
            }
            // `phutil_tag()` renders the tail buttons at once, before the
            // views of the content.
            let tail = if tail_buttons.is_empty() {
                String::new()
            } else {
                let buttons: String = tail_buttons
                    .iter()
                    .map(|button| button.render(resources))
                    .collect();
                div("phui-object-box-tail-buttons", &buttons)
            };
            let anchor = anchor.as_ref().map(|name| {
                phutil_tag(
                    "a",
                    &Attrs::new()
                        .with("name", name)
                        .with("id", name)
                        .with("class", "phabricator-anchor-view"),
                    Some(""),
                )
            });
            let mut content = String::new();
            if !open && let Some(anchor) = &anchor {
                content.push_str(anchor);
            }
            if let Some(header) = &header {
                content.push_str(&header.render(resources));
            }
            if let Some((severity, text)) = &info {
                content.push_str(&info_view(resources, severity, None, &escape(text)));
            }
            if let Some((title, errors)) = &form_errors {
                content.push_str(&super::layout::info_list_titled(
                    resources,
                    "error",
                    title.as_deref(),
                    errors,
                ));
            }
            if !validation_errors.is_empty() {
                content.push_str(&super::layout::info_errors(resources, &validation_errors));
            }
            content.push_str(&show_hide_html);
            if open && let Some(anchor) = &anchor {
                content.push_str(anchor);
            }
            content.push_str(&(children)(resources));
            if let Some(list) = &object_list {
                content.push_str(&list.render(resources));
            }
            content.push_str(&tail);
            Some(content)
        })
    }
}

/// `PHUICurtainView` (an action list with its ID, then the panels:
/// header text and HTML body), in a box.
pub(crate) fn curtain(
    resources: &mut Resources,
    action_list_id: &str,
    actions: &[Action],
    panels: &[(String, String)],
) -> String {
    curtain_with_list_id(resources, Some(action_list_id), actions, panels)
}

/// [`curtain()`] whose action list may have no ID (a list the panel made
/// itself, which the header's menu doesn't share).
pub(crate) fn curtain_with_list_id(
    resources: &mut Resources,
    action_list_id: Option<&str>,
    actions: &[Action],
    panels: &[(String, String)],
) -> String {
    resources.require("phui-curtain-view-css");
    let list = action_list_with_id(resources, actions, action_list_id);
    let panels_html: String = panels
        .iter()
        .map(|(header, body)| {
            let header =
                (!header.is_empty()).then(|| div("phui-curtain-panel-header", &escape(header)));
            let content = format!(
                "{}{}",
                header.unwrap_or_default(),
                div("phui-curtain-panel-body", body)
            );
            TagView::default().render(
                resources,
                "div",
                Attrs::new().with("class", "phui-curtain-panel"),
                Some(&content),
            )
        })
        .collect();
    let mut curtain_box = ObjectBox::new();
    curtain_box
        .classes
        .push("phui-two-column-properties".to_owned());
    if panels.is_empty() {
        curtain_box.classes.push("curtain-no-panels".to_owned());
    }
    curtain_box.children = Box::new(move |_| format!("{list}{panels_html}"));
    let rendered = curtain_box.render(resources);
    TagView::default().render(resources, "div", Attrs::new(), Some(&rendered))
}

/// `PHUITwoColumnView` with a header, a side column and a main column
/// rendered by the caller (the main column first, as PHP renders it),
/// and its extra classes.
pub(crate) fn two_column(
    resources: &mut Resources,
    classes: &[&str],
    main: &str,
    side: &str,
    header: &str,
) -> String {
    two_column_with_footer(resources, classes, main, side, header, "")
}

/// `PHUITwoColumnView` with a header and a footer only (the settings
/// pages, the edit engine's forms), both rendered by the caller.
pub(crate) fn two_column_footer(resources: &mut Resources, header: &str, footer: &str) -> String {
    two_column_with_footer(resources, &[], "", "", header, footer)
}

/// `PHUITwoColumnView` without a header, with a footer (an edit engine's
/// form).
pub(crate) fn two_column_without_header(resources: &mut Resources, footer: &str) -> String {
    resources.require("phui-two-column-view-css");
    let main = div("phui-main-column", "");
    let side = div("phui-side-column", "");
    let table = div(
        "phui-two-column-content",
        &div("phui-two-column-row grouped", &format!("{side}{main}")),
    );
    let footer = div("phui-two-column-content phui-two-column-footer", footer);
    let container = div("phui-two-column-container", &format!("{table}{footer}"));
    TagView::default().render(
        resources,
        "div",
        Attrs::new().with(
            "class",
            "phui-two-column-view phui-side-column-right without-header",
        ),
        Some(&container),
    )
}

/// `PHUITwoColumnView` with a header, tabs and a footer (Diffusion's
/// pages), all rendered by the caller.
pub(crate) fn two_column_tabs(
    resources: &mut Resources,
    header: &str,
    tabs: &str,
    footer: &str,
) -> String {
    two_column_tabs_with_main(resources, (header, tabs), "", footer)
}

/// [`two_column_tabs()`] with a main column (property sections, rendered
/// by the caller before the footer, as PHP renders them).
pub(crate) fn two_column_tabs_with_main(
    resources: &mut Resources,
    (header, tabs): (&str, &str),
    main: &str,
    footer: &str,
) -> String {
    resources.require("phui-two-column-view-css");
    let main = div("phui-main-column", main);
    let side = div("phui-side-column", "");
    let table = div(
        "phui-two-column-content",
        &div("phui-two-column-row grouped", &format!("{side}{main}")),
    );
    let footer = div("phui-two-column-content phui-two-column-footer", footer);
    let container = div(
        "phui-two-column-container",
        &format!(
            "{}{}{table}{footer}",
            div("phui-two-column-header", header),
            div("phui-two-column-tabs", tabs)
        ),
    );
    TagView::default().render(
        resources,
        "div",
        Attrs::new().with(
            "class",
            "phui-two-column-view phui-side-column-right with-tabs",
        ),
        Some(&container),
    )
}

/// `PHUITwoColumnView` with a footer: what [`two_column`] draws, the
/// footer after the columns.
pub(crate) fn two_column_with_footer(
    resources: &mut Resources,
    classes: &[&str],
    main: &str,
    side: &str,
    header: &str,
    footer: &str,
) -> String {
    resources.require("phui-two-column-view-css");
    let main = div("phui-main-column", main);
    let side = div("phui-side-column", side);
    let table = div(
        "phui-two-column-content",
        &div("phui-two-column-row grouped", &format!("{side}{main}")),
    );
    let footer = div("phui-two-column-content phui-two-column-footer", footer);
    let container = div(
        "phui-two-column-container",
        &format!("{}{table}{footer}", div("phui-two-column-header", header)),
    );
    TagView {
        classes: classes.iter().map(|class| (*class).to_owned()).collect(),
        ..TagView::default()
    }
    .render(
        resources,
        "div",
        Attrs::new().with("class", "phui-two-column-view phui-side-column-right"),
        Some(&container),
    )
}

use crate::diff_html::escape;
