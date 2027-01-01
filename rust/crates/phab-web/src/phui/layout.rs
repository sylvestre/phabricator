//! More of PHP's views, for the revision page: anchors, info views with
//! icons, status lists, tab groups, tables, the head thing and the
//! formation view with its flank (`src/view/phui/`, `src/view/control/`,
//! `src/view/formation/`, `src/view/layout/`).

use serde_json::{Value, json};

use super::views::{Icon, ListItem, list_view};
use super::{A, Attrs, Resources, TagView, div, javelin_tag, javelin_tag_lazy, phutil_tag};
use crate::diff_html::escape;

/// `PhabricatorAnchorView`, with its navigation marker when `marker`.
pub(crate) fn anchor(resources: &mut Resources, name: &str, marker: bool) -> String {
    let mut html = String::new();
    if marker {
        html.push_str(&javelin_tag(
            resources,
            "legend",
            Attrs::new()
                .with("class", "phabricator-anchor-navigation-marker")
                .with("sigil", "marker")
                .with("meta", json!({ "anchor": name })),
            Some(""),
        ));
    }
    html.push_str(&phutil_tag(
        "a",
        &Attrs::new()
            .with("name", name)
            .with("id", name)
            .with("class", "phabricator-anchor-view"),
        Some(""),
    ));
    html
}

/// `PHUIInfoView` with its severity's icon (warnings, notices and errors):
/// a title, and a body of HTML.
pub(crate) fn info_view_icon(
    resources: &mut Resources,
    severity: &str,
    title: Option<&str>,
    body: Option<&str>,
) -> String {
    info_view_icon_flush(resources, severity, title, body, false)
}

/// [`info_view_icon()`], flush (`setFlush()`) when `flush`.
pub(crate) fn info_view_icon_flush(
    resources: &mut Resources,
    severity: &str,
    title: Option<&str>,
    body: Option<&str>,
    flush: bool,
) -> String {
    info_view_icon_view(
        resources,
        (severity, flush),
        title,
        body,
        &TagView::default(),
    )
}

/// [`info_view_icon_flush()`] with the view's own classes (`addClass()`).
pub(crate) fn info_view_icon_view(
    resources: &mut Resources,
    (severity, flush): (&str, bool),
    title: Option<&str>,
    body: Option<&str>,
    view: &TagView,
) -> String {
    let title = title.map(escape);
    info_view_html(resources, (severity, flush), title.as_deref(), body, view)
}

/// [`info_view_icon_view()`] with a title of HTML.
fn info_view_html(
    resources: &mut Resources,
    (severity, flush): (&str, bool),
    title: Option<&str>,
    body: Option<&str>,
    view: &TagView,
) -> String {
    let icon = match severity {
        "error" => Some("fa-exclamation-circle"),
        "warning" => Some("fa-exclamation-triangle"),
        "notice" => Some("fa-info-circle"),
        "success" => Some("fa-check-circle"),
        "mfa" => Some("fa-lock"),
        _ => None,
    };
    let mut class = format!("phui-info-view phui-info-severity-{severity} grouped");
    if flush {
        class.push_str(" phui-info-view-flush");
    }
    if icon.is_some() {
        class.push_str(" phui-info-has-icon");
    }
    view.render_lazy(
        resources,
        "div",
        Attrs::new()
            .with("id", A::Null)
            .with("class", class)
            .with("style", A::Null),
        |resources| {
            resources.require("phui-info-view-css");
            let title = title.map(|title| {
                phutil_tag(
                    "h1",
                    &Attrs::new().with("class", "phui-info-view-head"),
                    Some(title),
                )
            });
            let body = body.map(|body| div("phui-info-view-body", body));
            let icon = icon.map(|icon| {
                div(
                    "phui-info-view-icon",
                    &Icon::new(icon).class("phui-info-icon").render(resources),
                )
            });
            Some(format!(
                "{}{}{}",
                icon.unwrap_or_default(),
                title.unwrap_or_default(),
                body.unwrap_or_default()
            ))
        },
    )
}

/// [`info_view_icon()`] whose title is HTML (`setTitle()` of an array of
/// text and tags).
///
/// Neither `title_html` nor `body_html` is escaped: callers must pass only
/// HTML Rust built (with `phutil_tag` and escaped text), never a value from
/// a request or the database as is.
pub(crate) fn info_view_icon_html_title(
    resources: &mut Resources,
    severity: &str,
    title_html: &str,
    body_html: &str,
) -> String {
    info_view_html(
        resources,
        (severity, false),
        Some(title_html),
        Some(body_html),
        &TagView::default(),
    )
}

/// `PHUIInfoView::setErrors()`: one error as it is, several in a list.
pub(crate) fn info_errors(resources: &mut Resources, errors: &[String]) -> String {
    info_list(resources, "error", errors)
}

/// [`info_errors()`] of a severity.
pub(crate) fn info_list(resources: &mut Resources, severity: &str, errors: &[String]) -> String {
    info_list_titled(resources, severity, None, errors)
}

/// [`info_list()`] with a title (`setTitle()`).
pub(crate) fn info_list_titled(
    resources: &mut Resources,
    severity: &str,
    title: Option<&str>,
    errors: &[String],
) -> String {
    info_list_view(resources, (severity, false), title, errors)
}

/// [`info_list_titled()`], flush (`setFlush(true)`).
pub(crate) fn info_list_flush(
    resources: &mut Resources,
    severity: &str,
    title: Option<&str>,
    errors: &[String],
) -> String {
    info_list_view(resources, (severity, true), title, errors)
}

fn info_list_view(
    resources: &mut Resources,
    (severity, flush): (&str, bool),
    title: Option<&str>,
    errors: &[String],
) -> String {
    let body = if let [error] = errors {
        escape(error)
    } else {
        let items: String = errors
            .iter()
            .map(|error| phutil_tag("li", &Attrs::new(), Some(&escape(error))))
            .collect();
        format!("<ul class=\"phui-info-view-list\">{items}</ul>")
    };
    info_view_icon_flush(resources, severity, title, Some(&body), flush)
}

/// A row of `PHUIStatusListView`: `PHUIStatusItemView`.
pub(crate) struct StatusItem {
    /// The icon with its color, and its tooltip.
    pub(crate) icon: Option<(String, Option<String>)>,
    /// The target, rendered by the caller.
    pub(crate) target: String,
    /// `setNote()`, as HTML.
    pub(crate) note: Option<String>,
    pub(crate) highlighted: bool,
}

/// `PHUIStatusListView` of `items`.
pub(crate) fn status_list(resources: &mut Resources, items: &[StatusItem]) -> String {
    // `getTagAttributes()`, before the items render.
    resources.require("phui-status-list-view-css");
    let mut rows = String::new();
    for item in items {
        let classes = if item.highlighted {
            vec!["phui-status-item-highlighted".to_owned()]
        } else {
            Vec::new()
        };
        let icon = item.icon.as_ref().map(|(icon, tip)| {
            let mut icon = Icon::new(icon.clone());
            if let Some(tip) = tip {
                resources.init_behavior("phabricator-tooltips");
                icon = icon
                    .sigil("has-tooltip")
                    .metadata(json!({ "tip": tip, "size": 240 }));
            }
            icon
        });
        let target = item.target.clone();
        let note = item.note.clone().unwrap_or_default();
        rows.push_str(&TagView::default().render_lazy(
            resources,
            "tr",
            Attrs::new().with("class", classes.join(" ")),
            move |resources| {
                let icon = icon.map(|icon| icon.render(resources));
                let target_cell = phutil_tag(
                    "td",
                    &Attrs::new().with("class", "phui-status-item-target"),
                    Some(&format!("{}{target}", icon.unwrap_or_default())),
                );
                let note_cell = phutil_tag(
                    "td",
                    &Attrs::new().with("class", "phui-status-item-note"),
                    Some(&note),
                );
                Some(format!("{target_cell}{note_cell}"))
            },
        ));
    }
    TagView::default().render(
        resources,
        "table",
        Attrs::new().with("class", "phui-status-list-view"),
        Some(&rows),
    )
}

/// A tab of `PHUITabGroupView`: its key, its name and its content, which
/// renders when the group does.
pub(crate) struct Tab<'a> {
    pub(crate) key: String,
    pub(crate) name: String,
    pub(crate) content: super::views::Render<'a>,
    /// `setColor()`: the status color of its menu item, a class
    /// (`PHUIListItemView::STATUS_FAIL`...).
    pub(crate) color: Option<&'static str>,
}

/// `PHUITabGroupView`: the tabs' content IDs come from `ids` (PHP
/// generates them when the group's attributes are built), the selected
/// tab is shown, and a single tab hides its menu when `hide_single`.
pub(crate) fn tab_group(
    resources: &mut Resources,
    tabs: Vec<Tab<'_>>,
    selected: &str,
    hide_single: bool,
) -> String {
    let tabs = tabs.into_iter().map(|tab| (tab, None)).collect();
    tab_group_view(resources, tabs, selected, hide_single, false)
}

/// `PHUITabGroupView` with `setVertical(true)`: the menu in a column of
/// a table, left of the content; each tab has the icon of its menu item.
pub(crate) fn vertical_tab_group(
    resources: &mut Resources,
    tabs: Vec<(Tab<'_>, &'static str)>,
    selected: &str,
) -> String {
    let tabs = tabs
        .into_iter()
        .map(|(tab, icon)| (tab, Some(icon)))
        .collect();
    tab_group_view(resources, tabs, selected, false, true)
}

/// [`tab_group()`] and [`vertical_tab_group()`].
fn tab_group_view(
    resources: &mut Resources,
    tabs: Vec<(Tab<'_>, Option<&'static str>)>,
    selected: &str,
    hide_single: bool,
    vertical: bool,
) -> String {
    // `getTagAttributes()`: the tabs' content IDs.
    let ids: Vec<String> = tabs.iter().map(|_| resources.unique_id()).collect();
    // Keys which are the tabs' positions are PHP's integer keys.
    let positional = tabs
        .iter()
        .enumerate()
        .all(|(index, (tab, _))| tab.key == index.to_string());
    let tab_map: Value = if positional {
        Value::Array(ids.iter().map(|id| Value::from(id.clone())).collect())
    } else {
        Value::Object(
            tabs.iter()
                .zip(&ids)
                .map(|((tab, _), id)| (tab.key.clone(), Value::from(id.clone())))
                .collect(),
        )
    };
    // `getTagContent()`: the contents render now, the menu with the tag.
    resources.init_behavior("phui-tab-group");
    let count = tabs.len();
    let mut items = Vec::new();
    let mut content = String::new();
    for ((tab, icon), id) in tabs.into_iter().zip(ids) {
        let mut item = ListItem::link(tab.name.clone(), "#");
        item.icon = icon.map(str::to_owned);
        item.view.sigils.push("phui-tab-view".to_owned());
        let key = match tab.key.parse::<i64>() {
            Ok(index) if positional => json!(index),
            _ => json!(tab.key),
        };
        item.view.metadata = Some(json!({ "tabKey": key }));
        item.status_color = tab.color;
        let style = if tab.key == selected {
            item.selected = true;
            None
        } else {
            Some("display: none;")
        };
        items.push(item);
        let inner = (tab.content)(resources);
        let inner = TagView::default().render(resources, "div", Attrs::new(), Some(&inner));
        content.push_str(&javelin_tag(
            resources,
            "div",
            Attrs::new().with("style", style).with("id", id),
            Some(&inner),
        ));
    }
    let show_menu = !(hide_single && count == 1);
    let kind = if vertical {
        "phui-list-navbar phui-list-navbar-vertical"
    } else {
        "phui-list-navbar phui-list-navbar-horizontal"
    };
    // A vertical menu renders in the table `getTagContent()` builds, before
    // the group's tag; a horizontal one with the tag.
    let content = if vertical && show_menu {
        let menu = list_view(resources, &items, &TagView::default(), Some(kind));
        format!(
            "<table style=\"width: 100%\"><tbody><tr>\
             <td class=\"phui-tab-group-view-tab-column\">{menu}</td>\
             <td>{content}</td></tr></tbody></table>"
        )
    } else {
        content
    };
    let lazy_menu = show_menu && !vertical;
    TagView::default().render_lazy(
        resources,
        "div",
        Attrs::new()
            .with(
                "class",
                if vertical {
                    "phui-tab-group-view-vertical"
                } else {
                    ""
                },
            )
            .with("sigil", "phui-tab-group-view")
            .with("meta", json!({ "tabMap": tab_map })),
        move |resources| {
            let menu =
                lazy_menu.then(|| list_view(resources, &items, &TagView::default(), Some(kind)));
            Some(format!("{}{content}", menu.unwrap_or_default()))
        },
    )
}

/// `AphrontTableView`: cells are HTML rendered by the caller; columns
/// carry a class, whether they show at all, and whether they show on
/// devices.
#[derive(Default)]
pub(crate) struct Table {
    pub(crate) headers: Vec<String>,
    pub(crate) column_classes: Vec<&'static str>,
    pub(crate) visible: Vec<bool>,
    pub(crate) device_visible: Vec<bool>,
    pub(crate) rows: Vec<Vec<Option<String>>>,
    pub(crate) row_classes: Vec<Option<String>>,
    pub(crate) class_name: Option<&'static str>,
    pub(crate) zebra: bool,
    /// `setNoDataString()`: the text of an empty table.
    pub(crate) no_data: Option<String>,
    /// `setColumnWidths()`: the headers' widths, by position; a table
    /// with widths is fixed.
    pub(crate) widths: Vec<&'static str>,
}

impl Table {
    #[expect(
        clippy::too_many_lines,
        reason = "PHP renders it in one method: the headers, then the rows"
    )]
    pub(crate) fn render(&self, resources: &mut Resources) -> String {
        resources.require("aphront-table-view-css");
        let column = |index: usize| {
            let visible = self.visible.get(index).copied().unwrap_or(true);
            let device = self.device_visible.get(index).copied().unwrap_or(true);
            let class = self.column_classes.get(index).copied().unwrap_or("");
            (visible, device, class)
        };
        let mut table = String::new();
        if !self.headers.is_empty() {
            let mut cells = String::new();
            for (index, header) in self.headers.iter().enumerate() {
                let (visible, device, class) = column(index);
                if !visible {
                    continue;
                }
                let mut classes = Vec::new();
                if !class.is_empty() {
                    classes.push(class);
                }
                if !device {
                    classes.push("aphront-table-view-nodevice");
                }
                let class = (!classes.is_empty()).then(|| classes.join(" "));
                let style = self
                    .widths
                    .get(index)
                    .map(|width| format!("width: {width};"));
                cells.push_str(&phutil_tag(
                    "th",
                    &Attrs::new().with("class", class).with("style", style),
                    Some(header),
                ));
            }
            table.push_str(&phutil_tag("tr", &Attrs::new(), Some(&cells)));
        }
        for (row_index, row) in self.rows.iter().enumerate() {
            let mut cells = String::new();
            for (index, value) in row.iter().enumerate() {
                let (visible, device, class) = column(index);
                if !visible {
                    continue;
                }
                let class = if device {
                    class.to_owned()
                } else {
                    format!("{class} aphront-table-view-nodevice")
                        .trim()
                        .to_owned()
                };
                let class = (!class.is_empty()).then_some(class);
                cells.push_str(&phutil_tag(
                    "td",
                    &Attrs::new().with("class", class),
                    Some(value.as_deref().unwrap_or_default()),
                ));
            }
            let mut class = self.row_classes.get(row_index).cloned().flatten();
            if self.zebra && row_index % 2 == 1 {
                class = Some(match class {
                    Some(class) => format!("alt alt-{class}"),
                    None => "alt".to_owned(),
                });
            }
            table.push_str(&phutil_tag(
                "tr",
                &Attrs::new().with("class", class),
                Some(&cells),
            ));
        }
        if self.rows.is_empty() {
            let colspan = self
                .headers
                .iter()
                .enumerate()
                .filter(|(index, _)| self.visible.get(*index).copied().unwrap_or(true))
                .count()
                .max(1);
            table.push_str(&phutil_tag(
                "tr",
                &Attrs::new().with("class", "no-data"),
                Some(&phutil_tag(
                    "td",
                    &Attrs::new().with("colspan", colspan.to_string()),
                    Some(&escape(
                        self.no_data.as_deref().unwrap_or("No data available."),
                    )),
                )),
            ));
        }
        let mut classes = vec!["aphront-table-view"];
        if let Some(class) = self.class_name {
            classes.push(class);
        }
        if !self.widths.is_empty() {
            classes.push("aphront-table-view-fixed");
        }
        let html = phutil_tag(
            "table",
            &Attrs::new().with("class", classes.join(" ")),
            Some(&table),
        );
        div("aphront-table-wrap", &html)
    }
}

/// `PHUIHeadThingView` of the small size: an image linking to `href`, and
/// HTML content.
pub(crate) fn head_thing(
    resources: &mut Resources,
    image: Option<(&str, &str)>,
    content: &str,
) -> String {
    resources.require("phui-head-thing-view-css");
    let mut classes = vec!["phui-head-thing-view".to_owned()];
    if image.is_some() {
        classes.push("phui-head-has-image".to_owned());
    }
    classes.push("head-thing-small".to_owned());
    let image = image.map(|(uri, href)| {
        javelin_tag(
            resources,
            "a",
            Attrs::new()
                .with("class", "phui-head-thing-image")
                .with("style", format!("background-image: url({uri});"))
                .with("href", href)
                .with("aural", false),
            Some(""),
        )
    });
    TagView::default().render(
        resources,
        "div",
        Attrs::new().with("class", classes.join(" ")),
        Some(&format!("{}{content}", image.unwrap_or_default())),
    )
}

/// `PHUIFormationView` with a flank column (the paths panel of
/// `DifferentialFileTreeEngine`), its resizer, and a content column.
pub(crate) struct Formation {
    pub(crate) header_text: &'static str,
    pub(crate) width: i64,
    pub(crate) visible: bool,
    pub(crate) min_width: i64,
    pub(crate) max_width: i64,
    /// The expander's tooltip and the settings keys, for logged-in viewers.
    pub(crate) expander_tooltip: Option<&'static str>,
    pub(crate) visible_key: Option<&'static str>,
    pub(crate) width_key: Option<&'static str>,
    pub(crate) head: Vec<ListItem>,
    pub(crate) tail: Vec<ListItem>,
    /// The page's footer, which `PHUIFormationView::setFooter()` appends
    /// to the content column.
    pub(crate) footer: String,
}

impl Formation {
    /// Renders the formation; `content` renders the content column and
    /// returns its HTML, and `formation_id` gives the formation's ID when
    /// the content asked for it first (`getID()` is lazy).
    #[expect(
        clippy::too_many_lines,
        reason = "PHP renders the formation in one method, whose order the IDs follow"
    )]
    pub(crate) fn render(
        &self,
        resources: &mut Resources,
        content: impl FnOnce(&mut Resources, &mut Option<String>) -> String,
    ) -> String {
        resources.require("phui-formation-view-css");
        // The flank's cell.
        let flank_item_id = resources.unique_id();
        let mut style = vec![format!("width: {}px;", self.width)];
        if !self.visible {
            style.push("display: none;".to_owned());
        }
        let head_id = resources.unique_id();
        let body_id = resources.unique_id();
        let tail_id = resources.unique_id();
        let hide_icon = Icon::new("fa-chevron-left grey").render(resources);
        let hide = javelin_tag(
            resources,
            "div",
            Attrs::new().with("sigil", "phui-flank-header-hide").with(
                "class",
                "phui-flank-header-hide phui-flank-header-hide-left",
            ),
            Some(&hide_icon),
        );
        let header = div(
            "phui-flank-header",
            &format!(
                "{}{hide}",
                div("phui-flank-header-text", &escape(self.header_text))
            ),
        );
        let flank_id = resources.unique_id();
        let head = list_view(resources, &self.head, &TagView::default(), None);
        let tail = list_view(resources, &self.tail, &TagView::default(), None);
        let flank = phutil_tag(
            "div",
            &Attrs::new()
                .with("id", &flank_id)
                .with("class", "phui-flank-view phui-flank-view-fixed")
                .with("style", format!("width: {}px;", self.width)),
            Some(&format!(
                "{}{}{}",
                phutil_tag(
                    "div",
                    &Attrs::new()
                        .with("id", &head_id)
                        .with("class", "phui-flank-view-head"),
                    Some(&format!("{header}{head}")),
                ),
                phutil_tag(
                    "div",
                    &Attrs::new()
                        .with("id", &body_id)
                        .with("class", "phui-flank-view-body"),
                    Some(""),
                ),
                phutil_tag(
                    "div",
                    &Attrs::new()
                        .with("id", &tail_id)
                        .with("class", "phui-flank-view-tail"),
                    Some(&tail),
                ),
            )),
        );
        let mut cells = phutil_tag(
            "td",
            &Attrs::new()
                .with("id", &flank_item_id)
                .with("style", style.join(" "))
                .with("class", "phui-formation-desktop-only"),
            Some(&flank),
        );
        // The resizer's cell.
        let resizer_item_id = resources.unique_id();
        let resizer_id = resources.unique_id();
        let mut style = vec!["width: 8px;".to_owned()];
        if !self.visible {
            style.push("display: none;".to_owned());
        }
        let resizer = phutil_tag(
            "div",
            &Attrs::new()
                .with("id", &resizer_id)
                .with("class", "phui-formation-resizer")
                .with("style", "width: 8px;"),
            Some(""),
        );
        cells.push_str(&phutil_tag(
            "td",
            &Attrs::new()
                .with("id", &resizer_item_id)
                .with("style", style.join(" "))
                .with("class", "phui-formation-desktop-only"),
            Some(&resizer),
        ));
        // The content's cell, with the flank's expander.
        let content_item_id = resources.unique_id();
        let mut formation_id = None;
        let content = div(
            "phui-formation-view-content",
            &format!("{}{}", content(resources, &mut formation_id), self.footer),
        );
        let expander_id = resources.unique_id();
        let expander_icon = Icon::new("fa-chevron-right grey").render(resources);
        let expander = javelin_tag(
            resources,
            "div",
            Attrs::new()
                .with("id", &expander_id)
                .with(
                    "class",
                    "phui-formation-view-expander phui-formation-view-expander-left",
                )
                .with("sigil", "has-tooltip")
                .with("style", "display: none")
                .with(
                    "meta",
                    json!({ "tip": self.expander_tooltip, "align": "E" }),
                ),
            Some(&div("phui-formation-view-expander-icon", &expander_icon)),
        );
        cells.push_str(&phutil_tag(
            "td",
            &Attrs::new()
                .with("id", &content_item_id)
                .with("style", "")
                .with("class", ""),
            Some(&format!("{content}{expander}")),
        ));
        let resizer_details = json!({
            "itemID": resizer_item_id,
            "controlID": resizer_id,
            "widthKey": self.width_key,
            "visibleKey": self.visible_key,
            "minimumWidth": self.min_width,
            "maximumWidth": self.max_width,
        });
        let items = json!([
            {
                "itemID": flank_item_id,
                "width": self.width,
                "isVisible": self.visible,
                "isRightAligned": false,
                "expanderID": expander_id,
                "resizer": resizer_details,
                "column": {
                    "type": "flank",
                    "nodeID": flank_id,
                    "isFixed": true,
                    "headID": head_id,
                    "bodyID": body_id,
                    "tailID": tail_id,
                },
            },
            {
                "itemID": resizer_item_id,
                "width": 8,
                "isVisible": self.visible,
                "isRightAligned": null,
                "expanderID": null,
                "resizer": null,
                "column": null,
            },
            {
                "itemID": content_item_id,
                "width": null,
                "isVisible": true,
                "isRightAligned": null,
                "expanderID": null,
                "resizer": null,
                "column": null,
            },
        ]);
        let formation_id = formation_id.unwrap_or_else(|| resources.unique_id());
        let body = phutil_tag(
            "tbody",
            &Attrs::new(),
            Some(&phutil_tag("tr", &Attrs::new(), Some(&cells))),
        );
        javelin_tag_lazy(
            resources,
            "table",
            Attrs::new()
                .with("id", formation_id)
                .with("class", "phui-formation-view")
                .with("sigil", "phuix-formation-view")
                .with("meta", json!({ "items": items })),
            |_| Some(body),
        )
    }
}

/// What `PHUIDocumentView::getTagContent()` requires before it renders its
/// children: its CSS and the `phabricator-reveal-content` behavior.
pub(crate) fn document_view_resources(resources: &mut Resources) {
    resources.require("phui-document-view-css");
    resources.require("phui-document-view-pro-css");
    resources.init_behavior("phabricator-reveal-content");
}

/// `PHUIDocumentView` without a curtain, a table of contents, a banner or
/// a foot: `header` (made tall by `setHeader()`) above `content`, its
/// children, which the caller rendered after [`document_view_resources()`].
pub(crate) fn document_view(
    resources: &mut Resources,
    header: &super::views::Header,
    content: &str,
) -> String {
    document_view_resources(resources);
    let header = super::views::Header {
        tall: true,
        ..header.clone()
    }
    .render(resources);
    let main = div("phui-document-content-view", content);
    let outer = div(
        "phui-document-content-outer",
        &div("phui-document-content-inner", &main),
    );
    let inner = div("phui-document-inner", &format!("{header}{outer}"));
    let view = div(
        "phui-document-view phui-document-view-pro has-no-curtain",
        &div("phui-document-content", &inner),
    );
    TagView::default().render(
        resources,
        "div",
        Attrs::new().with("class", "phui-document-container"),
        Some(&view),
    )
}
