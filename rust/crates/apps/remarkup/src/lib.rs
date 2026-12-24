//! `remarkup.process` (`RemarkupProcessConduitAPIMethod`): texts rendered
//! as HTML by the remarkup engine of a context, for the caller.
//!
//! The texts render as the pages of the Phabricator style render a
//! one-off without the markup cache (`phab_web::remarkup::render_conduit`):
//! libphutil's rules as PHP's (its test corpus and random documents are
//! checked against PHP), Phabricator's as PHP's `PHUITagView`s and icons
//! with the references the viewer can see resolved, code blocks
//! highlighted by the configuration's engine, and the metadata IDs of
//! their views numbered by the call's one static response (`0_0`, `0_1`,
//! … across the texts). Left to PHP: references to applications whose
//! rules are not ported (builds, events, dashboard panels) and handles of
//! objects the pages don't resolve, what the pages leave to PHP (objects
//! other than revisions, files and images, mentions PHP marks), code
//! blocks of a custom highlighter engine, and values of unusual types.

use phab_conduit::{ApiRequest, Method, MethodError, MethodFuture, Registry};
use phab_core::{Config, Phid, PhidType};
use phab_db::Database;
use phab_remarkup::preg::{self, Pattern};
use phab_remarkup::{Engine, Mode};
use phab_web::{PageError, WebState};
use serde_json::{Value, json};

/// `getEngineContexts()`: the engine of each context.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum EngineContext {
    /// `newDifferentialMarkupEngine()`.
    Differential,
    /// `newFeedMarkupEngine()`: no embedded `YouTube` videos.
    Feed,
    /// `newDiffusionMarkupEngine()`: headers get anchors.
    Diffusion,
}

impl EngineContext {
    /// `idx($this->getEngineContexts(), $context)`.
    fn parse(value: Option<&Value>) -> Result<Self, MethodError> {
        let invalid = || MethodError::Conduit {
            // Not one of the method's error types: "Unknown Error".
            code: "ERR-INVALID_ENGINE".to_owned(),
            info: None,
        };
        match value {
            Some(Value::String(context)) => match context.as_str() {
                "differential" => Ok(Self::Differential),
                "feed" => Ok(Self::Feed),
                "diffusion" => Ok(Self::Diffusion),
                _ => Err(invalid()),
            },
            None | Some(Value::Null | Value::Bool(_)) => Err(invalid()),
            Some(Value::Number(number)) if !number.is_f64() => Err(invalid()),
            Some(_) => Err(MethodError::Unsupported("a context which is not a string")),
        }
    }

    /// The engine options of the context, from the configuration.
    fn config(self, config: &Config) -> phab_remarkup::Config {
        let mut options = phab_app_differential::markup::engine_config(config);
        match self {
            Self::Differential => {}
            Self::Feed => options.youtube = false,
            Self::Diffusion => options.generate_toc = true,
        }
        options
    }
}

/// The `contents`: `foreach` takes the values of a list or a dictionary.
fn contents(value: Option<&Value>) -> Result<Vec<String>, MethodError> {
    let values: Vec<&Value> = match value {
        Some(Value::Array(list)) => list.iter().collect(),
        Some(Value::Object(map)) => map.values().collect(),
        _ => return Err(MethodError::Unsupported("contents which are not a list")),
    };
    values
        .into_iter()
        .map(|value| value.as_str().map(str::to_owned))
        .collect::<Option<_>>()
        .ok_or(MethodError::Unsupported("contents which are not strings"))
}

/// The PHID types whose `{PHID-...}` handles the pages resolve.
const HANDLE_TYPES: &[PhidType] = &[
    PhidType::REVISION,
    PhidType::PROJECT,
    PhidType::USER,
    PhidType::REPOSITORY,
    PhidType::FILE,
];

/// Something like a reference to a build (`B1`), an event (`E1`) or a
/// dashboard panel (`W1`), whose rules are not ported: the Rust engine
/// leaves them as written, PHP may link them. Credentials (`K1`) went with
/// Passphrase (Bug 2077950): both leave them as written.
static UNPORTED_OBJECTS: Pattern = Pattern::new(r"(?<![A-Za-z0-9])[BEW][1-9]");

/// Whether the pages' engine resolves every reference of `text` PHP
/// would.
fn resolves_like_php(engine: &Engine, text: &str) -> bool {
    if preg::is_match(&UNPORTED_OBJECTS, text.as_bytes()) {
        return false;
    }
    let prepared = engine.prepare(text.as_bytes(), Mode::Html);
    prepared
        .handle_phids()
        .into_iter()
        .all(|phid| HANDLE_TYPES.contains(&Phid::new(phid).phid_type()))
}

/// What the pages' remarkup needs, for one call.
struct State {
    database: Database,
    config: Config,
    now: i64,
    engine: Engine,
}

impl WebState for State {
    fn database(&self) -> &Database {
        &self.database
    }

    fn config(&self) -> &Config {
        &self.config
    }

    fn now(&self) -> i64 {
        self.now
    }

    fn remarkup(&self) -> &Engine {
        &self.engine
    }

    fn php(&self) -> Option<&phab_web::php::PhpConduit> {
        None
    }
}

fn page_error(error: PageError) -> MethodError {
    match error {
        PageError::Fallback(reason) => MethodError::Unsupported(reason),
        other => MethodError::internal(format!("{other:?}")),
    }
}

/// `remarkup.process`.
pub struct RemarkupProcess;

impl Method for RemarkupProcess {
    fn name(&self) -> &'static str {
        "remarkup.process"
    }

    fn params(&self) -> &'static [&'static str] {
        &["context", "contents"]
    }

    fn application(&self) -> Option<phab_conduit::Application> {
        None
    }

    fn error_types(&self) -> &'static [(&'static str, &'static str)] {
        &[
            ("ERR-NO-CONTENT", "Content may not be empty."),
            ("ERR-INVALID-ENGINE", "Invalid markup engine."),
        ]
    }

    fn execute<'a>(&'a self, request: &'a ApiRequest<'a>) -> MethodFuture<'a> {
        Box::pin(async move {
            let engine_context = EngineContext::parse(request.value("context"))?;
            let texts = contents(request.value("contents"))?;
            if texts.is_empty() {
                return Ok(json!([]));
            }
            let config = &request.context.config;
            let options = engine_context.config(config);
            let engine = phab_remarkup::phabricator::engine(options.clone());
            if !texts.iter().all(|text| resolves_like_php(&engine, text)) {
                return Err(MethodError::Unsupported(
                    "references the pages don't resolve",
                ));
            }
            let state = State {
                database: request.context.database.clone(),
                config: config.clone(),
                now: request.now,
                engine,
            };
            let refs: Vec<&str> = texts.iter().map(String::as_str).collect();
            let rendered =
                phab_web::remarkup::render_conduit(&state, &request.viewer, &refs, options)
                    .await
                    .map_err(page_error)?;
            let results: Vec<Value> = rendered
                .into_iter()
                .map(|html| json!({"content": html}))
                .collect();
            Ok(Value::Array(results))
        })
    }
}

/// Registers the Remarkup methods.
pub fn register(registry: &mut Registry) {
    registry.register(RemarkupProcess);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn contexts() {
        assert_eq!(
            EngineContext::parse(Some(&json!("feed"))),
            Ok(EngineContext::Feed)
        );
        for context in [None, Some(json!("nope")), Some(json!(1)), Some(json!(true))] {
            assert_eq!(
                EngineContext::parse(context.as_ref()),
                Err(MethodError::Conduit {
                    code: "ERR-INVALID_ENGINE".to_owned(),
                    info: None
                })
            );
        }
        assert!(matches!(
            EngineContext::parse(Some(&json!(["feed"]))),
            Err(MethodError::Unsupported(_))
        ));
    }

    #[test]
    fn reads_contents() {
        assert_eq!(
            contents(Some(&json!({"a": "x", "b": "y"}))),
            Ok(vec!["x".to_owned(), "y".to_owned()])
        );
        assert!(contents(Some(&json!(["x", 1]))).is_err());
        assert!(contents(None).is_err());
    }

    #[test]
    fn unported_objects() {
        for text in ["see B12", "{W3}", "https://phab.test/E1"] {
            assert!(preg::is_match(&UNPORTED_OBJECTS, text.as_bytes()), "{text}");
        }
        for text in ["AB12", "B0", "web", "K1"] {
            assert!(
                !preg::is_match(&UNPORTED_OBJECTS, text.as_bytes()),
                "{text}"
            );
        }
    }
}
