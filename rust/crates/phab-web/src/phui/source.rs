//! `PhabricatorSourceCodeView`: the lines of a document with their
//! numbers, as the text document engines show them, and the highlighted
//! text they are made of (`PhabricatorSyntaxHighlighter`).
//!
//! Blame is drawn as Diffusion's source engine asks for it (every line
//! its own, the cells a script fills). Not ported: coverage and truncated
//! documents, which the callers leave to PHP.

use std::fmt::Write as _;

use phab_remarkup::Markup;
use serde_json::{Value, json};

use super::{Attrs, Resources, div, javelin_tag};
use crate::diff_html::escape;

/// The lines of highlighted text (`phutil_split_lines()`), as HTML: safe
/// lines as they are, the lines of a string escaped.
pub(crate) fn split_lines(text: &Markup) -> Vec<String> {
    let bytes = text.as_bytes();
    if bytes.is_empty() {
        return vec![String::new()];
    }
    bytes
        .split_inclusive(|byte| *byte == b'\n')
        .map(|line| {
            let line = Markup::Text(line.to_vec());
            let html = match text {
                Markup::Html(_) => line.into_bytes(),
                Markup::Text(_) => line.escape(),
            };
            String::from_utf8_lossy(&html).into_owned()
        })
        .collect()
}

/// `render()` of a view whose lines link to `uri` (`$` and the line
/// number), or to nothing.
pub(crate) fn render(resources: &mut Resources, lines: &[String], uri: Option<&str>) -> String {
    render_highlighted(resources, lines, uri, None)
}

/// [`render()`] with the lines from the first to the last of
/// `highlights` highlighted (`setHighlights()`), the first one the line
/// linker's anchor.
pub(crate) fn render_highlighted(
    resources: &mut Resources,
    lines: &[String],
    uri: Option<&str>,
    highlights: Option<(u64, u64)>,
) -> String {
    render_view(
        resources,
        lines,
        &SourceView {
            uri,
            highlights,
            blame: false,
            symbols: json!([]),
        },
    )
}

/// What a view shows around its lines.
pub(crate) struct SourceView<'a> {
    /// `setURI()`: the lines link to it (`$` and the number).
    pub(crate) uri: Option<&'a str>,
    /// `setHighlights()`: the first and last highlighted lines.
    pub(crate) highlights: Option<(u64, u64)>,
    /// `setBlameMap()` with every line its own (the source engine's
    /// `array_fuse(range(1, count($lines)))`).
    pub(crate) blame: bool,
    /// `setSymbolMetadata()`: `array()` by default.
    pub(crate) symbols: Value,
}

/// `render()` of the view.
pub(crate) fn render_view(
    resources: &mut Resources,
    lines: &[String],
    view: &SourceView<'_>,
) -> String {
    let (uri, highlights) = (view.uri, view.highlights);
    resources.require("phabricator-source-code-view-css");
    resources.require("syntax-highlighting-css");
    resources.init_behavior("phabricator-line-linker");
    let mut rows = String::new();
    let mut wrote_anchor = false;
    for (index, line) in lines.iter().enumerate() {
        let number = index + 1;
        let href = uri.map_or_else(String::new, |uri| {
            format!(" href=\"{}\"", escape(&format!("{uri}${number}")))
        });
        let highlighted = highlights.is_some_and(|(first, last)| {
            u64::try_from(number).is_ok_and(|number| (first..=last).contains(&number))
        });
        let row = if !highlighted {
            "<tr>"
        } else if wrote_anchor {
            "<tr class=\"phabricator-source-highlight\">"
        } else {
            wrote_anchor = true;
            "<tr class=\"phabricator-source-highlight\" id=\"phabricator-line-linker-anchor\">"
        };
        let blame = if view.blame {
            format!(
                "<th class=\"phabricator-source-blame-skip\" data-blame=\"skip\"></th><th \
                 class=\"phabricator-source-blame-info\" data-blame=\"info\" \
                 data-blame-lines=\"{number}\"></th>"
            )
        } else {
            String::new()
        };
        let _ = write!(
            rows,
            "{row}{blame}<th class=\"phabricator-source-line\"><a{href} data-n=\"{number}\"></a></th><td \
             class=\"phabricator-source-code\">{line}</td></tr>"
        );
    }
    resources.init_behavior("repository-crossreference");
    let table = javelin_tag(
        resources,
        "table",
        Attrs::new()
            .with(
                "class",
                "phabricator-source-code-view remarkup-code PhabricatorMonospaced",
            )
            .with("sigil", "phabricator-source has-symbols")
            .with(
                "meta",
                json!({"uri": uri.unwrap_or_default(), "symbols": view.symbols}),
            ),
        Some(&rows),
    );
    div("phabricator-source-code-container", &table)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lines_keep_their_kind() {
        assert_eq!(
            split_lines(&Markup::html("<b>a</b>\nb")),
            ["<b>a</b>\n", "b"]
        );
        assert_eq!(split_lines(&Markup::text("<a>\n")), ["&lt;a&gt;\n"]);
        assert_eq!(split_lines(&Markup::text("")), [""]);
    }
}
