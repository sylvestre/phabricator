//! The query compiler, the stemmer and the ngrams of query terms against
//! what PHP makes of the same queries and words
//! (`tests/oracle/compiler.json` and `tests/oracle/stems.tsv.gz`, written
//! by `tests/oracle/compiler.php` in the PHP container).

use std::io::Read;

use phab_app_search::compiler::{self, Error};
use phab_app_search::{fulltext, text};
use serde_json::Value;

fn oracle_path(name: &str) -> String {
    format!("{}/tests/oracle/{name}", env!("CARGO_MANIFEST_DIR"))
}

fn strings(value: &Value) -> Vec<String> {
    value
        .as_array()
        .unwrap()
        .iter()
        .map(|item| item.as_str().unwrap().to_owned())
        .collect()
}

#[test]
fn stems_tokens_like_php() {
    let file = std::fs::File::open(oracle_path("stems.tsv.gz")).unwrap();
    let mut tsv = String::new();
    flate2::read::GzDecoder::new(file)
        .read_to_string(&mut tsv)
        .unwrap();
    let (mut checked, mut declined) = (0, 0);
    for line in tsv.lines() {
        let (word, stem) = line.split_once('\t').unwrap();
        match text::stem_token(word) {
            Ok(rust) => {
                assert_eq!(rust, stem, "{word:?}");
                checked += 1;
            }
            // Case folding beyond ASCII, which Rust leaves to PHP.
            Err(_) => declined += 1,
        }
    }
    assert!(checked > 400_000, "{checked} words checked");
    assert!(declined < 5_000, "{declined} words declined");
}

#[test]
fn compiles_queries_like_php() {
    let oracle: Value =
        serde_json::from_str(&std::fs::read_to_string(oracle_path("compiler.json")).unwrap())
            .unwrap();
    let mut declined = 0;
    for case in oracle.as_array().unwrap() {
        let query = case["query"].as_str().unwrap();
        let functions = case["functions"].as_bool().unwrap();
        let context = format!("{query:?} (functions: {functions})");
        let tokens = match compiler::new_tokens(query, functions) {
            Ok(tokens) => tokens,
            Err(Error::Syntax(error)) => {
                assert_eq!(Some(error.0.as_str()), case["error"].as_str(), "{context}");
                continue;
            }
            Err(Error::Unsupported(_)) => {
                declined += 1;
                continue;
            }
        };
        assert!(
            case.get("error").is_none(),
            "{context}: {:?}",
            case["error"]
        );
        let expected = case["tokens"].as_array().unwrap();
        assert_eq!(tokens.len(), expected.len(), "{context}");
        for (token, expected) in tokens.iter().zip(expected) {
            assert_eq!(token.operator.as_str(), expected["operator"], "{context}");
            assert_eq!(token.quoted, expected["quoted"], "{context}");
            assert_eq!(
                token.value.as_deref(),
                expected["value"].as_str(),
                "{context}"
            );
            assert_eq!(
                token.function.as_deref(),
                expected["function"].as_str(),
                "{context}"
            );
            if functions {
                let function = token.function.as_deref().unwrap_or("all");
                match fulltext::function_field(function) {
                    Ok(key) => assert_eq!(key, expected["field"], "{context}"),
                    Err(error) => {
                        assert_eq!(error.0, expected["field_error"], "{context}");
                    }
                }
            }
            let Some(value) = token.value.as_deref() else {
                continue;
            };
            let Ok(terms) = text::terms_corpus(value) else {
                declined += 1;
                continue;
            };
            assert_eq!(terms, expected["terms"], "{context}");
            let (Ok(stem), Ok(term_ngrams), Ok(substring_ngrams)) = (
                text::stem_token(value),
                text::term_ngrams(&terms),
                text::substring_ngrams(value),
            ) else {
                declined += 1;
                continue;
            };
            assert_eq!(stem, expected["stem"], "{context}");
            assert_eq!(
                text::terms_corpus(&stem).unwrap(),
                expected["stem_terms"],
                "{context}"
            );
            assert_eq!(term_ngrams, strings(&expected["term_ngrams"]), "{context}");
            let stem_ngrams =
                text::term_ngrams(&text::stem_token(terms.trim_matches(' ')).unwrap()).unwrap();
            assert_eq!(stem_ngrams, strings(&expected["stem_ngrams"]), "{context}");
            assert_eq!(
                substring_ngrams,
                strings(&expected["substring_ngrams"]),
                "{context}"
            );
        }
    }
    // Queries with uppercase letters beyond ASCII.
    assert!(declined < 600, "{declined} declined");
}
