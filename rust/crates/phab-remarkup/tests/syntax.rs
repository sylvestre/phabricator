//! The syntax highlighting engine against PHP's: `data/syntax_input.json`,
//! highlighted by `oracle/syntax.php` in the PHP container
//! (`data/syntax_expected.json`).
//!
//! The cases PHP sends to Pygments need the PHP image's `pygmentize`
//! (Pygments 2.19.2): set `PHAB_TEST_PYGMENTS_COMMAND` to run them, for
//! instance to `docker exec -i phabricator-phabricator-1 pygmentize`, or
//! to the Rust image's. Without it, only the others run.

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use phab_remarkup::Markup;
use phab_remarkup::syntax::{Engine, FileMapTarget, PygmentsCommand};
use serde::Deserialize;

#[derive(Deserialize)]
struct Input {
    name: String,
    filename: Option<String>,
    language: Option<String>,
    source: String,
    pygments: bool,
}

#[derive(Deserialize)]
struct Expected {
    name: String,
    language: Option<String>,
    safe: bool,
    html: String,
}

fn engine(pygments: Option<PygmentsCommand>) -> Engine {
    let map = ["arcconfig", "arclint", "divinerconfig"]
        .map(|name| {
            (
                format!(r"@\.{name}$@"),
                FileMapTarget::Language("json".to_owned()),
            )
        })
        .to_vec();
    Engine::new(pygments, &map).unwrap()
}

#[test]
fn highlighting_matches_php() {
    let inputs: Vec<Input> = serde_json::from_str(include_str!("data/syntax_input.json")).unwrap();
    let expected: Vec<Expected> =
        serde_json::from_str(include_str!("data/syntax_expected.json")).unwrap();
    assert_eq!(inputs.len(), expected.len());
    let command = std::env::var("PHAB_TEST_PYGMENTS_COMMAND")
        .ok()
        .and_then(|command| PygmentsCommand::parse(&command));
    let without = engine(None);
    let with = command.clone().map(|command| engine(Some(command)));
    let mut compared = 0;
    for (input, expected) in inputs.iter().zip(&expected) {
        assert_eq!(input.name, expected.name);
        let source = STANDARD.decode(&input.source).unwrap();
        let html = STANDARD.decode(&expected.html).unwrap();
        let language = match &input.filename {
            Some(filename) => without.language_from_filename(filename.as_bytes()),
            None => input
                .language
                .as_ref()
                .map(|language| language.as_bytes().to_vec()),
        };
        assert_eq!(
            language.as_deref(),
            expected.language.as_ref().map(String::as_bytes),
            "{}",
            input.name
        );
        let engine = if input.pygments {
            // Without Pygments, the cases where PHP's output isn't the
            // fallback's can't be checked.
            match &with {
                Some(engine) => engine,
                None if without
                    .highlight_source(language.as_deref(), &source)
                    .unwrap()
                    == Markup::html(html.clone()) =>
                {
                    &without
                }
                None => continue,
            }
        } else {
            &without
        };
        let got = engine
            .highlight_source(language.as_deref(), &source)
            .unwrap();
        assert_eq!(
            String::from_utf8_lossy(got.as_bytes()),
            String::from_utf8_lossy(&html),
            "{}",
            input.name
        );
        assert_eq!(
            matches!(got, Markup::Html(_)),
            expected.safe,
            "{}",
            input.name
        );
        compared += 1;
    }
    let skipped = inputs.len() - compared;
    assert!(command.is_some() || skipped > 0);
    if command.is_some() {
        assert_eq!(skipped, 0);
    }
}
