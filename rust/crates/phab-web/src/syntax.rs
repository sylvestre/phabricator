//! `PhabricatorSyntaxHighlighter::newEngine()`: the syntax highlighting
//! engine of the configuration (`pygments.enabled`, `syntax.filemap`),
//! running the `pygmentize` of `PHAB_PYGMENTS_COMMAND`
//! ([`phab_remarkup::syntax`]).

use std::sync::OnceLock;

use phab_core::Config;
use phab_remarkup::syntax::{Engine, FileMapTarget, PygmentsCommand};
use serde_json::Value;

use crate::error::PageError;

/// The engine PHP's `syntax-highlighter.engine` defaults to.
const DEFAULT_ENGINE: &str = "PhutilDefaultSyntaxHighlighterEngine";

/// `PHAB_PYGMENTS_COMMAND`, read once.
fn command() -> PygmentsCommand {
    static COMMAND: OnceLock<PygmentsCommand> = OnceLock::new();
    COMMAND.get_or_init(PygmentsCommand::from_env).clone()
}

/// Whether PHP's `is_numeric()` may hold for `text`: then it names a
/// group, which only a plain integer does as Rust reads it.
fn looks_numeric(text: &str) -> bool {
    text.bytes().any(|byte| byte.is_ascii_digit())
        && text
            .bytes()
            .all(|byte| b" \t\n\r\x0b\x0c+-.0123456789eE".contains(&byte))
}

/// `syntax.filemap`: its patterns and what they map to, in their order.
fn filename_map(config: &Config) -> Result<Vec<(String, FileMapTarget)>, PageError> {
    let unusual = || PageError::Fallback("an unusual syntax.filemap");
    let map = match config.value("syntax.filemap") {
        None | Some(Value::Null) => return Ok(Vec::new()),
        Some(Value::Array(list)) if list.is_empty() => return Ok(Vec::new()),
        Some(Value::Object(map)) => map,
        Some(_) => return Err(unusual()),
    };
    map.iter()
        .map(|(regex, target)| {
            // `is_numeric($lang)`: a group of the match.
            let target = match target {
                Value::Number(number) => number
                    .as_u64()
                    .and_then(|index| usize::try_from(index).ok())
                    .map(FileMapTarget::Group)
                    .ok_or_else(unusual)?,
                Value::String(text) if looks_numeric(text) => text
                    .parse::<usize>()
                    .ok()
                    .filter(|index| index.to_string() == *text)
                    .map(FileMapTarget::Group)
                    .ok_or_else(unusual)?,
                Value::String(language) => FileMapTarget::Language(language.clone()),
                _ => return Err(unusual()),
            };
            Ok((regex.clone(), target))
        })
        .collect()
}

/// The engine, as PHP sets it up from the configuration. Custom engines
/// and file maps Rust can't read go to PHP.
pub(crate) fn engine(config: &Config) -> Result<Engine, PageError> {
    match config.value("syntax-highlighter.engine") {
        None | Some(Value::Null) => {}
        Some(Value::String(engine)) if engine == DEFAULT_ENGINE => {}
        Some(_) => return Err(PageError::Fallback("custom syntax highlighting engines")),
    }
    let pygments = config.truthy("pygments.enabled").then(command);
    Engine::new(pygments, &filename_map(config)?)
        .map_err(|unsupported| PageError::Fallback(unsupported.0))
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn config(values: Value) -> Config {
        let mut config = Config::default();
        let Value::Object(values) = values else {
            unreachable!()
        };
        config.push_layer("test", values);
        config
    }

    #[test]
    fn file_maps_are_read_like_php() {
        let engine = engine(&config(json!({
            "syntax.filemap": {"@\\.xyz$@": "php", "@^(make)file$@": 1, "@\\.q$@": "1"},
        })))
        .unwrap();
        assert_eq!(engine.language_from_filename(b"a.xyz").unwrap(), b"php");
        assert_eq!(engine.language_from_filename(b"makefile").unwrap(), b"make");
        assert_eq!(engine.language_from_filename(b"a.q"), None);
        assert_eq!(engine.language_from_filename(b"a.rs").unwrap(), b"rs");
    }

    #[test]
    fn unusual_configurations_go_to_php() {
        assert!(engine(&config(json!({"syntax.filemap": {"@x@": 1.5}}))).is_err());
        assert!(engine(&config(json!({"syntax.filemap": {"nodelimiter": "php"}}))).is_err());
        assert!(engine(&config(json!({"syntax-highlighter.engine": "MyEngine"}))).is_err());
        assert!(engine(&Config::default()).is_ok());
    }
}
