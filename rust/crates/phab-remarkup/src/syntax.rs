//! `PhutilDefaultSyntaxHighlighterEngine` as `PhabricatorSyntaxHighlighter`
//! sets it up: the language of a file from its name (`syntax.filemap`, then
//! the extension), and the highlighters, Pygments first.
//!
//! PHP doesn't reimplement Pygments: `PhutilPygmentsSyntaxHighlighter` runs
//! the `pygmentize` binary, and so does this, with the same arguments, the
//! same lexer names and the same post-processing
//! (`PhutilDefaultSyntaxHighlighterEnginePygmentsFuture`). For the output to
//! match, the binary must be the PHP image's version of Pygments. When it
//! fails, times out or isn't there, the source is shown escaped
//! (`PhutilDefaultSyntaxHighlighter`), as in PHP.

use std::io::{Read, Write};
use std::process::{Command, Stdio};
use std::time::Duration;

use pcre2::bytes::Regex;
use wait_timeout::ChildExt;

use crate::markup::{self, Content, Markup};
use crate::preg::{self, Pattern};
use crate::{highlight, php};

/// `ExecFuture::setTimeout(15)`: PHP signals `pygmentize` after 15
/// seconds, and its result is then an error.
const TIMEOUT: Duration = Duration::from_secs(15);

/// What PHP can't do the way Rust would, or what Rust doesn't do like PHP.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Unsupported(pub &'static str);

/// The `pygmentize` command, `pygmentize` by default.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PygmentsCommand {
    program: String,
    arguments: Vec<String>,
    timeout: Duration,
}

impl Default for PygmentsCommand {
    fn default() -> Self {
        Self {
            program: "pygmentize".to_owned(),
            arguments: Vec::new(),
            timeout: TIMEOUT,
        }
    }
}

impl PygmentsCommand {
    /// A command from a space-separated string such as
    /// `/opt/pygments/bin/pygmentize`; `None` for an empty string.
    pub fn parse(command: &str) -> Option<Self> {
        let mut words = command.split_whitespace();
        let program = words.next()?;
        Some(Self {
            program: program.to_owned(),
            arguments: words.map(str::to_owned).collect(),
            timeout: TIMEOUT,
        })
    }

    /// `PHAB_PYGMENTS_COMMAND`, or `pygmentize`.
    pub fn from_env() -> Self {
        std::env::var("PHAB_PYGMENTS_COMMAND")
            .ok()
            .and_then(|command| Self::parse(&command))
            .unwrap_or_default()
    }

    /// The same command, stopped after `timeout`.
    #[must_use]
    pub fn with_timeout(self, timeout: Duration) -> Self {
        Self { timeout, ..self }
    }

    /// Runs the command with `arguments` after its own, `input` on its
    /// standard input: its standard output when it exits with 0, `None`
    /// when it can't start, fails or runs longer than the timeout.
    fn run(&self, arguments: &[&str], input: &[u8]) -> Option<Vec<u8>> {
        let mut child = Command::new(&self.program)
            .args(&self.arguments)
            .args(arguments)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .ok()?;
        let mut stdin = child.stdin.take()?;
        let mut stdout = child.stdout.take()?;
        let input = input.to_vec();
        // Writing and reading at once: a large input would otherwise block
        // both processes on full pipes.
        let writer = std::thread::spawn(move || {
            // A lexer may exit before reading everything; its status says
            // whether it failed.
            let _ = stdin.write_all(&input);
        });
        let reader = std::thread::spawn(move || {
            let mut output = Vec::new();
            stdout.read_to_end(&mut output).map(|_| output)
        });
        let Ok(Some(status)) = child.wait_timeout(self.timeout) else {
            // The child may have exited in between; either way it is
            // reaped, and its pipes close.
            let _ = child.kill();
            let _ = child.wait();
            let _ = writer.join();
            let _ = reader.join();
            return None;
        };
        let _ = writer.join();
        let output = reader.join().ok()?.ok()?;
        status.success().then_some(output)
    }
}

/// What `syntax.filemap` maps a pattern to: a language, or the group of
/// the match which names it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FileMapTarget {
    /// A language.
    Language(String),
    /// `is_numeric($lang)`: the group `idx($matches, $lang)`.
    Group(usize),
}

/// `PhutilDefaultSyntaxHighlighterEngine` with `pygments.enabled` and
/// `syntax.filemap`.
#[derive(Debug, Clone)]
pub struct Engine {
    /// `pygments.enabled`: the command to run, or none.
    pygments: Option<PygmentsCommand>,
    filename_map: Vec<(Regex, FileMapTarget)>,
}

/// The default map: other files map to their extension.
static EXTENSION: Pattern = Pattern::new(r"\.([^./]+)$");

/// `PhutilDefaultSyntaxHighlighterEnginePygmentsFuture`'s fluff.
static PYGMENTS_FLUFF: Pattern =
    Pattern::new(r#"(?s)^<div class="highlight"><pre>(.*)</pre></div>\s*$"#);

/// A bare `\r`, which Pygments would turn into `\n`.
static BARE_CR: Pattern = Pattern::new(r"\r(?!\n)");

/// A real PHP open tag.
static PHP_OPEN_TAG: Pattern = Pattern::new(r"(?i)<\?(php|=)");

impl Engine {
    /// The engine, with `pygments` when `pygments.enabled` is on and
    /// `filename_map` (`syntax.filemap`): PHP regular expressions with
    /// their delimiters and what they map to, in their order.
    pub fn new(
        pygments: Option<PygmentsCommand>,
        filename_map: &[(String, FileMapTarget)],
    ) -> Result<Self, Unsupported> {
        let filename_map = filename_map
            .iter()
            .map(|(regex, target)| {
                // `compile_php()` ignores the modifiers it can't express.
                let modifiers = regex.rsplit(['@', '/', '#', '~', '!', '%', '|']).next();
                if modifiers.is_some_and(|flags| flags.contains(['A', 'D'])) {
                    return Err(Unsupported("syntax.filemap patterns with A or D"));
                }
                let compiled = preg::compile_php(regex.as_bytes())
                    .ok_or(Unsupported("syntax.filemap patterns PHP can't compile"))?;
                Ok((compiled, target.clone()))
            })
            .collect::<Result<_, _>>()?;
        Ok(Self {
            pygments,
            filename_map,
        })
    }

    /// `getLanguageFromFilename()`.
    pub fn language_from_filename(&self, filename: &[u8]) -> Option<Vec<u8>> {
        for (regex, target) in &self.filename_map {
            if let Some(groups) = preg::captures_regex(regex, filename) {
                return match target {
                    FileMapTarget::Language(language) => Some(language.as_bytes().to_vec()),
                    FileMapTarget::Group(index) => {
                        groups.is_set(*index).then(|| groups.get(*index).to_vec())
                    }
                };
            }
        }
        preg::captures(&EXTENSION, filename).map(|groups| groups.get(1).to_vec())
    }

    /// `highlightSource()`: the source in `language` (guessed from the
    /// source when `None`), as safe HTML.
    pub fn highlight_source(
        &self,
        language: Option<&[u8]>,
        source: &[u8],
    ) -> Result<Markup, Unsupported> {
        let guessed = if language.is_none() {
            highlight::guess_language(source)
        } else {
            None
        };
        let language = language.or(guessed.as_deref());
        match language {
            Some(b"diviner" | b"remarkup") => return Ok(diviner(source)),
            Some(b"rainbow") => return rainbow(source),
            Some(b"invisible") => return Ok(highlight::invisible(source)),
            _ => {}
        }
        // Plain text doesn't go to Pygments: it would change nothing.
        if language != Some(b"text")
            && language != Some(b"txt")
            && let Some(command) = &self.pygments
        {
            return Ok(pygments(command, language, source));
        }
        Ok(default(source))
    }
}

/// `PhutilDefaultSyntaxHighlighter`: the source, escaped
/// (`hsprintf('%s')`).
pub fn default(source: &[u8]) -> Markup {
    Markup::html(php::htmlspecialchars(source))
}

/// PHP's truthiness of a string.
fn truthy(text: &[u8]) -> bool {
    !text.is_empty() && text != b"0"
}

/// `PhutilPygmentsSyntaxHighlighter`, resolved: Pygments' HTML without
/// its fluff, or the source escaped when Pygments fails.
fn pygments(command: &PygmentsCommand, language: Option<&[u8]>, source: &[u8]) -> Markup {
    // Pygments turns a bare "\r" into "\n": such files aren't
    // highlighted.
    let language =
        language.filter(|language| truthy(language) && !preg::is_match(&BARE_CR, source));
    let Some(language) = language else {
        return default(source);
    };
    let lexer = lexer_name(language);
    let Ok(lexer) = std::str::from_utf8(lexer) else {
        // PHP passes the bytes as they are; an argument which isn't
        // UTF-8 names no lexer, and Pygments fails.
        return default(source);
    };
    let mut arguments = vec!["-O", "encoding=utf-8", "-O", "stripnl=False"];
    // Pygments lexes PHP as HTML until it sees an open tag.
    if lexer == "php" && !preg::is_match(&PHP_OPEN_TAG, source) {
        arguments.extend(["-O", "startinline=True"]);
    }
    arguments.extend(["-f", "html", "-l", lexer]);
    match command.run(&arguments, source) {
        Some(output) if !output.is_empty() => {
            let html = preg::replace(&PYGMENTS_FLUFF, &output, b"$1");
            Markup::html(html).into_safe()
        }
        _ => default(source),
    }
}

/// `getPygmentsLexerNameFromLanguageName()`.
fn lexer_name(language: &[u8]) -> &[u8] {
    LEXERS
        .iter()
        .find(|(name, _)| name.as_bytes() == language)
        .map_or(language, |(_, lexer)| lexer.as_bytes())
}

/// `PhutilPygmentsSyntaxHighlighter`'s map of languages to lexers.
const LEXERS: &[(&str, &str)] = &[
    ("adb", "ada"),
    ("ads", "ada"),
    ("ahkl", "ahk"),
    ("as", "as3"),
    ("asax", "aspx-vb"),
    ("ascx", "aspx-vb"),
    ("ashx", "aspx-vb"),
    ("ASM", "nasm"),
    ("asm", "nasm"),
    ("asmx", "aspx-vb"),
    ("aspx", "aspx-vb"),
    ("autodelegate", "myghty"),
    ("autohandler", "mason"),
    ("aux", "tex"),
    ("axd", "aspx-vb"),
    ("b", "brainfuck"),
    ("bas", "vb.net"),
    ("bf", "brainfuck"),
    ("bmx", "blitzmax"),
    ("c++", "cpp"),
    ("c++-objdump", "cpp-objdump"),
    ("cc", "cpp"),
    ("cfc", "cfm"),
    ("cfg", "ini"),
    ("cfml", "cfm"),
    ("cl", "common-lisp"),
    ("clj", "clojure"),
    ("cmd", "bat"),
    ("coffee", "coffee-script"),
    ("cs", "csharp"),
    ("csh", "tcsh"),
    ("cw", "redcode"),
    ("cxx", "cpp"),
    ("cxx-objdump", "cpp-objdump"),
    ("darcspatch", "dpatch"),
    ("def", "modula2"),
    ("dhandler", "mason"),
    ("di", "d"),
    ("duby", "rb"),
    ("dyl", "dylan"),
    ("ebuild", "bash"),
    ("eclass", "bash"),
    ("el", "common-lisp"),
    ("eps", "postscript"),
    ("erl", "erlang"),
    ("erl-sh", "erl"),
    ("f", "fortran"),
    ("f90", "fortran"),
    ("feature", "Cucumber"),
    ("fhtml", "velocity"),
    ("flx", "felix"),
    ("flxh", "felix"),
    ("frag", "glsl"),
    ("g", "antlr-ruby"),
    ("G", "antlr-ruby"),
    ("gdc", "gooddata-cl"),
    ("gemspec", "rb"),
    ("geo", "glsl"),
    ("GNUmakefile", "make"),
    ("h", "cpp"),
    ("h++", "cpp"),
    ("hh", "cpp"),
    ("hpp", "cpp"),
    ("hql", "sql"),
    ("hrl", "erlang"),
    ("hs", "haskell"),
    ("htaccess", "apacheconf"),
    ("htm", "html"),
    ("html", "html+evoque"),
    ("hxx", "cpp"),
    ("hy", "hybris"),
    ("hyb", "hybris"),
    ("ik", "ioke"),
    ("inc", "pov"),
    ("j", "objective-j"),
    ("jbst", "duel"),
    ("kid", "genshi"),
    ("ksh", "bash"),
    ("kt", "kotlin"),
    ("kts", "kotlin"),
    ("less", "css"),
    ("lgt", "logtalk"),
    ("lisp", "common-lisp"),
    ("ll", "llvm"),
    ("m", "objective-c"),
    ("mak", "make"),
    ("Makefile", "make"),
    ("makefile", "make"),
    ("man", "groff"),
    ("mao", "mako"),
    ("mc", "mason"),
    ("md", "md"),
    ("mhtml", "mason"),
    ("mi", "mason"),
    ("ml", "ocaml"),
    ("mli", "ocaml"),
    ("mll", "ocaml"),
    ("mly", "ocaml"),
    ("mm", "objective-c"),
    ("mo", "modelica"),
    ("mod", "modula2"),
    ("moo", "moocode"),
    ("mu", "mupad"),
    ("myt", "myghty"),
    ("ns2", "newspeak"),
    ("pas", "delphi"),
    ("patch", "diff"),
    ("phtml", "html+php"),
    ("pl", "prolog"),
    ("plot", "gnuplot"),
    ("plt", "gnuplot"),
    ("pm", "perl"),
    ("po", "pot"),
    ("pp", "puppet"),
    ("pro", "prolog"),
    ("proto", "protobuf"),
    ("ps", "postscript"),
    ("pxd", "cython"),
    ("pxi", "cython"),
    ("py", "python"),
    ("pyw", "python"),
    ("pyx", "cython"),
    ("R", "splus"),
    ("r", "rebol"),
    ("r3", "rebol"),
    ("rake", "rb"),
    ("Rakefile", "rb"),
    ("rbw", "rb"),
    ("rbx", "rb"),
    ("rest", "rst"),
    ("rl", "ragel-em"),
    ("robot", "robotframework"),
    ("Rout", "rconsole"),
    ("rss", "xml"),
    ("s", "gas"),
    ("S", "splus"),
    ("sc", "python"),
    ("scm", "scheme"),
    ("SConscript", "python"),
    ("SConstruct", "python"),
    ("scss", "css"),
    ("sh", "bash"),
    ("sh-session", "console"),
    ("spt", "cheetah"),
    ("sqlite3-console", "sqlite3"),
    ("st", "smalltalk"),
    ("sv", "v"),
    ("tac", "python"),
    ("tmpl", "cheetah"),
    ("toc", "tex"),
    ("tpl", "smarty"),
    ("txt", "text"),
    ("vapi", "vala"),
    ("vb", "vb.net"),
    ("vert", "glsl"),
    ("vhd", "vhdl"),
    ("vimrc", "vim"),
    ("vm", "velocity"),
    ("weechatlog", "irc"),
    ("wlua", "lua"),
    ("wsdl", "xml"),
    ("xhtml", "html"),
    ("xml", "xml+evoque"),
    ("xqy", "xquery"),
    ("xsd", "xml"),
    ("xsl", "xslt"),
    ("xslt", "xml"),
    ("yml", "yaml"),
];

static DIVINER_PROSE: Pattern = Pattern::new(r"(?m)^[^ ](?! )");
static DIVINER_PATTERNS: [(Pattern, &str); 6] = [
    // "@{class:...}" links to other documentation pages.
    (Pattern::new(r"@{([\w@]+?):([^}]+?)}"), "nc"),
    // "@title", "@group", etc.
    (Pattern::new(r"(?m)^@(\w+)"), "k"),
    // Bold, italic and monospace.
    (Pattern::new(r"(?s)\*\*(.+?)\*\*"), "s"),
    (Pattern::new(r"(?s)(?<!:)//(.+?)//"), "s"),
    (Pattern::new(r"##([\s\S]+?)##|\B`(.+?)`\B"), "s"),
    // What looks like headers.
    (Pattern::new(r"(?m)^=(.*)$"), "nv"),
];

/// `PhutilDivinerSyntaxHighlighter`: Remarkup's markers in the escaped
/// source, in blocks which aren't indented.
fn diviner(source: &[u8]) -> Markup {
    let escaped = php::htmlspecialchars(source);
    let blocks: Vec<Vec<u8>> = split_bytes(&escaped, b"\n\n")
        .into_iter()
        .map(|block| {
            if !preg::is_match(&DIVINER_PROSE, block) {
                return block.to_vec();
            }
            DIVINER_PATTERNS
                .iter()
                .fold(block.to_vec(), |block, (pattern, class)| {
                    preg::replace_callback(pattern, &block, |groups| {
                        // A span never crosses a newline.
                        let lines: Vec<Vec<u8>> = split_bytes(groups.get(0), b"\n")
                            .into_iter()
                            .map(|line| {
                                [
                                    format!("<span class=\"{class}\">").as_bytes(),
                                    line,
                                    b"</span>",
                                ]
                                .concat()
                            })
                            .collect();
                        php::implode(b"\n", &lines)
                    })
                })
        })
        .collect();
    Markup::html(php::implode(b"\n\n", &blocks)).into_safe()
}

/// `explode()`.
fn split_bytes<'a>(text: &'a [u8], separator: &[u8]) -> Vec<&'a [u8]> {
    let mut parts = Vec::new();
    let mut rest = text;
    while let Some(at) = rest
        .windows(separator.len())
        .position(|window| window == separator)
    {
        parts.push(&rest[..at]);
        rest = &rest[at + separator.len()..];
    }
    parts.push(rest);
    parts
}

/// `PhutilRainbowSyntaxHighlighter`: each character in the next color.
fn rainbow(source: &[u8]) -> Result<Markup, Unsupported> {
    const COLORS: [&str; 7] = [
        "rbw_r", "rbw_o", "rbw_y", "rbw_g", "rbw_b", "rbw_i", "rbw_v",
    ];
    // `phutil_utf8v()` throws on other text.
    let source = std::str::from_utf8(source)
        .map_err(|_| Unsupported("rainbows of text which isn't UTF-8"))?;
    let mut parts = Vec::new();
    let mut color = 0;
    for character in source.chars() {
        let text = Markup::text(character.to_string());
        if character == ' ' || character == '\n' {
            parts.push(Some(text));
            continue;
        }
        parts.push(Some(markup::tag(
            "span",
            &[("class", Some(COLORS[color].as_bytes()))],
            Content::One(&text),
        )));
        color = (color + 1) % COLORS.len();
    }
    Ok(markup::implode_html(
        &Markup::default(),
        parts.iter().map(Option::as_ref),
    ))
}

#[cfg(test)]
mod tests {
    use rstest::rstest;

    use super::*;

    fn engine() -> Engine {
        Engine::new(
            None,
            &[
                (
                    r"@\.arcconfig$@".to_owned(),
                    FileMapTarget::Language("json".to_owned()),
                ),
                (r"@^(Make)file$@".to_owned(), FileMapTarget::Group(1)),
            ],
        )
        .unwrap()
    }

    /// `PhutilDefaultSyntaxHighlighterEngineTestCase::testFilenameGreediness()`.
    #[rstest]
    #[case("x.php", Some("php"))]
    #[case("/x.php", Some("php"))]
    #[case("x.y.php", Some("php"))]
    #[case("/x.y/z.php", Some("php"))]
    #[case("/x.php/", None)]
    #[case("a/.arcconfig", Some("json"))]
    #[case("Makefile", Some("Make"))]
    #[case("README", None)]
    fn languages_come_from_file_names(#[case] path: &str, #[case] expected: Option<&str>) {
        assert_eq!(
            engine().language_from_filename(path.as_bytes()),
            expected.map(|language| language.as_bytes().to_vec())
        );
    }

    #[test]
    fn unusual_maps_are_refused() {
        let map = |regex: &str| {
            Engine::new(None, &[(regex.to_owned(), FileMapTarget::Group(0))]).map(|_| ())
        };
        assert!(map("@x@").is_ok());
        assert!(map("@x@D").is_err());
        assert!(map("no delimiters").is_err());
    }

    #[test]
    fn lexers_are_pygments_names() {
        assert_eq!(lexer_name(b"py"), b"python");
        assert_eq!(lexer_name(b"R"), b"splus");
        assert_eq!(lexer_name(b"r"), b"rebol");
        assert_eq!(lexer_name(b"rs"), b"rs");
        assert_eq!(lexer_name(b"html"), b"html+evoque");
    }

    #[test]
    fn without_pygments_the_source_is_escaped() {
        let html = engine()
            .highlight_source(Some(b"cpp"), b"if (a < b && c) 'x';")
            .unwrap();
        assert_eq!(
            html,
            Markup::html("if (a &lt; b &amp;&amp; c) &#039;x&#039;;")
        );
    }

    #[test]
    fn a_failing_command_falls_back() {
        let engine = Engine::new(PygmentsCommand::parse("false"), &[]).unwrap();
        assert_eq!(
            engine.highlight_source(Some(b"cpp"), b"<x>").unwrap(),
            Markup::html("&lt;x&gt;")
        );
        let missing = Engine::new(PygmentsCommand::parse("/no/such/pygmentize"), &[]).unwrap();
        assert_eq!(
            missing.highlight_source(Some(b"cpp"), b"<x>").unwrap(),
            Markup::html("&lt;x&gt;")
        );
    }

    #[test]
    fn slow_commands_are_stopped() {
        let command = PygmentsCommand::parse("sleep 5")
            .unwrap()
            .with_timeout(Duration::from_millis(100));
        let engine = Engine::new(Some(command), &[]).unwrap();
        let started = std::time::Instant::now();
        assert_eq!(
            engine.highlight_source(Some(b"cpp"), b"x").unwrap(),
            Markup::html("x")
        );
        assert!(started.elapsed() < Duration::from_secs(4));
    }

    /// The arguments PHP passes, and its post-processing: `echo` prints
    /// them, `sh -c` wraps them like Pygments' output.
    #[test]
    fn arguments_and_fluff_are_php_s() {
        let command = PygmentsCommand {
            program: "sh".to_owned(),
            arguments: vec![
                "-c".to_owned(),
                r#"cat >/dev/null; printf '<div class="highlight"><pre>%s</pre></div>\n' "$*""#
                    .to_owned(),
                "sh".to_owned(),
            ],
            timeout: TIMEOUT,
        };
        let engine = Engine::new(Some(command), &[]).unwrap();
        let run = |language: &[u8], source: &[u8]| {
            String::from_utf8(
                engine
                    .highlight_source(Some(language), source)
                    .unwrap()
                    .into_bytes(),
            )
            .unwrap()
        };
        assert_eq!(
            run(b"py", b"x"),
            "-O encoding=utf-8 -O stripnl=False -f html -l python"
        );
        assert_eq!(
            run(b"php", b"$x = 1;"),
            "-O encoding=utf-8 -O stripnl=False -O startinline=True -f html -l php"
        );
        assert_eq!(
            run(b"php", b"<?php $x = 1;"),
            "-O encoding=utf-8 -O stripnl=False -f html -l php"
        );
        // A bare "\r", "0" and plain text aren't highlighted.
        assert_eq!(run(b"py", b"a\rb"), "a\rb");
        assert_eq!(run(b"0", b"<"), "&lt;");
        assert_eq!(run(b"txt", b"<"), "&lt;");
        assert_eq!(run(b"text", b"<"), "&lt;");
    }

    #[test]
    fn languages_are_guessed_without_one() {
        let html = engine().highlight_source(None, b"\x01\n").unwrap();
        assert_eq!(html, Markup::html("\x01\n"));
        let invisible = engine()
            .highlight_source(Some(b"invisible"), b"a\tb")
            .unwrap();
        assert_eq!(
            invisible.as_bytes(),
            "a<span class=\"invisible\">\u{2409}</span>b".as_bytes()
        );
    }

    #[test]
    fn rainbows_and_diviner() {
        let html = engine()
            .highlight_source(Some(b"rainbow"), b"ab c")
            .unwrap();
        assert_eq!(
            html.as_bytes(),
            b"<span class=\"rbw_r\">a</span><span class=\"rbw_o\">b</span> <span class=\"rbw_y\">c</span>"
        );
        let html = engine()
            .highlight_source(
                Some(b"remarkup"),
                b"@title X\n**bold** <\n\n  indented **x**",
            )
            .unwrap();
        assert_eq!(
            html.as_bytes(),
            b"<span class=\"k\">@title</span> X\n<span class=\"s\">**bold**</span> &lt;\n\n  indented **x**"
        );
    }
}
