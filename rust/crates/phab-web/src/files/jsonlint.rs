//! `PhutilJSONParser` (Arcanist's port of `JsonLint`, `externals/jsonlint`),
//! for the messages PHP's JSON document engine shows over text it can't
//! read as JSON: `phutil_json_decode()` tries `json_decode()`, then hands
//! the text to `JsonLint`, whose exception becomes "This document is not
//! valid JSON: Parse error on line L at column C: ...".
//!
//! This is the jison parser and lexer of `JsonLintJsonParser` and
//! `JsonLintLexer`, their tables and regular expressions (run with PCRE2,
//! as PHP runs them), with `PARSE_TO_ASSOC | DETECT_KEY_CONFLICTS`. It
//! keeps of the values only what the messages need: whether a value is
//! null (`isset()` of a key), the keys (their duplicates are an error) and
//! whether the document is an object or a list. Checked against PHP's own
//! code by `tests/oracle/jsonlint.php`.

use std::collections::HashMap;

use pcre2::bytes::{Regex, RegexBuilder};

/// What `JsonLint` says of a text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Lint {
    /// `PhutilJSONParserException::getMessage()`: "Parse error on line L
    /// at column C: ...".
    Error(Vec<u8>),
    /// The text parses; `true` when it is an object or a list (an array,
    /// with `PARSE_TO_ASSOC`).
    Parsed(bool),
}

/// `PhutilReadableSerializer::printShort()` of the text, as
/// `PhutilJSONParser::parse()` names a document which is not an object or
/// a list: quoted, cut after 1024 bytes.
fn print_short(input: &[u8]) -> Vec<u8> {
    let mut quoted = Vec::with_capacity(input.len() + 2);
    quoted.push(b'\'');
    quoted.extend_from_slice(input);
    quoted.push(b'\'');
    if quoted.len() <= 1024 {
        return quoted;
    }
    let mut short = vec![b'\''];
    short.extend_from_slice(&quoted[1..1025]);
    short.extend_from_slice(b"...'");
    short
}

/// `phutil_json_decode()` of a text `json_decode()` doesn't read as an
/// array, from its fallback on: `JsonLint`'s error, or for a document which
/// parses, `PhutilJSONParser`'s own exception when it is no object or
/// list. `Err` when PCRE fails on the text (PHP's `preg_match()` would
/// return false, which `JsonLint` doesn't expect).
pub(crate) fn decode_error(input: &[u8]) -> Result<Lint, pcre2::Error> {
    Ok(match parse(input)? {
        Lint::Parsed(false) => {
            let mut message = b"Parse error on line 0 at column 0: ".to_vec();
            message.extend(print_short(input));
            message.extend_from_slice(b" is not a valid JSON object.");
            Lint::Error(message)
        }
        other => other,
    })
}

/// A cell of `JsonLintJsonParser::$table`.
#[derive(Debug, Clone, Copy)]
enum Action {
    Shift(usize),
    Reduce(usize),
    Accept,
    Goto(usize),
}
use Action::{Accept, Goto, Reduce, Shift};

/// `$table`, its rows in PHP's key order (the order of the expected
/// tokens in messages).
const TABLE: &[&[(u8, Action)]] = &[
    // 0
    &[
        (3, Goto(5)),
        (4, Shift(12)),
        (5, Goto(6)),
        (6, Shift(13)),
        (7, Goto(3)),
        (8, Shift(9)),
        (9, Goto(4)),
        (10, Shift(10)),
        (11, Shift(11)),
        (12, Goto(1)),
        (13, Goto(2)),
        (15, Goto(7)),
        (16, Goto(8)),
        (17, Shift(14)),
        (23, Shift(15)),
    ],
    // 1
    &[(1, Accept)],
    // 2
    &[(14, Shift(16))],
    // 3
    &[
        (14, Reduce(7)),
        (18, Reduce(7)),
        (22, Reduce(7)),
        (24, Reduce(7)),
    ],
    // 4
    &[
        (14, Reduce(8)),
        (18, Reduce(8)),
        (22, Reduce(8)),
        (24, Reduce(8)),
    ],
    // 5
    &[
        (14, Reduce(9)),
        (18, Reduce(9)),
        (22, Reduce(9)),
        (24, Reduce(9)),
    ],
    // 6
    &[
        (14, Reduce(10)),
        (18, Reduce(10)),
        (22, Reduce(10)),
        (24, Reduce(10)),
    ],
    // 7
    &[
        (14, Reduce(11)),
        (18, Reduce(11)),
        (22, Reduce(11)),
        (24, Reduce(11)),
    ],
    // 8
    &[
        (14, Reduce(12)),
        (18, Reduce(12)),
        (22, Reduce(12)),
        (24, Reduce(12)),
    ],
    // 9
    &[
        (14, Reduce(3)),
        (18, Reduce(3)),
        (22, Reduce(3)),
        (24, Reduce(3)),
    ],
    // 10
    &[
        (14, Reduce(4)),
        (18, Reduce(4)),
        (22, Reduce(4)),
        (24, Reduce(4)),
    ],
    // 11
    &[
        (14, Reduce(5)),
        (18, Reduce(5)),
        (22, Reduce(5)),
        (24, Reduce(5)),
    ],
    // 12
    &[
        (14, Reduce(1)),
        (18, Reduce(1)),
        (21, Reduce(1)),
        (22, Reduce(1)),
        (24, Reduce(1)),
    ],
    // 13
    &[
        (14, Reduce(2)),
        (18, Reduce(2)),
        (22, Reduce(2)),
        (24, Reduce(2)),
    ],
    // 14
    &[
        (3, Goto(20)),
        (4, Shift(12)),
        (18, Shift(17)),
        (19, Goto(18)),
        (20, Goto(19)),
    ],
    // 15
    &[
        (3, Goto(5)),
        (4, Shift(12)),
        (5, Goto(6)),
        (6, Shift(13)),
        (7, Goto(3)),
        (8, Shift(9)),
        (9, Goto(4)),
        (10, Shift(10)),
        (11, Shift(11)),
        (13, Goto(23)),
        (15, Goto(7)),
        (16, Goto(8)),
        (17, Shift(14)),
        (23, Shift(15)),
        (24, Shift(21)),
        (25, Goto(22)),
    ],
    // 16
    &[(1, Reduce(6))],
    // 17
    &[
        (14, Reduce(13)),
        (18, Reduce(13)),
        (22, Reduce(13)),
        (24, Reduce(13)),
    ],
    // 18
    &[(18, Shift(24)), (22, Shift(25))],
    // 19
    &[(18, Reduce(16)), (22, Reduce(16))],
    // 20
    &[(21, Shift(26))],
    // 21
    &[
        (14, Reduce(18)),
        (18, Reduce(18)),
        (22, Reduce(18)),
        (24, Reduce(18)),
    ],
    // 22
    &[(22, Shift(28)), (24, Shift(27))],
    // 23
    &[(22, Reduce(20)), (24, Reduce(20))],
    // 24
    &[
        (14, Reduce(14)),
        (18, Reduce(14)),
        (22, Reduce(14)),
        (24, Reduce(14)),
    ],
    // 25
    &[(3, Goto(20)), (4, Shift(12)), (20, Goto(29))],
    // 26
    &[
        (3, Goto(5)),
        (4, Shift(12)),
        (5, Goto(6)),
        (6, Shift(13)),
        (7, Goto(3)),
        (8, Shift(9)),
        (9, Goto(4)),
        (10, Shift(10)),
        (11, Shift(11)),
        (13, Goto(30)),
        (15, Goto(7)),
        (16, Goto(8)),
        (17, Shift(14)),
        (23, Shift(15)),
    ],
    // 27
    &[
        (14, Reduce(19)),
        (18, Reduce(19)),
        (22, Reduce(19)),
        (24, Reduce(19)),
    ],
    // 28
    &[
        (3, Goto(5)),
        (4, Shift(12)),
        (5, Goto(6)),
        (6, Shift(13)),
        (7, Goto(3)),
        (8, Shift(9)),
        (9, Goto(4)),
        (10, Shift(10)),
        (11, Shift(11)),
        (13, Goto(31)),
        (15, Goto(7)),
        (16, Goto(8)),
        (17, Shift(14)),
        (23, Shift(15)),
    ],
    // 29
    &[(18, Reduce(17)), (22, Reduce(17))],
    // 30
    &[(18, Reduce(15)), (22, Reduce(15))],
    // 31
    &[(22, Reduce(21)), (24, Reduce(21))],
];

/// `$productions_`: the nonterminal and the length of each production.
const PRODUCTIONS: [(usize, usize); 22] = [
    (0, 0),
    (3, 1),
    (5, 1),
    (7, 1),
    (9, 1),
    (9, 1),
    (12, 2),
    (13, 1),
    (13, 1),
    (13, 1),
    (13, 1),
    (13, 1),
    (13, 1),
    (15, 2),
    (15, 3),
    (20, 3),
    (19, 1),
    (19, 3),
    (16, 2),
    (16, 3),
    (25, 1),
    (25, 3),
];

/// `$terminals_`.
fn terminal(symbol: u8) -> Option<&'static str> {
    Some(match symbol {
        2 => "error",
        4 => "STRING",
        6 => "NUMBER",
        8 => "NULL",
        10 => "TRUE",
        11 => "FALSE",
        14 => "EOF",
        17 => "{",
        18 => "}",
        21 => ":",
        22 => ",",
        23 => "[",
        24 => "]",
        _ => return None,
    })
}

/// `$EOF` of the lexer: `$end`.
const END: u8 = 1;

/// A token of the lexer: a terminal's symbol, or `'INVALID'` (which no
/// state expects).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Token {
    Symbol(u8),
    Invalid,
}

/// `$yylloc`.
#[derive(Debug, Clone, Copy)]
struct Location {
    last_line: usize,
    last_column: usize,
}

/// `JsonLintLexer::$rules`, as PHP writes them (PCRE, bytes).
const RULES: [&str; 14] = [
    r"^\s+",
    r"^-?([0-9]|[1-9][0-9]+)(\.[0-9]+)?([eE][+-]?[0-9]+)?\b",
    r#"^"(?>\\["bfnrt/\\]|\\u[a-fA-F0-9]{4}|[^\0-\x1f\\"]++)*+""#,
    r"^\{",
    r"^\}",
    r"^\[",
    r"^\]",
    r"^,",
    r"^:",
    r"^true\b",
    r"^false\b",
    r"^null\b",
    r"^$",
    r"^.",
];

fn compile(pattern: &str, multi_line: bool) -> Result<Regex, pcre2::Error> {
    RegexBuilder::new()
        .multi_line(multi_line)
        .jit_if_available(true)
        .build(pattern)
}

/// `JsonLintLexer`.
struct Lexer<'a> {
    rules: Vec<Regex>,
    input: &'a [u8],
    /// Where the unread input starts (`$matched` is what comes before).
    position: usize,
    done: bool,
    /// `$match`: the last match.
    matched_token: (usize, usize),
    /// `$yytext`.
    text: Vec<u8>,
    line: usize,
    location: Location,
}

impl<'a> Lexer<'a> {
    fn new(input: &'a [u8]) -> Result<Self, pcre2::Error> {
        Ok(Self {
            rules: RULES
                .iter()
                .map(|rule| compile(rule, false))
                .collect::<Result<_, _>>()?,
            input,
            position: 0,
            done: false,
            matched_token: (0, 0),
            text: Vec::new(),
            line: 0,
            location: Location {
                last_line: 1,
                last_column: 0,
            },
        })
    }

    fn remaining(&self) -> &'a [u8] {
        &self.input[self.position..]
    }

    /// `$match`.
    fn token_text(&self) -> &'a [u8] {
        &self.input[self.matched_token.0..self.matched_token.1]
    }

    /// `lex()`: the next token, whitespace skipped.
    fn lex(&mut self) -> Result<Token, pcre2::Error> {
        loop {
            if let Some(token) = self.next()? {
                return Ok(token);
            }
        }
    }

    /// `next()`: a token, `None` for whitespace.
    fn next(&mut self) -> Result<Option<Token>, pcre2::Error> {
        if self.done {
            return Ok(Some(Token::Symbol(END)));
        }
        let remaining = self.remaining();
        // `if (!$this->input)`: PHP's falsy strings.
        if remaining.is_empty() || remaining == b"0" {
            self.done = true;
        }
        self.text.clear();
        self.matched_token = (self.position, self.position);
        for (rule, regex) in self.rules.iter().enumerate() {
            let Some(found) = regex.find(remaining)? else {
                continue;
            };
            let found = &remaining[..found.end()];
            #[expect(
                clippy::naive_bytecount,
                reason = "a token is short; no bytecount dependency for it"
            )]
            let newlines = found.iter().filter(|byte| **byte == b'\n').count();
            self.line += newlines;
            let last_column = if newlines > 0 {
                found.len() - found.iter().rposition(|byte| *byte == b'\n').unwrap_or(0) - 1
            } else {
                self.location.last_column + found.len()
            };
            self.location = Location {
                last_line: self.line + 1,
                last_column,
            };
            self.text.extend_from_slice(found);
            self.matched_token = (self.position, self.position + found.len());
            self.position += found.len();
            return Ok(match rule {
                0 => None,
                1 => Some(Token::Symbol(6)),
                2 => {
                    // `substr($this->yytext, 1, $this->yyleng-2)`.
                    let inner = self.text[1..self.text.len() - 1].to_vec();
                    self.text = inner;
                    Some(Token::Symbol(4))
                }
                3 => Some(Token::Symbol(17)),
                4 => Some(Token::Symbol(18)),
                5 => Some(Token::Symbol(23)),
                6 => Some(Token::Symbol(24)),
                7 => Some(Token::Symbol(22)),
                8 => Some(Token::Symbol(21)),
                9 => Some(Token::Symbol(10)),
                10 => Some(Token::Symbol(11)),
                11 => Some(Token::Symbol(8)),
                12 => Some(Token::Symbol(14)),
                _ => Some(Token::Invalid),
            });
        }
        // `^$` matches empty input and `^.` anything else but a newline,
        // which `^\s+` takes first.
        Ok(Some(Token::Symbol(END)))
    }

    /// `getPastInput()`.
    fn past_input(&self) -> Vec<u8> {
        let past = &self.input[..self.matched_token.0];
        let mut out = Vec::new();
        if past.len() > 20 {
            out.extend_from_slice(b"...");
        }
        out.extend_from_slice(&past[past.len().saturating_sub(20)..]);
        out
    }

    /// `getUpcomingInput()`.
    fn upcoming_input(&self) -> Vec<u8> {
        let mut next = self.token_text().to_vec();
        if next.len() < 20 {
            let remaining = self.remaining();
            next.extend_from_slice(&remaining[..remaining.len().min(20 - next.len())]);
        }
        let mut out = next[..next.len().min(20)].to_vec();
        if next.len() > 20 {
            out.extend_from_slice(b"...");
        }
        out
    }
}

/// A semantic value, as far as the messages need it.
#[derive(Debug, Clone)]
enum Value {
    Null,
    /// Numbers, booleans.
    Scalar,
    String(Vec<u8>),
    /// An object: its keys, and whether each value is set (not null).
    Object(HashMap<Vec<u8>, bool>),
    List,
    /// A member: its key, and whether its value is set.
    Member(Vec<u8>, bool),
}

impl Value {
    fn is_set(&self) -> bool {
        !matches!(self, Self::Null)
    }
}

/// `unicode_cp_is_allowed()` of PHP's `html_entity_decode()` for
/// `ENT_HTML401`, the document type of its flags 0.
fn html401_allows(code: u32) -> bool {
    (0x20..=0x7e).contains(&code)
        || matches!(code, 0x0a | 0x09 | 0x0d)
        || (0xa0..=0xd7ff).contains(&code)
        || (0xe000..=0x0010_ffff).contains(&code)
}

/// `stringInterpolation()` of a string's escapes; `\uXXXX` through
/// `html_entity_decode('&#x...;', 0, 'UTF-8')`, which leaves the code
/// points HTML 4.01 doesn't allow as they were written.
fn unescape(text: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(text.len());
    let mut index = 0;
    while index < text.len() {
        if text[index] != b'\\' || index + 1 >= text.len() {
            out.push(text[index]);
            index += 1;
            continue;
        }
        let replacement = match text[index + 1] {
            b'\\' => Some(b'\\'),
            b'"' => Some(b'"'),
            b'b' => Some(8),
            b'f' => Some(12),
            b'n' => Some(b'\n'),
            b'r' => Some(b'\r'),
            b't' => Some(b'\t'),
            b'/' => Some(b'/'),
            _ => None,
        };
        if let Some(byte) = replacement {
            out.push(byte);
            index += 2;
            continue;
        }
        let hex = text.get(index + 2..index + 6);
        match hex {
            Some(hex) if text[index + 1] == b'u' && hex.iter().all(u8::is_ascii_hexdigit) => {
                let trimmed: &[u8] = {
                    let start = hex.iter().position(|byte| *byte != b'0').unwrap_or(4);
                    &hex[start..]
                };
                let code = std::str::from_utf8(trimmed)
                    .ok()
                    .and_then(|digits| u32::from_str_radix(digits, 16).ok());
                if let Some(character) = code
                    .filter(|code| html401_allows(*code))
                    .and_then(char::from_u32)
                {
                    let mut buffer = [0; 4];
                    out.extend_from_slice(character.encode_utf8(&mut buffer).as_bytes());
                } else {
                    out.extend_from_slice(b"&#x");
                    out.extend_from_slice(trimmed);
                    out.push(b';');
                }
                index += 6;
            }
            _ => {
                out.push(text[index]);
                index += 1;
            }
        }
    }
    out
}

/// `trim()`'s characters.
fn is_php_trimmed(byte: u8) -> bool {
    matches!(byte, b' ' | b'\t' | b'\n' | b'\r' | 0 | 0x0b)
}

/// `JsonLintParsingException`'s message as `PhutilJSONParser` passes it
/// on: the position lines removed (`/^Parse error .*\^\n/s`).
fn strip_position(message: &[u8]) -> Vec<u8> {
    if !message.starts_with(b"Parse error ") {
        return message.to_vec();
    }
    match message.windows(2).rposition(|pair| pair == b"^\n") {
        Some(index) => message[index + 2..].to_vec(),
        None => message.to_vec(),
    }
}

/// `PhutilJSONParserException`'s message of an error at `location`.
fn exception(location: Option<Location>, message: &[u8]) -> Lint {
    let (line, column) = location.map_or((0, 0), |location| {
        (location.last_line, location.last_column)
    });
    let mut out = format!("Parse error on line {line} at column {column}: ").into_bytes();
    out.extend(strip_position(message));
    Lint::Error(out)
}

/// `JsonLintJsonParser::parse()`.
#[expect(
    clippy::too_many_lines,
    reason = "jison's parse loop in PHP's order: the BOM check, shifts, reductions with their values, the error report"
)]
fn parse(input: &[u8]) -> Result<Lint, pcre2::Error> {
    if input.starts_with(b"\xef\xbb\xbf") {
        return Ok(exception(
            None,
            b"BOM detected, make sure your input does not include a Unicode Byte-Order-Mark",
        ));
    }
    let mut lexer = Lexer::new(input)?;
    let mut states: Vec<usize> = vec![0];
    let mut values: Vec<Value> = vec![Value::Null];
    let mut location = lexer.location;
    let mut symbol: Option<Token> = None;
    loop {
        let state = *states.last().unwrap_or(&0);
        let action = if state == 16 {
            // `$defaultActions`.
            Some(Reduce(6))
        } else {
            let token = if let Some(token) = symbol {
                token
            } else {
                let token = lexer.lex()?;
                symbol = Some(token);
                token
            };
            match token {
                Token::Symbol(token) => TABLE[state]
                    .iter()
                    .find(|(key, _)| *key == token)
                    .map(|(_, action)| *action),
                Token::Invalid => None,
            }
        };
        match action {
            Some(Shift(next)) => {
                states.push(next);
                values.push(Value::String(lexer.text.clone()));
                symbol = None;
                location = lexer.location;
            }
            Some(Reduce(production)) => {
                let length = PRODUCTIONS[production].1;
                // The right-hand side's values, moved off the stack (never
                // copied: an object grows in place, so parsing stays linear).
                let mut popped = values.split_off(values.len().saturating_sub(length));
                states.truncate(states.len().saturating_sub(length));
                // `$n` counted from the end: `take(&mut popped, 0)` is the last symbol.
                let value = match production {
                    1 => match take(&mut popped, 0) {
                        Value::String(text) => Value::String(unescape(&text)),
                        other => other,
                    },
                    2 | 4 | 5 => Value::Scalar,
                    3 => Value::Null,
                    6 => {
                        return Ok(Lint::Parsed(matches!(
                            take(&mut popped, 1),
                            Value::Object(_) | Value::List
                        )));
                    }
                    13 => Value::Object(HashMap::new()),
                    14 | 19 => take(&mut popped, 1),
                    15 => {
                        let set = take(&mut popped, 0).is_set();
                        let key = match take(&mut popped, 2) {
                            Value::String(key) => key,
                            _ => Vec::new(),
                        };
                        Value::Member(key, set)
                    }
                    16 => {
                        let mut object = HashMap::new();
                        if let Value::Member(key, set) = take(&mut popped, 0) {
                            object.insert(key, set);
                        }
                        Value::Object(object)
                    }
                    17 => {
                        let member = take(&mut popped, 0);
                        let mut object = match take(&mut popped, 2) {
                            Value::Object(object) => object,
                            _ => HashMap::new(),
                        };
                        if let Value::Member(key, set) = member {
                            if object.get(&key).copied().unwrap_or(false) {
                                let mut message =
                                    b"Parse error on line 1:\n^\nDuplicate key: ".to_vec();
                                message.extend_from_slice(&key);
                                return Ok(exception(None, &message));
                            }
                            object.insert(key, set);
                        }
                        Value::Object(object)
                    }
                    18 | 20 | 21 => Value::List,
                    // `$$ = $1`.
                    _ if length == 0 => values.last().cloned().unwrap_or(Value::Null),
                    _ => popped.swap_remove(0),
                };
                let nonterminal = PRODUCTIONS[production].0;
                let from = *states.last().unwrap_or(&0);
                let Some(Goto(next)) = TABLE[from]
                    .iter()
                    .find(|(key, _)| usize::from(*key) == nonterminal)
                    .map(|(_, action)| *action)
                else {
                    // jison's tables always have the goto.
                    return Ok(exception(None, b"Parsing halted."));
                };
                states.push(next);
                values.push(value);
            }
            Some(Accept) => return Ok(Lint::Parsed(false)),
            Some(Goto(_)) | None => {
                return report(&lexer, state).map(|message| exception(Some(location), &message));
            }
        }
    }
}

/// `$n` of a reduction, counted from the end of its right-hand side
/// (`0` is the last symbol), moved out.
fn take(popped: &mut [Value], from_end: usize) -> Value {
    popped
        .len()
        .checked_sub(from_end + 1)
        .map_or(Value::Null, |index| {
            std::mem::replace(&mut popped[index], Value::Null)
        })
}

/// The message of a token `state` doesn't expect.
fn report(lexer: &Lexer<'_>, state: usize) -> Result<Vec<u8>, pcre2::Error> {
    let expected: Vec<String> = TABLE[state]
        .iter()
        .filter(|(key, _)| *key > 2)
        .filter_map(|(key, _)| terminal(*key))
        .map(|name| format!("'{name}'"))
        .collect();
    let token = lexer.token_text();
    let mut message: Option<Vec<u8>> = None;
    if expected.iter().any(|name| name == "'STRING'") && matches!(token.first(), Some(b'"' | b'\''))
    {
        let mut text = b"Invalid string".to_vec();
        let upcoming = lexer.upcoming_input();
        if token.first() == Some(&b'\'') {
            text.extend_from_slice(b", it appears you used single quotes instead of double quotes");
        } else if let Some(found) =
            compile(r#"".+?(\\[^"bfnrt/\\u])"#, false)?.captures(&upcoming)?
        {
            text.extend_from_slice(b", it appears you have an unescaped backslash at: ");
            text.extend_from_slice(found.get(1).map_or(&[][..], |found| found.as_bytes()));
        } else if compile(r#""(?:[^"]+|\\")*$"#, true)?.is_match(&upcoming)? {
            text.extend_from_slice(
                b", it appears you forgot to terminate the string, or attempted to write a \
                  multiline string which is invalid",
            );
        }
        message = Some(text);
    }
    let mut out = b"Parse error on line 1:\n^\n".to_vec();
    if let Some(text) = message {
        out.extend(text);
    } else {
        out.extend_from_slice(if expected.len() > 1 {
            b"Expected one of: "
        } else {
            b"Expected: "
        });
        out.extend_from_slice(expected.join(", ").as_bytes());
    }
    let past = lexer.past_input();
    let start = past.iter().position(|byte| !is_php_trimmed(*byte));
    let end = past.iter().rposition(|byte| !is_php_trimmed(*byte));
    if let (Some(start), Some(end)) = (start, end)
        && past[start..=end].ends_with(b",")
    {
        out.extend_from_slice(b" - It appears you have an extra trailing comma");
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Objects grow in place: a megabyte of distinct keys with a trailing
    /// comma (or a lone surrogate) is linted in linear time, where copying
    /// the object at each member took minutes.
    #[test]
    fn many_keys_are_linted_in_linear_time() {
        let mut text = b"{".to_vec();
        for index in 0..130_000_u32 {
            text.extend_from_slice(format!("\"k{index:x}\":0,").as_bytes());
        }
        let started = std::time::Instant::now();
        let trailing = decode_error(&[text.as_slice(), b"}"].concat()).unwrap();
        let surrogate = decode_error(&[text.as_slice(), b"\"s\":\"\\ud800\"}"].concat()).unwrap();
        assert!(
            started.elapsed() < std::time::Duration::from_secs(20),
            "{:?}",
            started.elapsed()
        );
        let Lint::Error(message) = trailing else {
            panic!("{trailing:?}");
        };
        assert!(
            message.ends_with(b"- It appears you have an extra trailing comma"),
            "{}",
            String::from_utf8_lossy(&message)
        );
        assert_eq!(surrogate, Lint::Parsed(true));
    }
}
