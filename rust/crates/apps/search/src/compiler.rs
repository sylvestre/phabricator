//! `PhutilSearchQueryCompiler::newTokens()`: the tokens of a fulltext
//! query, with the functions (`title:`) and operators (`-`, `~`, `=`, `+`)
//! of the Ferret engine, as `PhabricatorFerretSearchEngineExtension` and
//! `PhabricatorSearchApplicationSearchEngine` compile them.
//!
//! What PHP rejects with a `PhutilSearchQueryCompilerSyntaxException` is a
//! [`SyntaxError`] with PHP's message; callers leave those queries to PHP,
//! which shows the message.

use crate::text::{self, Unsupported};

/// `PhutilSearchQueryCompiler::OPERATOR_*`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Operator {
    /// `not`: `-term`.
    Not,
    /// `and`: a plain term, or `+term`.
    And,
    /// `sub`: `~term`, CJK terms and terms starting with `_`.
    Substring,
    /// `exact`: `=term`.
    Exact,
    /// `absent`: `field:-`.
    Absent,
    /// `present`: `field:~`.
    Present,
}

impl Operator {
    /// The constant's value.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Not => "not",
            Self::And => "and",
            Self::Substring => "sub",
            Self::Exact => "exact",
            Self::Absent => "absent",
            Self::Present => "present",
        }
    }
}

/// `PhutilSearchQueryToken`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Token {
    /// `getOperator()`.
    pub operator: Operator,
    /// `isQuoted()`.
    pub quoted: bool,
    /// `getValue()`: `None` for the absent and present operators.
    pub value: Option<String>,
    /// `getFunction()`, when functions are enabled.
    pub function: Option<String>,
    /// The token as the user typed it, for messages.
    pub raw: String,
}

impl Token {
    /// `getValue()` as PHP's string functions read it (`null` is `""`).
    pub fn value_str(&self) -> &str {
        self.value.as_deref().unwrap_or("")
    }
}

/// Why the compiler rejected a query: PHP's message.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{0}")]
pub struct SyntaxError(pub String);

/// What [`new_tokens`] can't do.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum Error {
    /// `PhutilSearchQueryCompilerSyntaxException`.
    #[error(transparent)]
    Syntax(#[from] SyntaxError),
    /// Text Rust can't treat as PHP does.
    #[error("{}", .0.0)]
    Unsupported(Unsupported),
}

impl From<Unsupported> for Error {
    fn from(error: Unsupported) -> Self {
        Self::Unsupported(error)
    }
}

/// A token as the scanner collects it.
struct RawToken {
    operator: Vec<char>,
    quoted: bool,
    value: Vec<char>,
    function: Option<String>,
}

/// `preg_match('/^\s\z/u', $character)`.
fn is_space(character: char) -> Result<bool, Unsupported> {
    text::is_unicode_space(character)
}

/// `PhutilNumber`'s rendering of a byte count: groups of three digits.
fn php_number(number: usize) -> String {
    let digits = number.to_string();
    let mut grouped = String::new();
    for (index, digit) in digits.chars().enumerate() {
        if index > 0 && (digits.len() - index).is_multiple_of(3) {
            grouped.push(',');
        }
        grouped.push(digit);
    }
    grouped
}

/// `phutil_utf8_is_cjk()`.
pub fn is_cjk(value: &str) -> bool {
    value.chars().any(|character| {
        matches!(
            u32::from(character),
            0x4e00..=0x9fff
                | 0x3400..=0x4dbf
                | 0x20000..=0x2a6df
                | 0x2a700..=0x2b73f
                | 0x2b740..=0x2b81f
                | 0x2b820..=0x2ceaf
                | 0x2ceb0..=0x2ebef
                | 0xf900..=0xfaff
        )
    })
}

/// `getDisplayToken()`.
fn display_token(token: &RawToken) -> String {
    let mut display = String::new();
    if let Some(function) = &token.function {
        display.push_str(function);
        display.push(':');
    }
    display.extend(token.operator.iter());
    if token.quoted {
        display.push('"');
    }
    display.extend(token.value.iter());
    if token.quoted {
        display.push('"');
    }
    display
}

/// Where the function name starting at `start` ends (its colon), if
/// letters and hyphens followed by a colon start there.
fn function_end(query: &[char], start: usize) -> Option<usize> {
    let end = query[start..]
        .iter()
        .position(|character| !(character.is_ascii_alphabetic() || *character == '-'))
        .map(|offset| start + offset)?;
    (query[end] == ':').then_some(end)
}

/// The state of the scanner of `tokenizeQuery()`.
#[derive(PartialEq, Eq)]
enum Mode {
    Scan,
    Function,
    Operator,
    Quote,
    Token,
}

/// The scanner of `tokenizeQuery()`.
fn scan(query: &[char], enable_functions: bool) -> Result<Vec<RawToken>, Error> {
    let is_operator = |character: char| {
        if enable_functions {
            matches!(character, '~' | '=' | '+' | '-')
        } else {
            matches!(character, '+' | '-')
        }
    };

    let length = query.len();
    let mut mode = Mode::Scan;
    let mut current_operator: Vec<char> = Vec::new();
    let mut current_token: Vec<char> = Vec::new();
    let mut current_function: Option<String> = None;
    let mut is_quoted = false;
    let mut tokens = Vec::new();

    let mut ii = 0;
    while ii < length {
        let character = query[ii];

        if mode == Mode::Scan {
            if is_space(character)? {
                ii += 1;
                continue;
            }
            mode = Mode::Function;
        }

        if mode == Mode::Function {
            mode = Mode::Operator;
            if enable_functions && let Some(jj) = function_end(query, ii) {
                let function: String = query[ii..jj].iter().collect();
                current_function = (!function.is_empty()).then_some(function);
                ii = jj + 1;
                continue;
            }
        }

        if mode == Mode::Operator {
            if current_operator.is_empty() && is_space(character)? {
                ii += 1;
                continue;
            }
            if is_operator(character) {
                current_operator.push(character);
                ii += 1;
                continue;
            }
            mode = Mode::Quote;
        }

        if mode == Mode::Quote {
            if character == '"' {
                is_quoted = true;
                mode = Mode::Token;
                ii += 1;
                continue;
            }
            mode = Mode::Token;
        }

        if mode == Mode::Token {
            let mut capture = false;
            let was_quoted = is_quoted;
            if is_quoted {
                if character == '"' {
                    capture = true;
                    mode = Mode::Scan;
                    is_quoted = false;
                }
            } else {
                if is_space(character)? {
                    capture = true;
                    mode = Mode::Scan;
                }
                if character == '"' {
                    capture = true;
                    mode = Mode::Token;
                    is_quoted = true;
                }
            }

            if capture {
                tokens.push(RawToken {
                    operator: std::mem::take(&mut current_operator),
                    quoted: was_quoted,
                    value: std::mem::take(&mut current_token),
                    function: current_function.take(),
                });
            } else {
                current_token.push(character);
            }
        }
        ii += 1;
    }

    if is_quoted {
        return Err(SyntaxError("Query contains unmatched double quotes.".to_owned()).into());
    }

    if current_function.is_some() || !current_operator.is_empty() || !current_token.is_empty() {
        tokens.push(RawToken {
            operator: current_operator,
            quoted: false,
            value: current_token,
            function: current_function,
        });
    }
    Ok(tokens)
}

/// `PhutilSearchQueryCompiler::newTokens()`, with `setEnableFunctions()`.
pub fn new_tokens(query: &str, enable_functions: bool) -> Result<Vec<Token>, Error> {
    const MAXIMUM_BYTES: usize = 1024;
    if query.len() > MAXIMUM_BYTES {
        return Err(SyntaxError(format!(
            "Query is too long ({} bytes, maximum is {} bytes).",
            php_number(query.len()),
            php_number(MAXIMUM_BYTES)
        ))
        .into());
    }
    let characters: Vec<char> = query.chars().collect();
    let raw_tokens = scan(&characters, enable_functions)?;

    let mut results = Vec::with_capacity(raw_tokens.len());
    let mut last_function: Option<String> = None;
    for token in &raw_tokens {
        let value: String = token.value.iter().collect();
        let operator_string: String = token.operator.iter().collect();
        let is_quoted = token.quoted;
        // Without functions, PHP's token has no "function" key at all.
        let token_function = if enable_functions {
            token.function.clone()
        } else {
            None
        };

        let mut operator = operator(&operator_string, enable_functions, is_quoted, &value)?;

        let mut result_value = Some(value);
        if result_value.as_deref() == Some("") {
            let mut require_value = is_quoted;
            match operator {
                Operator::Not if enable_functions && token_function.is_some() => {
                    operator = Operator::Absent;
                    result_value = None;
                }
                Operator::Substring if enable_functions && token_function.is_some() => {
                    operator = Operator::Present;
                    result_value = None;
                }
                _ => require_value = true,
            }
            if require_value {
                return Err(SyntaxError(format!(
                    "Query contains a token (\"{}\") with no search term. Query tokens specify \
                     text to search for.",
                    display_token(token)
                ))
                .into());
            }
        }

        let mut function = None;
        if enable_functions {
            // "title:a b c": the function sticks until another one; a quoted
            // term with its own function doesn't stick.
            function = token_function.clone().or_else(|| last_function.clone());
            let mut is_sticky = !is_quoted || token_function.is_none();
            if matches!(operator, Operator::Absent | Operator::Present) {
                is_sticky = false;
            }
            last_function = if is_sticky { function.clone() } else { None };
        }

        results.push(Token {
            operator,
            quoted: is_quoted,
            value: result_value,
            function,
            raw: display_token(token),
        });
    }

    if enable_functions {
        check_absent_and_present(&results)?;
    }
    Ok(results)
}

/// The operator of a token, from its operator characters.
fn operator(
    operator_string: &str,
    enable_functions: bool,
    is_quoted: bool,
    value: &str,
) -> Result<Operator, SyntaxError> {
    Ok(match operator_string {
        "-" => Operator::Not,
        "~" => Operator::Substring,
        "=" => Operator::Exact,
        "+" => Operator::And,
        "" => {
            let use_substring =
                enable_functions && !is_quoted && (is_cjk(value) || value.starts_with('_'));
            if use_substring {
                Operator::Substring
            } else {
                Operator::And
            }
        }
        _ => {
            return Err(SyntaxError(format!(
                "Query has an invalid sequence of operators (\"{operator_string}\")."
            )));
        }
    })
}

/// A function which must be absent can't be asserted otherwise.
fn check_absent_and_present(results: &[Token]) -> Result<(), SyntaxError> {
    let mut absent: Vec<(&str, &Token)> = Vec::new();
    let mut present: Vec<(&str, &Token)> = Vec::new();
    for result in results {
        let Some(function) = result.function.as_deref() else {
            continue;
        };
        let list = if result.operator == Operator::Absent {
            &mut absent
        } else {
            &mut present
        };
        if !list.iter().any(|(name, _)| *name == function) {
            list.push((function, result));
        }
    }
    for (function, absent_token) in &absent {
        if let Some((_, present_token)) = present.iter().find(|(name, _)| name == function) {
            return Err(SyntaxError(format!(
                "Query field must be absent (\"{}\") and present (\"{}\"). This is \
                 impossible, so the query is not valid.",
                absent_token.raw, present_token.raw
            )));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn summary(query: &str) -> Vec<(String, bool, Option<String>, Option<String>)> {
        new_tokens(query, true)
            .unwrap()
            .into_iter()
            .map(|token| {
                (
                    token.operator.as_str().to_owned(),
                    token.quoted,
                    token.value,
                    token.function,
                )
            })
            .collect()
    }

    #[test]
    fn tokenizes_functions_and_operators() {
        assert_eq!(
            summary("title:a \"b c\" -d"),
            vec![
                (
                    "and".to_owned(),
                    false,
                    Some("a".to_owned()),
                    Some("title".to_owned())
                ),
                (
                    "and".to_owned(),
                    true,
                    Some("b c".to_owned()),
                    Some("title".to_owned())
                ),
                (
                    "not".to_owned(),
                    false,
                    Some("d".to_owned()),
                    Some("title".to_owned())
                ),
            ]
        );
        assert_eq!(
            summary("body:- ~_x 東京"),
            vec![
                ("absent".to_owned(), false, None, Some("body".to_owned())),
                ("sub".to_owned(), false, Some("_x".to_owned()), None),
                ("sub".to_owned(), false, Some("東京".to_owned()), None),
            ]
        );
    }

    #[test]
    fn rejects_what_php_rejects() {
        for query in ["\"a", "--a", "-", "\"\"", "title:- title:x"] {
            assert!(
                matches!(new_tokens(query, true), Err(Error::Syntax(_))),
                "{query}"
            );
        }
        assert_eq!(
            new_tokens(&"a".repeat(1025), true),
            Err(Error::Syntax(SyntaxError(
                "Query is too long (1,025 bytes, maximum is 1,024 bytes).".to_owned()
            )))
        );
    }
}
