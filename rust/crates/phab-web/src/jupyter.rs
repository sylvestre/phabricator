//! `PhabricatorJupyterDocumentEngine`: Jupyter notebooks as PHP renders
//! them, a document's cells in a table ([`document()`]).
//!
//! The notebook is PHP's `phutil_json_decode()` of the file; code is
//! highlighted with Pygments (Python, or the language of a `%%` magic) and
//! Markdown shown as text. Outputs show images as data URIs, text, and
//! HTML or JavaScript escaped, as PHP's `phutil_tag()` escapes strings.
//!
//! Left to PHP ([`Unsupported`]): what PHP renders with warnings or
//! errors, or through `PhutilJSON` (cells which are not Markdown or code),
//! and values whose PHP casts Rust doesn't reproduce (cell types, output
//! types and names which aren't strings, numbers which aren't integers,
//! cells which aren't a list).

use phab_remarkup::syntax::Engine;
use serde_json::{Map, Value};

use crate::diff_html::escape;

/// A notebook Rust doesn't render as PHP does, and why.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Unsupported(pub(crate) &'static str);

/// `newDocumentContent()`: the notebook's cells in a table, or PHP's
/// message saying why it can't be rendered. Runs Pygments: call it from a
/// blocking task.
pub(crate) fn document(engine: &Engine, data: &[u8]) -> Result<String, Unsupported> {
    let data = decode(data)?;
    let cells = match notebook_cells(&data) {
        Ok(cells) => cells,
        Err(message) => {
            return Ok(format!(
                "<div class=\"document-engine-error\">{}</div>",
                escape(&message)
            ));
        }
    };
    let mut rows = String::new();
    for cell in cells {
        let (label, content) = cell_content(engine, cell)?;
        rows.push_str(&row(label.as_deref(), &content, None));
    }
    Ok(format!(
        "<div class=\"document-engine-jupyter\"><table class=\"jupyter-notebook\">{rows}\
         </table></div>"
    ))
}

/// `phutil_json_decode()`, which the engine only runs on JSON documents.
fn decode(data: &[u8]) -> Result<Value, Unsupported> {
    serde_json::from_slice(data).map_err(|_| Unsupported("notebooks which aren't JSON"))
}

/// The checks of `newCells()`, then its cells (as the whole notebook
/// renders them, not split for a diff), or the message of PHP's exception.
fn notebook_cells(data: &Value) -> Result<Vec<&Value>, String> {
    let fields = match data {
        Value::Object(fields) => Some(fields),
        // A list is an array to PHP, without the fields.
        Value::Array(_) => None,
        _ => {
            return Err(
                "This document does not encode a valid JSON object and can not be \
                        rendered as a Jupyter notebook."
                    .to_owned(),
            );
        }
    };
    let field = |name: &str| fields.and_then(|fields| fields.get(name));
    let nbformat = field("nbformat").filter(|value| value.is_i64() || value.is_u64());
    let Some(nbformat) = nbformat else {
        return Err(
            "This document lacks a valid \"nbformat\" field. Jupyter notebooks must \
                    have this field and it must have an integer value."
                .to_owned(),
        );
    };
    if nbformat.as_i64() != Some(4) {
        return Err(format!(
            "This Jupyter notebook uses an unsupported version of the file format (found \
             version {nbformat}, expected version 4)."
        ));
    }
    let cells: Vec<&Value> = match field("cells") {
        Some(Value::Array(cells)) => cells.iter().collect(),
        Some(Value::Object(cells)) => cells.values().collect(),
        _ => return Err("This Jupyter notebook does not specify a list of \"cells\".".to_owned()),
    };
    if cells.is_empty() {
        return Err("This Jupyter notebook does not specify any notebook cells.".to_owned());
    }
    Ok(cells)
}

/// `newJupyterCell()`: a row with the label and the content, the content's
/// cell with `classes`.
fn row(label: Option<&str>, content: &str, classes: Option<&str>) -> String {
    let class = classes
        .map(|classes| format!(" class=\"{}\"", escape(classes)))
        .unwrap_or_default();
    format!(
        "<tr><td class=\"jupyter-label\">{}</td><td{class}>{content}</td></tr>",
        escape(label.unwrap_or_default())
    )
}

/// The cell's fields: PHP's `renderJupyterCell()` takes an array.
fn fields(cell: &Value) -> Result<&Map<String, Value>, Unsupported> {
    cell.as_object()
        .ok_or(Unsupported("notebook cells which aren't objects"))
}

/// `idx($cell, 'cell_type')`, which PHP compares loosely with strings.
fn cell_type(cell: &Map<String, Value>) -> Result<Option<&str>, Unsupported> {
    match cell.get("cell_type") {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(kind)) => Ok(Some(kind)),
        Some(_) => Err(Unsupported("cell types which aren't strings")),
    }
}

/// `renderJupyterCellContent()` of a whole cell: its label and content.
fn cell_content(engine: &Engine, cell: &Value) -> Result<(Option<String>, String), Unsupported> {
    let cell = fields(cell)?;
    match cell_type(cell)? {
        Some("markdown") => {
            let lines = highlight_lines(engine, &read_string_list(cell, "source")?, Some("txt"))?;
            Ok((
                None,
                format!(
                    "<div class=\"jupyter-cell-markdown\">{}</div>",
                    lines.concat()
                ),
            ))
        }
        Some("code") => {
            let label = cell_label(cell)?;
            let lines = highlight_lines(engine, &read_string_list(cell, "source")?, None)?;
            let mut content = format!(
                "<div class=\"jupyter-cell-code jupyter-cell-code-block PhabricatorMonospaced \
                 remarkup-code\">{}</div>",
                lines.concat()
            );
            if let Some(Value::Array(outputs)) = cell.get("outputs") {
                for output in outputs {
                    content.push_str(&output_view(output)?);
                }
            } else if matches!(cell.get("outputs"), Some(Value::Object(_))) {
                return Err(Unsupported("outputs which aren't a list"));
            }
            Ok((label, content))
        }
        // `PhutilJSON::encodeFormatted()` of the cell.
        _ => Err(Unsupported("raw notebook cells")),
    }
}

/// `newCellLabel()`: "In [<n>]:" when the cell ran.
fn cell_label(cell: &Map<String, Value>) -> Result<Option<String>, Unsupported> {
    let count = match cell.get("execution_count") {
        None | Some(Value::Null | Value::Bool(false)) => return Ok(None),
        Some(Value::Number(number)) if number.is_i64() || number.is_u64() => {
            if number.as_i64() == Some(0) {
                return Ok(None);
            }
            number.to_string()
        }
        Some(Value::String(text)) => {
            if text.is_empty() || text == "0" {
                return Ok(None);
            }
            text.clone()
        }
        Some(_) => return Err(Unsupported("execution counts Rust doesn't cast like PHP")),
    };
    Ok(Some(format!("In [{count}]:")))
}

/// `readStringList()`: a list of strings, a string, or nothing.
fn read_string_list(source: &Map<String, Value>, key: &str) -> Result<Vec<String>, Unsupported> {
    match source.get(key) {
        Some(Value::Array(list)) => list
            .iter()
            .map(|item| match item {
                Value::String(text) => Ok(text.clone()),
                _ => Err(Unsupported("notebook strings which aren't strings")),
            })
            .collect(),
        Some(Value::Object(_)) => Err(Unsupported("notebook strings which are objects")),
        Some(Value::String(text)) => Ok(vec![text.clone()]),
        _ => Ok(Vec::new()),
    }
}

/// `readString()`: the list, joined.
fn read_string(source: &Map<String, Value>, key: &str) -> Result<String, Unsupported> {
    Ok(read_string_list(source, key)?.concat())
}

/// `highlightLines()`: the lines highlighted as `language`, or as Python
/// or the language of a first `%%<language>` line (which shows as a tag
/// before them), split into lines of HTML.
pub(crate) fn highlight_lines(
    engine: &Engine,
    lines: &[String],
    language: Option<&str>,
) -> Result<Vec<String>, Unsupported> {
    let mut lines = lines;
    let mut restore = None;
    let language = match language {
        Some(language) => language.to_owned(),
        None => match lines.first().and_then(|head| magic(head)) {
            Some(magic) => {
                restore = Some(&lines[0]);
                lines = &lines[1..];
                magic
            }
            None => "py".to_owned(),
        },
    };
    let content = engine
        .highlight_source(Some(language.as_bytes()), lines.concat().as_bytes())
        .map_err(|unsupported| Unsupported(unsupported.0))?;
    let mut content = crate::phui::source::split_lines(&content);
    if let Some(restore) = restore {
        content.insert(
            0,
            format!("<span class=\"language-tag\">{}</span>", escape(restore)),
        );
    }
    Ok(content)
}

/// `preg_match('/^%%(.*)$/', $head)`: the language of a magic line (`$`
/// matches before a final newline, `.` no newline).
fn magic(head: &str) -> Option<String> {
    let rest = head.strip_prefix("%%")?;
    let rest = rest.strip_suffix('\n').unwrap_or(rest);
    (!rest.contains('\n')).then(|| rest.to_owned())
}

/// `newOutput()`.
fn output_view(output: &Value) -> Result<String, Unsupported> {
    let output = output
        .as_object()
        .ok_or(Unsupported("notebook outputs which aren't objects"))?;
    let mut classes = vec!["jupyter-output", "PhabricatorMonospaced"];
    match output.get("name") {
        None | Some(Value::Null) => {}
        Some(Value::String(name)) => {
            if name == "stderr" {
                classes.push("jupyter-output-stderr");
            }
        }
        Some(_) => return Err(Unsupported("output names which aren't strings")),
    }
    let output_type = match output.get("output_type") {
        None | Some(Value::Null) => None,
        Some(Value::String(kind)) => Some(kind.as_str()),
        Some(_) => return Err(Unsupported("output types which aren't strings")),
    };
    let content = match output_type {
        Some("execute_result" | "display_data") => {
            // Without data, `$content` is never set: PHP warns.
            let Some(Value::Object(data)) = output.get("data") else {
                return Err(Unsupported("outputs without data"));
            };
            // `isset()`: present and not null.
            let set = |key: &str| data.get(key).filter(|value| !value.is_null());
            let image = ["image/png", "image/jpeg", "image/jpg", "image/gif"]
                .into_iter()
                .find(|format| set(format).is_some());
            if let Some(format) = image {
                let raw = read_string(data, format)?;
                format!(
                    "<img src=\"{}\" />",
                    escape(&format!("data:{format};base64,{raw}"))
                )
            } else if let Some(html) = set("text/html") {
                classes.push("jupyter-output-html");
                escaped(html)?
            } else if let Some(script) = set("application/javascript") {
                classes.push("jupyter-output-html");
                escaped(script)?
            } else if let Some(text) = set("text/plain") {
                escaped(text)?
            } else {
                return Err(Unsupported("outputs without data"));
            }
        }
        _ => escape(&read_string(output, "text")?),
    };
    Ok(format!(
        "<div class=\"{}\">{content}</div>",
        escape(&classes.join(" "))
    ))
}

/// A value as `phutil_tag()` escapes it as a child: strings escaped, lists
/// one after the other.
fn escaped(value: &Value) -> Result<String, Unsupported> {
    Ok(match value {
        Value::Null | Value::Bool(false) => String::new(),
        Value::Bool(true) => "1".to_owned(),
        Value::String(text) => escape(text),
        Value::Number(number) if number.is_i64() || number.is_u64() => number.to_string(),
        Value::Array(items) => items
            .iter()
            .map(escaped)
            .collect::<Result<Vec<_>, _>>()?
            .concat(),
        Value::Object(items) => items
            .values()
            .map(escaped)
            .collect::<Result<Vec<_>, _>>()?
            .concat(),
        Value::Number(_) => return Err(Unsupported("floats in notebook outputs")),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn plain() -> Engine {
        Engine::new(None, &[]).unwrap()
    }

    #[test]
    fn notebooks_render_their_cells() {
        let notebook = br##"{"nbformat": 4, "cells": [
            {"cell_type": "markdown", "source": ["# A <b>\n", "\n", "text"]},
            {"cell_type": "code", "execution_count": 3, "source": ["%%bash\n", "ls\n"],
             "outputs": [{"output_type": "stream", "name": "stderr", "text": ["x<\n"]},
                         {"output_type": "display_data", "data": {"text/html": ["<i>", "y"]}},
                         {"output_type": "execute_result", "data": {"image/png": "AAA"}}]}
        ]}"##;
        assert_eq!(
            document(&plain(), notebook).unwrap(),
            "<div class=\"document-engine-jupyter\"><table class=\"jupyter-notebook\"><tr>\
             <td class=\"jupyter-label\"></td><td><div class=\"jupyter-cell-markdown\"># A \
             &lt;b&gt;\n\ntext</div></td></tr><tr><td class=\"jupyter-label\">In [3]:</td><td>\
             <div class=\"jupyter-cell-code jupyter-cell-code-block PhabricatorMonospaced \
             remarkup-code\"><span class=\"language-tag\">%%bash\n</span>ls\n</div><div \
             class=\"jupyter-output PhabricatorMonospaced jupyter-output-stderr\">x&lt;\n</div>\
             <div class=\"jupyter-output PhabricatorMonospaced jupyter-output-html\">&lt;i&gt;y\
             </div><div class=\"jupyter-output PhabricatorMonospaced\"><img \
             src=\"data:image/png;base64,AAA\" /></div></td></tr></table></div>"
        );
    }

    #[test]
    fn invalid_notebooks_explain_why() {
        let render = |data: &[u8]| document(&plain(), data).unwrap();
        assert!(render(b"[1]").contains("lacks a valid &quot;nbformat&quot; field"));
        assert!(render(br#"{"nbformat": 3}"#).contains("(found version 3, expected version 4)"));
        assert!(render(br#"{"nbformat": 4.0}"#).contains("lacks a valid"));
        assert!(render(br#"{"nbformat": 4}"#).contains("does not specify a list of"));
        assert!(render(br#"{"nbformat": 4, "cells": []}"#).contains("any notebook cells"));
        assert_eq!(
            document(
                &plain(),
                br#"{"nbformat": 4, "cells": [{"cell_type": "raw"}]}"#
            ),
            Err(Unsupported("raw notebook cells"))
        );
    }

    #[test]
    fn magic_lines_name_a_language() {
        assert_eq!(magic("%%bash\n"), Some("bash".to_owned()));
        assert_eq!(magic("%%\n"), Some(String::new()));
        assert_eq!(magic("%%a\nb"), None);
        assert_eq!(magic("% x"), None);
    }
}
