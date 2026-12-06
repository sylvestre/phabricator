//! PHP's Fuel views (`src/view/fuel/`): the grid, menu, map and handle
//! list which `PHUIObjectItemView` lays its menu and properties out with
//! (`newMenuItem()`, `newMapView()`), as Diffusion's commit lists use
//! them.
//!
//! A Fuel view renders its children when its own tag is built, after it
//! required its CSS: the functions here take the children as functions
//! of the page's [`Resources`] where they can hold metadata.

use super::views::{Icon, Render};
use super::{Attrs, Resources, div, javelin_tag, phutil_tag};
use crate::diff_html::escape;

/// `FuelComponentView::newComponentTag()`: the view's classes (`addClass()`)
/// before its own.
fn component_tag(resources: &mut Resources, classes: &[&str], own: &str, content: &str) -> String {
    let mut all: Vec<&str> = classes.to_vec();
    all.push(own);
    javelin_tag(
        resources,
        "div",
        Attrs::new().with("class", all.join(" ")),
        Some(content),
    )
}

/// A cell of a [`grid()`] row (`FuelGridCellView`): its classes and its
/// content, rendered with the grid.
pub(crate) struct GridCell<'a> {
    pub(crate) classes: Vec<&'static str>,
    pub(crate) content: Render<'a>,
}

impl<'a> GridCell<'a> {
    pub(crate) fn new(content: impl FnOnce(&mut Resources) -> String + 'a) -> Self {
        Self {
            classes: Vec::new(),
            content: Box::new(content),
        }
    }
}

/// `FuelGridView` with the classes `classes`, of rows of cells.
pub(crate) fn grid(
    resources: &mut Resources,
    classes: &[&str],
    rows: Vec<Vec<GridCell<'_>>>,
) -> String {
    resources.require("fuel-grid-css");
    let mut body = String::new();
    for row in rows {
        let count = row.len();
        let mut cells = String::new();
        for cell in row {
            let content = (cell.content)(resources);
            cells.push_str(&component_tag(
                resources,
                &cell.classes,
                "fuel-grid-cell",
                &content,
            ));
        }
        body.push_str(&div(
            &format!("fuel-grid-row fuel-grid-cell-count-{count}"),
            &cells,
        ));
    }
    let grid = div("fuel-grid", &div("fuel-grid-body", &body));
    component_tag(resources, classes, "fuel-grid-component", &grid)
}

/// An item of a [`menu()`] (`FuelMenuItemView`).
#[derive(Debug, Clone, Default)]
pub(crate) struct MenuItem {
    pub(crate) name: String,
    pub(crate) uri: Option<String>,
    /// `newIcon()`: the icon, with its color class.
    pub(crate) icon: Option<Icon>,
    pub(crate) disabled: bool,
    /// `setBackgroundColor()`.
    pub(crate) background: Option<&'static str>,
}

impl MenuItem {
    fn render(&self, resources: &mut Resources) -> String {
        let icon = self.icon.as_ref().map(|icon| icon.render(resources));
        let icon = phutil_tag(
            "span",
            &Attrs::new().with("class", "fuel-menu-item-icon"),
            Some(&icon.unwrap_or_default()),
        );
        let link = phutil_tag(
            "a",
            &Attrs::new()
                .with("href", self.uri.clone())
                .with("class", "fuel-menu-item-link"),
            Some(&format!("{icon}{}", escape(&self.name))),
        );
        let mut classes = vec!["fuel-menu-item".to_owned()];
        if self.disabled {
            classes.push("disabled".to_owned());
        }
        if let Some(color) = self.background {
            classes.push(format!("fuel-menu-item-background-color-{color}"));
        }
        if self.uri.is_some() {
            classes.push("has-link".to_owned());
        }
        div(&classes.join(" "), &link)
    }
}

/// `FuelMenuView` of `items`: nothing without items.
pub(crate) fn menu(resources: &mut Resources, items: &[MenuItem]) -> String {
    resources.require("fuel-menu-css");
    if items.is_empty() {
        return String::new();
    }
    let list: String = items.iter().map(|item| item.render(resources)).collect();
    component_tag(
        resources,
        &[],
        "fuel-menu-component",
        &div("fuel-menu", &list),
    )
}

/// A handle of a [`handle_list()`] (`FuelHandleListItemView`): its icon or
/// image, and its link (`renderLink()`).
#[derive(Debug, Clone)]
pub(crate) struct HandleItem {
    pub(crate) icon: Option<Icon>,
    pub(crate) link: String,
}

/// `FuelHandleListView` of a handle list (`PhabricatorHandleList::newListView()`).
pub(crate) fn handle_list(resources: &mut Resources, handles: &[HandleItem]) -> String {
    resources.require("fuel-handle-list-css");
    let mut items = String::new();
    for handle in handles {
        let icon = handle.icon.as_ref().map(|icon| icon.render(resources));
        let cells = format!(
            "{}{}{}",
            div(
                "fuel-handle-list-item-cell fuel-handle-list-item-icon",
                &icon.unwrap_or_default()
            ),
            div(
                "fuel-handle-list-item-cell fuel-handle-list-item-handle",
                &handle.link
            ),
            div("fuel-handle-list-item-cell fuel-handle-list-item-note", ""),
        );
        items.push_str(&div("fuel-handle-list-item", &cells));
    }
    let list = div("fuel-handle-list", &div("fuel-handle-list-body", &items));
    component_tag(resources, &[], "fuel-handle-list-component", &list)
}

/// The value of a [`MapItem`].
#[derive(Debug, Clone)]
pub(crate) enum MapValue {
    Handles(Vec<HandleItem>),
    /// HTML rendered by the caller, like `<em>None</em>`.
    Html(String),
}

/// A pair of a [`map()`] (`FuelMapItemView`).
#[derive(Debug, Clone)]
pub(crate) struct MapItem {
    pub(crate) name: String,
    pub(crate) value: MapValue,
}

/// `FuelMapView` with the classes `classes`: nothing without items.
pub(crate) fn map(resources: &mut Resources, classes: &[&str], items: &[MapItem]) -> String {
    resources.require("fuel-map-css");
    if items.is_empty() {
        return String::new();
    }
    let mut pairs = String::new();
    for item in items {
        let value = match &item.value {
            MapValue::Handles(handles) => handle_list(resources, handles),
            MapValue::Html(html) => html.clone(),
        };
        pairs.push_str(&div(
            "fuel-map-pair",
            &format!(
                "{}{}",
                div("fuel-map-name", &escape(&item.name)),
                div("fuel-map-value", &value)
            ),
        ));
    }
    let map = div("fuel-map", &div("fuel-map-items", &pairs));
    component_tag(resources, classes, "fuel-map-component", &map)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn menus_render_like_php() {
        let mut resources = Resources::new(0);
        let items = [
            MenuItem {
                name: "Browse Repository".to_owned(),
                uri: Some("/diffusion/2/browse/master/;abc".to_owned()),
                icon: Some(Icon::new("fa-folder-open-o bluegrey")),
                ..MenuItem::default()
            },
            MenuItem {
                name: "No Audits".to_owned(),
                icon: Some(Icon::new("fa-check grey")),
                disabled: true,
                background: Some("grey"),
                ..MenuItem::default()
            },
        ];
        assert_eq!(
            menu(&mut resources, &items),
            "<div class=\"fuel-menu-component\"><div class=\"fuel-menu\"><div \
             class=\"fuel-menu-item has-link\"><a href=\"/diffusion/2/browse/master/;abc\" \
             class=\"fuel-menu-item-link\"><span class=\"fuel-menu-item-icon\"><span \
             class=\"visual-only phui-icon-view phui-font-fa fa-folder-open-o bluegrey\" \
             data-meta=\"0_0\" aria-hidden=\"true\"></span></span>Browse Repository</a></div>\
             <div class=\"fuel-menu-item disabled fuel-menu-item-background-color-grey\"><a \
             class=\"fuel-menu-item-link\"><span class=\"fuel-menu-item-icon\"><span \
             class=\"visual-only phui-icon-view phui-font-fa fa-check grey\" data-meta=\"0_1\" \
             aria-hidden=\"true\"></span></span>No Audits</a></div></div></div>"
        );
        assert_eq!(menu(&mut resources, &[]), "");
    }

    #[test]
    fn grids_render_their_cells_in_order() {
        let mut resources = Resources::new(0);
        let html = grid(
            &mut resources,
            &["fuel-grid-property-list"],
            vec![vec![GridCell::new(|resources: &mut Resources| {
                map(
                    resources,
                    &["fuel-map-property-list"],
                    &[MapItem {
                        name: "Author".to_owned(),
                        value: MapValue::Handles(vec![HandleItem {
                            icon: Some(Icon::image("/a.png", None)),
                            link: "<a href=\"/p/alice/\">alice</a>".to_owned(),
                        }]),
                    }],
                )
            })]],
        );
        assert_eq!(
            html,
            "<div class=\"fuel-grid-property-list fuel-grid-component\"><div \
             class=\"fuel-grid\"><div class=\"fuel-grid-body\"><div class=\"fuel-grid-row \
             fuel-grid-cell-count-1\"><div class=\"fuel-grid-cell\"><div \
             class=\"fuel-map-property-list fuel-map-component\"><div class=\"fuel-map\"><div \
             class=\"fuel-map-items\"><div class=\"fuel-map-pair\"><div \
             class=\"fuel-map-name\">Author</div><div class=\"fuel-map-value\"><div \
             class=\"fuel-handle-list-component\"><div class=\"fuel-handle-list\"><div \
             class=\"fuel-handle-list-body\"><div class=\"fuel-handle-list-item\"><div \
             class=\"fuel-handle-list-item-cell fuel-handle-list-item-icon\"><span \
             style=\"background-image: url(/a.png);\" class=\"visual-only phui-icon-view\" \
             data-meta=\"0_0\" aria-hidden=\"true\"></span></div><div \
             class=\"fuel-handle-list-item-cell fuel-handle-list-item-handle\"><a \
             href=\"/p/alice/\">alice</a></div><div class=\"fuel-handle-list-item-cell \
             fuel-handle-list-item-note\"></div></div></div></div></div></div></div></div></div>\
             </div></div></div></div></div></div>"
        );
        // An empty map renders nothing, in its cell.
        let empty = grid(
            &mut resources,
            &[],
            vec![vec![GridCell::new(|resources: &mut Resources| {
                map(resources, &[], &[])
            })]],
        );
        assert!(empty.contains("<div class=\"fuel-grid-cell\"></div>"));
    }
}
