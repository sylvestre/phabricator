//! Remarkup for the pages: the engine set up from the Phabricator
//! configuration, with object references (`D123`, `#project`, `@user`,
//! `F1`, `H1`, `rMOZ`, commits, `{PHID-...}`, `{src}`, links to the
//! install) resolved as the viewer may see them (`PhabricatorMarkupEngine`
//! with a viewer).
//!
//! `{PHID-...}` handles show revisions, projects, users, repositories and
//! files; other objects stay as written.

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};

use phab_app_differential::repository::{self, Repository};
use phab_app_differential::{commit, storage};
use phab_app_files as files;
use phab_app_herald as herald;
use phab_app_project as project;
use phab_core::{Config, Phid, PhidType};
use phab_policy::Viewer;
use phab_remarkup::objects::{HandleTag, Preview};
use phab_remarkup::{
    Engine, FileObject, Highlighter, Markup, MentionedUser, Mode, ObjectHandle, Prepared,
    RepositoryRef, Resolved,
};

use crate::error::PageError;
use crate::searchfox::Trees;
use crate::state::WebState;

/// The engine options from the configuration
/// (`getMarkupEngineDefaultConfiguration()`), with syntax highlighting.
pub fn engine_config(config: &Config) -> phab_remarkup::Config {
    phab_remarkup::Config {
        highlighter: Some(Highlighter(Arc::new(|language: &[u8], code: &[u8]| {
            crate::highlight::highlight_code(language, code).map(Markup::html)
        }))),
        ..phab_app_differential::markup::engine_config(config)
    }
}

/// The engine of the pages.
pub fn new_engine(config: &Config) -> Engine {
    phab_remarkup::phabricator::engine(engine_config(config))
}

/// Renders `text` for `viewer` (for a logged-in user, `user.viewer()`).
pub async fn render<S: WebState>(
    state: &S,
    viewer: &Viewer,
    text: &str,
    mode: Mode,
) -> Result<Markup, PageError> {
    let mut rendered = render_all(state, viewer, &[text], mode).await?;
    Ok(rendered.pop().expect("one text gives one rendering"))
}

/// Renders each of `texts` for `viewer`, resolving the references of all
/// of them together: a page of comments costs the same few queries as one
/// comment (`PhabricatorMarkupEngine::process()` with several objects).
pub async fn render_all<S: WebState>(
    state: &S,
    viewer: &Viewer,
    texts: &[&str],
    mode: Mode,
) -> Result<Vec<Markup>, PageError> {
    render_all_with(state, state.remarkup(), viewer, texts, mode).await
}

/// Renders the instructions of forms (`appendRemarkupInstructions()`):
/// PHP's `PHUIRemarkupView` with `OPTION_PRESERVE_LINEBREAKS` off, so
/// single newlines stay newlines.
pub async fn render_instructions<S: WebState>(
    state: &S,
    viewer: &Viewer,
    texts: &[&str],
) -> Result<Vec<Markup>, PageError> {
    let engine = phab_remarkup::phabricator::engine(phab_remarkup::Config {
        preserve_linebreaks: false,
        ..engine_config(state.config())
    });
    render_all_with(state, &engine, viewer, texts, Mode::Html).await
}

/// [`render_all()`] with `engine`.
async fn render_all_with<S: WebState>(
    state: &S,
    engine: &Engine,
    viewer: &Viewer,
    texts: &[&str],
    mode: Mode,
) -> Result<Vec<Markup>, PageError> {
    let prepared: Vec<Prepared<'_>> = texts
        .iter()
        .map(|text| engine.prepare(text.as_bytes(), mode))
        .collect();
    let resolved = resolve(state, viewer, &prepared).await?;
    Ok(prepared
        .into_iter()
        .map(|prepared| engine.finish(prepared, resolved.clone()))
        .map(|rendered| rendered.output)
        .collect())
}

/// Whether `text` may name an object whose rule Rust's engine lacks
/// (buildables, calendar events, credentials and dashboards: `B1`, `E1`,
/// `K1`, `W1`), which PHP links when it exists.
fn names_unported_objects(text: &str) -> bool {
    // `PhabricatorObjectRemarkupRule`'s pattern, without its anchor:
    // `(?<![#@-])\b<prefix>([1-9]\d*)(?!\w)`, with `/u`.
    let is_word = |character: char| character.is_alphanumeric() || character == '_';
    let chars: Vec<char> = text.chars().collect();
    (0..chars.len()).any(|at| {
        if !matches!(chars[at], 'B' | 'E' | 'K' | 'W')
            || at > 0 && (is_word(chars[at - 1]) || matches!(chars[at - 1], '#' | '@' | '-'))
            || !matches!(chars.get(at + 1), Some('1'..='9'))
        {
            return false;
        }
        let end = (at + 1..chars.len())
            .find(|&next| !chars[next].is_ascii_digit())
            .unwrap_or(chars.len());
        // `(?:#([-\w\d]+))?` may follow; the name can't run into a word.
        chars
            .get(end)
            .is_none_or(|&next| next == '#' || !is_word(next))
    })
}

/// Renders `texts` for `viewer` as PHP's `PhabricatorMarkupEngine` does
/// for the Phabricator style, or a fallback for what Rust's engine draws
/// otherwise: references to objects that exist (PHP draws tags with
/// hovercards), code blocks (Pygments), images, icons and embeds, and
/// mentions of users who are away (PHP's red or orange dot). Mentions render as PHP's tags;
/// their hovercards are numbered marks ([`phab_remarkup::storage::META_MARK`])
/// for the caller to replace with the metadata IDs.
pub(crate) async fn render_phui<S: WebState>(
    state: &S,
    viewer: &Viewer,
    texts: &[&str],
) -> Result<Vec<String>, PageError> {
    render_phui_marked(state, viewer, texts, false, None).await
}

/// A rendering in PHP's markup cache (`cache_markupcache`, filled by
/// `PhabricatorMarkupEngine::process()`): the text marked up by the block
/// rules (`output`), whose span rules stored their HTML (`storage`) behind
/// tokens (`\x01<n>Z`, their keys). The views those rules render as they mark text up
/// (navigation sequences, Review Helper's icons) keep the metadata IDs of
/// the render which filled the cache.
#[derive(Debug, Default)]
pub(crate) struct CachedMarkup {
    pub(crate) output: String,
    storage: HashMap<String, String>,
}

impl CachedMarkup {
    /// Reads a cache entry, or `None` for one Rust can't read.
    pub(crate) fn parse(data: &[u8]) -> Option<Self> {
        use phab_db::phpser::{Key, Value};
        // A `PhutilSafeHTML`'s content, or a string.
        fn html(value: &Value) -> Option<String> {
            match value {
                Value::Str(text) => String::from_utf8(text.clone()).ok(),
                Value::Object { class, properties } if class == "PhutilSafeHTML" => {
                    match properties.as_slice() {
                        [(_, Value::Str(text))] => String::from_utf8(text.clone()).ok(),
                        _ => None,
                    }
                }
                _ => None,
            }
        }
        let Value::Array(entries) = phab_db::phpser::unserialize_objects(data).ok()? else {
            return None;
        };
        let get = |name: &str| {
            entries
                .iter()
                .find(|(key, _)| *key == Key::Str(name.as_bytes().to_vec()))
                .map(|(_, value)| value)
        };
        let output = html(get("output")?)?;
        let mut storage = HashMap::new();
        if let Some(Value::Array(stored)) = get("storage") {
            for (key, value) in stored {
                let key = match key {
                    Key::Str(key) => String::from_utf8(key.clone()).ok()?,
                    Key::Int(key) => key.to_string(),
                };
                // Views (`{icon}`) render as PHP restores the text.
                if let Some(html) = html(value) {
                    storage.insert(key, html);
                }
            }
        }
        Some(Self { output, storage })
    }

    /// The navigation sequences, in the order of the text: the stored
    /// HTML behind the tokens of the output, and of the stored HTML they
    /// hold.
    pub(crate) fn nav_sequences(&self) -> Vec<&str> {
        let mut found = Vec::new();
        self.collect_nav_sequences(&self.output, &mut found, 0);
        found
    }

    fn collect_nav_sequences<'a>(&'a self, text: &'a str, found: &mut Vec<&'a str>, depth: usize) {
        if depth > 8 {
            return;
        }
        let mut rest = text;
        while let Some(at) = rest.find('\x01') {
            rest = &rest[at + 1..];
            let digits = rest.bytes().take_while(u8::is_ascii_digit).count();
            if digits == 0 || rest.as_bytes().get(digits) != Some(&b'Z') {
                continue;
            }
            let key = format!("\x01{}", &rest[..=digits]);
            rest = &rest[digits + 1..];
            let Some(stored) = self.storage.get(&key) else {
                continue;
            };
            if stored.starts_with("<span class=\"remarkup-nav-sequence\">") {
                found.push(stored);
            } else {
                self.collect_nav_sequences(stored, found, depth + 1);
            }
        }
    }
}

/// The end of the `<span>` `text` starts with, after its `</span>`.
fn matching_span_end(text: &str) -> Option<usize> {
    let mut depth = 0usize;
    let mut at = 0;
    loop {
        let rest = &text[at..];
        let open = rest.find("<span");
        let close = rest.find("</span>")?;
        match open {
            Some(open) if open < close => {
                depth += 1;
                at += open + "<span".len();
            }
            _ => {
                depth = depth.checked_sub(1)?;
                at += close + "</span>".len();
                if depth == 0 {
                    return Some(at);
                }
            }
        }
    }
}

/// Replaces the navigation sequences of `output` (Rust's rendering) with
/// `cached` ones, in order: false if they don't pair up.
pub(crate) fn replace_nav_sequences(output: &mut String, cached: &[&str]) -> bool {
    const OPEN: &str = "<span class=\"remarkup-nav-sequence\">";
    let mut result = String::with_capacity(output.len());
    let mut rest = output.as_str();
    let mut cached = cached.iter();
    while let Some(at) = rest.find(OPEN) {
        result.push_str(&rest[..at]);
        rest = &rest[at..];
        let end = matching_span_end(rest);
        let (Some(end), Some(replacement)) = (end, cached.next()) else {
            return false;
        };
        result.push_str(replacement);
        rest = &rest[end..];
    }
    if cached.next().is_some() {
        return false;
    }
    result.push_str(rest);
    *output = result;
    true
}

/// The code blocks PHP highlighted (Pygments), as its markup cache keeps
/// them: the highlighted code by language and code. Rust's engine draws
/// the blocks around it like PHP. With a highlighter, the code PHP hasn't
/// cached is highlighted as PHP's code block rule would
/// (`PhutilRemarkupCodeBlockRule::highlightSource()`, Pygments).
#[derive(Debug, Default)]
pub(crate) struct CachedCode(CodeMap, Option<phab_remarkup::syntax::Engine>);

/// Highlighted code, by language and code.
type CodeMap = HashMap<(Vec<u8>, Vec<u8>), String>;

impl CachedCode {
    /// Adds the code blocks of a cached rendering (the `output` of a
    /// `cache_markupcache` entry): each block's `data-code-lang` and the
    /// content of its `<pre class="remarkup-code">`.
    pub(crate) fn add(&mut self, cached: &str) {
        const LANGUAGE: &str = "data-code-lang=\"";
        let mut rest = cached;
        while let Some(at) = rest.find(LANGUAGE) {
            rest = &rest[at + LANGUAGE.len()..];
            let Some(end) = rest.find('"') else { break };
            let language = rest[..end].to_owned();
            let Some(pre) = rest.find("<pre class=\"remarkup-code") else {
                break;
            };
            rest = &rest[pre..];
            let (Some(open), Some(close)) = (rest.find('>'), rest.find("</pre>")) else {
                break;
            };
            if close < open {
                break;
            }
            let content = &rest[open + 1..close];
            rest = &rest[close..];
            let code = decode_html(content);
            self.0.insert(
                (language.into_bytes(), rtrim_whitespace(&code).to_vec()),
                content.to_owned(),
            );
        }
    }

    /// Highlights the code PHP hasn't cached with `engine`, as PHP would
    /// render it again.
    pub(crate) fn highlight_missing(&mut self, engine: phab_remarkup::syntax::Engine) {
        self.1 = Some(engine);
    }

    /// The code PHP highlighted for `code` in `language`.
    fn get_in<'a>(map: &'a CodeMap, language: &[u8], code: &[u8]) -> Option<&'a String> {
        map.get(&(language.to_vec(), rtrim_whitespace(code).to_vec()))
    }
}

/// `rtrim()` with PHP's default characters.
fn rtrim_whitespace(text: &[u8]) -> &[u8] {
    let end = text
        .iter()
        .rposition(|byte| !b" \t\n\r\0\x0B".contains(byte))
        .map_or(0, |at| at + 1);
    &text[..end]
}

/// The text of highlighted HTML: without its tags, with the entities
/// Pygments and `htmlspecialchars()` write decoded.
fn decode_html(html: &str) -> Vec<u8> {
    let mut text = String::with_capacity(html.len());
    let mut rest = html;
    while let Some(at) = rest.find('<') {
        text.push_str(&rest[..at]);
        rest = rest[at..].find('>').map_or("", |end| &rest[at + end + 1..]);
    }
    text.push_str(rest);
    text.replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&#39;", "'")
        .replace("&#039;", "'")
        .replace("&amp;", "&")
        .into_bytes()
}

/// [`render_phui()`], keeping the `early` marks of the views block rules
/// render as they mark text up when `early` (see [`number_all_marks()`]):
/// the caller replaces them with the IDs PHP's markup cache holds, if it
/// holds the text. With `code`, code blocks show the code PHP highlighted
/// (or go to PHP), and navigation sequences are left for the caller to
/// replace with PHP's cached ones ([`replace_nav_sequences()`]).
pub(crate) async fn render_phui_marked<S: WebState>(
    state: &S,
    viewer: &Viewer,
    texts: &[&str],
    early: bool,
    code: Option<&CachedCode>,
) -> Result<Vec<String>, PageError> {
    let config = phab_app_differential::markup::engine_config(state.config());
    render_phui_with(state, viewer, texts, (early, code), config).await
}

/// [`render_phui_marked()`] with the engine's context object, a revision
/// (`setContextObject()`): mentions of users who can't see it are exiled,
/// as `PhabricatorMentionRemarkupRule` marks them.
pub(crate) async fn render_phui_marked_in<S: WebState>(
    state: &S,
    viewer: &Viewer,
    texts: &[&str],
    (early, code): (bool, Option<&CachedCode>),
    context: Option<&storage::Revision>,
) -> Result<Vec<String>, PageError> {
    let config = phab_app_differential::markup::engine_config(state.config());
    render_phui_in(state, viewer, texts, (early, code), (config, context)).await
}

/// A text panel's one-off has the panel as its engine's context object,
/// which [`mark_exiled_users()`] doesn't check: mentions of disabled users
/// there stay PHP's (as before `wip/shared-tail-2`), and the panel refuses
/// mentions when its policy isn't one every user meets.
async fn refuse_disabled_mentions<S: WebState>(
    state: &S,
    config: &phab_remarkup::Config,
    texts: &[&str],
) -> Result<(), PageError> {
    let engine = phab_remarkup::phabricator::engine(config.clone());
    let names: Vec<String> = texts
        .iter()
        .flat_map(|text| {
            engine
                .prepare(text.as_bytes(), Mode::Html)
                .mentioned_usernames()
        })
        .filter_map(|name| String::from_utf8(name).ok())
        .collect();
    if names.is_empty() {
        return Ok(());
    }
    let names: Vec<&str> = names.iter().map(String::as_str).collect();
    if phab_auth::user::load_users_by_username(state.database(), &names)
        .await?
        .iter()
        .any(|user| user.is_disabled)
    {
        return Err(PageError::Fallback(
            "mentions of disabled users in a context",
        ));
    }
    Ok(())
}

/// [`render_phui()`] of a README, with the `diffusion-readme` ruleset:
/// without preserved line breaks, and with the headers' anchors.
pub(crate) async fn render_phui_readme<S: WebState>(
    state: &S,
    viewer: &Viewer,
    text: &str,
) -> Result<String, PageError> {
    let config = phab_remarkup::Config {
        preserve_linebreaks: false,
        generate_toc: true,
        ..phab_app_differential::markup::engine_config(state.config())
    };
    let mut outputs = render_phui_with(state, viewer, &[text], (false, None), config).await?;
    Ok(outputs.pop().unwrap_or_default())
}

/// [`render_phui()`] of a `PhabricatorMarkupOneOff` without preserved
/// line breaks (the `nolinebreaks` engine), whose markup engine has a
/// context object everyone who can log in sees: mentions of disabled
/// users, whom PHP's policy filter may mark as unable to see it, are
/// PHP's. Its block views and code blocks come from PHP's markup cache
/// (`getMarkupFieldKey()` without a fragment: `<digest>:oneoff@…`), as
/// [`render_phui_views()`] reads them.
pub(crate) async fn render_phui_oneoff<S: WebState>(
    state: &S,
    viewer: &Viewer,
    text: &str,
) -> Result<String, PageError> {
    let config = phab_remarkup::Config {
        preserve_linebreaks: false,
        ..phab_app_differential::markup::engine_config(state.config())
    };
    refuse_disabled_mentions(state, &config, &[text]).await?;
    let fragment = format!(
        "{}:oneoff",
        phab_core::hash::digest_for_index(text.as_bytes())
    );
    let mut outputs = render_phui_cached(
        state,
        viewer,
        &[text],
        &[fragment],
        config,
        Uncached::Fallback,
    )
    .await?;
    Ok(outputs.pop().unwrap_or_default())
}

/// A code block: its language and its code.
type CodeKey = (Vec<u8>, Vec<u8>);

/// Highlights code blocks as PHP's code block rule does, in a blocking
/// task (Pygments): the HTML in the `<pre>`, by language and code.
async fn highlight_code(
    syntax: phab_remarkup::syntax::Engine,
    blocks: Vec<CodeKey>,
) -> Result<Vec<(CodeKey, String)>, PageError> {
    tokio::task::spawn_blocking(move || {
        blocks
            .into_iter()
            .map(|(language, source)| {
                let html = syntax
                    .highlight_source(Some(&language), &source)
                    .map_err(|unsupported| PageError::Fallback(unsupported.0))?;
                let html = String::from_utf8(rtrim_whitespace(html.as_bytes()).to_vec())
                    .map_err(|_| PageError::Fallback("code Pygments doesn't give as UTF-8"))?;
                Ok(((language, rtrim_whitespace(&source).to_vec()), html))
            })
            .collect()
    })
    .await
    .map_err(|error| PageError::Internal(Box::new(error)))?
}

/// [`render_phui_marked()`] with the engine's configuration.
async fn render_phui_with<S: WebState>(
    state: &S,
    viewer: &Viewer,
    texts: &[&str],
    (early, code): (bool, Option<&CachedCode>),
    config: phab_remarkup::Config,
) -> Result<Vec<String>, PageError> {
    render_phui_in(state, viewer, texts, (early, code), (config, None)).await
}

/// [`render_phui_with()`] with the engine's context object, if any.
async fn render_phui_in<S: WebState>(
    state: &S,
    viewer: &Viewer,
    texts: &[&str],
    (early, code): (bool, Option<&CachedCode>),
    (config, context): (phab_remarkup::Config, Option<&storage::Revision>),
) -> Result<Vec<String>, PageError> {
    let unsupported = || PageError::Fallback("remarkup Rust can't render like PHP");
    if texts
        .iter()
        .any(|text| text.contains('\x02') || names_unported_objects(text))
    {
        return Err(unsupported());
    }
    // The highlighter answers from PHP's cache, and keeps the code it
    // doesn't know.
    let missed: Arc<Mutex<Vec<CodeKey>>> = Arc::default();
    let known: Arc<Mutex<CodeMap>> = Arc::new(Mutex::new(
        code.map(|code| code.0.clone()).unwrap_or_default(),
    ));
    let highlighter = {
        let (missed, known) = (Arc::clone(&missed), Arc::clone(&known));
        Highlighter(Arc::new(move |language: &[u8], source: &[u8]| {
            let known = known.lock().ok()?;
            let cached = CachedCode::get_in(&known, language, source);
            if cached.is_none()
                && let Ok(mut missed) = missed.lock()
            {
                missed.push((language.to_vec(), source.to_vec()));
            }
            cached.map(|html| Markup::html(html.clone()))
        }))
    };
    let engine = phab_remarkup::phabricator::engine(phab_remarkup::Config {
        phui_tags: true,
        highlighter: Some(highlighter),
        ..config
    });
    let prepared: Vec<Prepared<'_>> = texts
        .iter()
        .map(|text| engine.prepare(text.as_bytes(), Mode::Html))
        .collect();
    // `#hashtag`s: `loadNamedObjects()` keeps the projects one of whose
    // slugs is the hashtag as written, lowercased
    // (`phutil_utf8_strtolower()`), which is Rust's lookup; the query's
    // normalized slug (`normalizeProjectSlug()`) only finds candidates.
    // Rust's lowercase is PHP's for ASCII: other hashtags are PHP's.
    if prepared.iter().any(|text| {
        text.object_references()
            .iter()
            .any(|(prefix, id)| *prefix == "#" && !id.is_ascii())
    }) {
        return Err(unsupported());
    }
    let mut resolved = resolve(state, viewer, &prepared).await?;
    // Files Rust doesn't find visible may be visible to PHP through what
    // they are attached to: whether to show them is PHP's.
    if prepared.iter().any(|text| {
        text.object_references()
            .into_iter()
            .any(|(prefix, id)| prefix == "F" && !resolved.objects.contains_key(&("F", id)))
    }) {
        return Err(unsupported());
    }
    // References to revisions, Herald rules, repositories, commits and
    // files, image embeds, and root projects render as PHP's tags; other
    // objects, other embeds of files (the output says) and unreachable
    // commits (whose handle names their rewrite, as Rust doesn't) are
    // PHP's.
    if resolved.objects.iter().any(|((prefix, _), handle)| {
        !(matches!(*prefix, "D" | "H" | "r" | "R" | "F")
            || prefix.is_empty() && handle.reference_text.is_none()
            || *prefix == "#" && handle.tag.is_some())
    }) || !resolved.handles.is_empty()
        || !resolved.repositories.is_empty()
    {
        return Err(unsupported());
    }
    let mentioned: Vec<Phid> = resolved
        .users
        .values()
        .map(|user| Phid::new(user.phid.as_str()))
        .collect();
    // Disabled users and users who can't be reached have their dots
    // (`MentionedUser`); users who are away are PHP's.
    if phab_auth::user::any_away(state.database(), &mentioned, state.now()).await? != Some(false) {
        return Err(PageError::Fallback("mentions of users who are away"));
    }
    if let Some(revision) = context {
        let users = phab_auth::user::load_users_by_phid(state.database(), &mentioned).await?;
        mark_exiled_users(state, revision, &users, &mut resolved).await?;
    }
    let mut finished: Vec<Markup> = prepared
        .into_iter()
        .map(|prepared| engine.finish(prepared, resolved.clone()).output)
        .collect();
    let unknown_code = std::mem::take(&mut *missed.lock().map_err(|_| unsupported())?);
    let mut missing = !unknown_code.is_empty();
    if let Some(syntax) = code.and_then(|code| code.1.clone())
        && missing
    {
        // PHP highlights the code it hasn't cached as it renders: so does
        // Rust, then renders the texts again with it.
        let fresh = highlight_code(syntax, unknown_code).await?;
        known.lock().map_err(|_| unsupported())?.extend(fresh);
        finished = texts
            .iter()
            .map(|text| {
                let prepared = engine.prepare(text.as_bytes(), Mode::Html);
                engine.finish(prepared, resolved.clone()).output
            })
            .collect();
        missing = !missed.lock().map_err(|_| unsupported())?.is_empty();
    }
    finished
        .into_iter()
        .map(|output| checked_output(output, early, code.is_some(), missing))
        .collect()
}

/// The mentioned users who can't see the context object `revision`
/// (`PhabricatorPolicyFilterSet` with each user as the viewer, as
/// `didMarkupText()` asks): the users whose tag PHP exiles.
async fn mark_exiled_users<S: WebState>(
    state: &S,
    revision: &storage::Revision,
    users: &[phab_auth::user::User],
    resolved: &mut Resolved,
) -> Result<(), PageError> {
    for user in users {
        let sees = storage::visible_revisions(
            state.database(),
            state.config(),
            &user.viewer(),
            vec![revision.clone()],
            state.now(),
        )
        .await
        .map_err(|error| PageError::Internal(Box::new(error)))?;
        if sees.is_empty() {
            for mentioned in resolved.users.values_mut() {
                if mentioned.phid == user.phid.as_str() {
                    mentioned.can_view_context = false;
                }
            }
        }
    }
    Ok(())
}

/// A marked output whose exiled mentions (see [`mark_exiled_users()`])
/// render as an engine without a context object renders them: without
/// the crossed eye, and with a plain hovercard mark. Only the metadata of
/// the result counts (the editor's markups, which nothing shows).
pub(crate) fn without_exile(output: &str) -> String {
    const ICON: &str = "<span class=\"visual-only phui-icon-view phui-font-fa fa-eye-slash red\" \
                        data-meta=\"\x02";
    const ICON_END: &str = ":icon\x02\" aria-hidden=\"true\"></span>";
    let mut output = output.replace(
        "phui-tag-view phui-tag-type-person phui-tag-icon-view phui-tag-exiled ",
        "phui-tag-view phui-tag-type-person ",
    );
    let mut from = 0;
    while let Some(start) = output[from..].find(ICON).map(|at| from + at) {
        let digits = &output[start + ICON.len()..];
        let length = digits.bytes().take_while(u8::is_ascii_digit).count();
        if length > 0 && digits[length..].starts_with(ICON_END) {
            output.replace_range(start..start + ICON.len() + length + ICON_END.len(), "");
            from = start;
        } else {
            from = start + ICON.len();
        }
    }
    output.replace(":^PHID-", ":PHID-")
}

/// An output of [`render_phui_with()`], or why PHP's would differ: views
/// Rust doesn't draw like PHP, navigation sequences and code blocks
/// without PHP's cache (`code`), code PHP hasn't highlighted (`missing`).
fn checked_output(
    output: Markup,
    early: bool,
    code: bool,
    missing: bool,
) -> Result<String, PageError> {
    let unsupported = || PageError::Fallback("remarkup Rust can't render like PHP");
    let output = String::from_utf8(output.into_bytes()).map_err(|_| unsupported())?;
    let unported = [
        // Views block and navigation rules render as they mark text up:
        // PHP's markup cache keeps their metadata IDs from the render
        // which filled it, so the page depends on the cache.
        "\x02early\x02",
        // External images (PHP's proxy), files which aren't images.
        "remarkup-external-image",
        "remarkup-file-link",
        "class=\"remarkup-object",
        "class=\"remarkup-project",
        "class=\"remarkup-mention",
        // Links to objects other than revisions (users).
        "class=\"remarkup-handle",
        "<iframe",
        "<video",
        "<audio",
    ];
    if unported
        .iter()
        .any(|needle| output.contains(needle) && !(early && *needle == "\x02early\x02"))
    {
        return Err(unsupported());
    }
    if !marks_pair_up(&output) {
        return Err(PageError::Fallback(
            "names with the metadata marks' separator",
        ));
    }
    if output.contains("remarkup-nav-sequence") && !code {
        return Err(unsupported());
    }
    if output.contains("remarkup-code") {
        if !code {
            return Err(unsupported());
        }
        if missing {
            return Err(PageError::Fallback("code blocks PHP hasn't highlighted"));
        }
    }
    Ok(output)
}

/// The metadata mark of a view a block rule renders as it marks text up.
/// Whether every `\x02` of an output pairs into one of the engine's own
/// marks (`early`, `earlytag`, `<n>:<target>`, `object<n>:<target>`). The
/// source is refused when it has one, but a name from the database (a
/// revision's title, a rule's, a repository's or a project's name, a
/// commit's summary, a file's alt text) may carry one: it would pair with
/// the next mark, and numbering the marks would drop the markup between
/// them.
fn marks_pair_up(output: &str) -> bool {
    let mut parts = output.split('\x02').skip(1);
    while let Some(mark) = parts.next() {
        if parts.next().is_none() {
            return false;
        }
        let numbered = || {
            let mark = mark
                .strip_prefix(phab_remarkup::storage::OBJECT_MARK)
                .unwrap_or(mark);
            mark.split_once(':').is_some_and(|(number, target)| {
                !number.is_empty()
                    && number.bytes().all(|byte| byte.is_ascii_digit())
                    && !target.is_empty()
                    && target
                        .bytes()
                        .all(|byte| byte.is_ascii_alphanumeric() || b"~^:-_.".contains(&byte))
            })
        };
        if !(mark == "early" || mark == "earlytag" || numbered()) {
            return false;
        }
    }
    true
}

const EARLY_MARK: &str = "\x02early\x02";

/// The key `PHUIRemarkupView::getContentCacheFragment()` gives a one-off
/// rendering of `text` (`PhabricatorMarkupOneOff::getMarkupFieldKey()`),
/// before the engine's version and custom rules PHP appends
/// (`@<version>@<rules>`): the digests of the text and of the options
/// (`array('toc' => $generate_toc)`, serialized).
pub(crate) fn oneoff_cache_fragment(text: &str, generate_toc: Option<bool>) -> String {
    use phab_db::phpser::{Key, Value};
    let toc = generate_toc.map_or(Value::Null, Value::Bool);
    let options = phab_db::phpser::serialize(&Value::Array(vec![(Key::Str(b"toc".to_vec()), toc)]));
    format!(
        "remarkup({}, {})",
        phab_core::hash::digest_for_index(text.as_bytes()),
        phab_core::hash::digest_for_index(&options)
    )
}

/// The entry of PHP's markup cache (`loadPreprocessorCaches()`) whose key
/// starts with `fragment` and `@`: PHP appends the engine's version and a
/// digest of its custom rules, which Rust doesn't know. More than one entry
/// (an older version's) goes to PHP.
pub(crate) async fn cached_markup<S: WebState>(
    state: &S,
    fragment: &str,
) -> Result<Option<CachedMarkup>, PageError> {
    let database = state.database();
    let sql = format!(
        "SELECT cacheData FROM {} WHERE cacheKey LIKE ?",
        database.table("cache", "cache_markupcache")
    );
    let pattern: String = fragment
        .chars()
        .flat_map(|c| match c {
            '%' | '_' | '\\' => vec!['\\', c],
            c => vec![c],
        })
        .chain("@%".chars())
        .collect();
    let found = phab_db::sqlx::query(&sql)
        .bind(pattern)
        .fetch_all(database.pool())
        .await
        .map_err(phab_db::DbError::from)?;
    let row = match found.as_slice() {
        [] => return Ok(None),
        [row] => row,
        _ => return Err(PageError::Fallback("markup cached more than once")),
    };
    let data: Vec<u8> = phab_db::sqlx::Row::try_get(row, "cacheData")
        .map_err(|error| PageError::from(phab_db::DbError::from(error)))?;
    CachedMarkup::parse(&data)
        .map(Some)
        .ok_or(PageError::Fallback("markup cache entries Rust can't read"))
}

/// `PHUIRemarkupView`s without options (`PhabricatorMarkupOneOff` with
/// the default engine, preserving line breaks) and without a context
/// object, marked up as PHP does when its markup cache holds the one-offs
/// (`remarkup(<digest>, <digest>)@…`): with the code blocks it highlighted
/// and the views block rules rendered (navigation sequences) with the
/// metadata IDs of the render which filled the cache; the views
/// `restore()` renders keep their marks, for the caller to number when PHP
/// renders the view ([`number_marks()`]). Texts whose block views PHP
/// hasn't cached go to PHP.
pub(crate) async fn render_phui_views<S: WebState>(
    state: &S,
    viewer: &Viewer,
    texts: &[&str],
) -> Result<Vec<String>, PageError> {
    let fragments: Vec<String> = texts
        .iter()
        .map(|text| oneoff_cache_fragment(text, None))
        .collect();
    let config = phab_app_differential::markup::engine_config(state.config());
    render_phui_cached(state, viewer, texts, &fragments, config, Uncached::Fallback).await
}

/// What [`render_phui_cached()`] does with a text whose block views
/// (navigation sequences, Review Helper's icons) PHP hasn't cached.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Uncached {
    /// Goes to PHP.
    Fallback,
    /// Renders them as PHP does when it fills the cache
    /// (`loadPreprocessorCaches()` without a row: `preprocessText()`
    /// renders the block views then, taking the next metadata IDs before
    /// `postprocessText()` restores the others): their marks stay `early`
    /// for [`number_marks()`], which numbers them first. Only for a caller
    /// which numbers the marks where PHP renders the view.
    RenderNow,
}

/// [`render_phui_marked()`] of `texts` with `config`, whose block views
/// and code blocks come from PHP's markup cache entries under `fragments`
/// ([`cached_markup()`]); texts whose block views PHP hasn't cached go to
/// PHP.
async fn render_phui_cached<S: WebState>(
    state: &S,
    viewer: &Viewer,
    texts: &[&str],
    fragments: &[String],
    config: phab_remarkup::Config,
    uncached: Uncached,
) -> Result<Vec<String>, PageError> {
    let mut cached = Vec::with_capacity(texts.len());
    let mut code = CachedCode::default();
    for fragment in fragments {
        let entry = cached_markup(state, fragment).await?;
        if let Some(entry) = &entry {
            code.add(&entry.output);
        }
        cached.push(entry);
    }
    if let Ok(engine) = crate::syntax::engine(state.config()) {
        code.highlight_missing(engine);
    }
    let mut outputs = render_phui_with(state, viewer, texts, (true, Some(&code)), config).await?;
    for (output, entry) in outputs.iter_mut().zip(&cached) {
        match entry {
            Some(entry) => {
                if output.contains("remarkup-nav-sequence")
                    && !replace_nav_sequences(output, &entry.nav_sequences())
                {
                    return Err(PageError::Fallback(
                        "navigation sequences unlike PHP's cached ones",
                    ));
                }
                if output.contains(EARLY_MARK) {
                    let ids = data_meta_ids(&entry.output);
                    if ids.len() != output.matches(EARLY_MARK).count() {
                        return Err(PageError::Fallback("markup cache entries Rust can't read"));
                    }
                    for id in ids {
                        *output = output.replacen(EARLY_MARK, &id, 1);
                    }
                }
            }
            None if uncached == Uncached::Fallback
                && (output.contains(EARLY_MARK) || output.contains("remarkup-nav-sequence")) =>
            {
                return Err(PageError::Fallback("one-off markup PHP hasn't cached"));
            }
            None => {}
        }
    }
    Ok(outputs)
}

/// One [`render_phui_views()`], rendered now: its marks numbered, in the
/// `phabricator-remarkup` block `didMarkupText()` wraps it in.
pub(crate) async fn render_phui_view<S: WebState>(
    state: &S,
    viewer: &Viewer,
    resources: &mut crate::phui::Resources,
    text: &str,
) -> Result<String, PageError> {
    let mut output = render_phui_views(state, viewer, &[text])
        .await?
        .pop()
        .unwrap_or_default();
    number_marks(resources, &mut output);
    resources.require("phabricator-remarkup-css");
    Ok(crate::phui::div("phabricator-remarkup", &output))
}

/// [`render_phui_view()`], whose block views PHP hasn't cached render as
/// PHP renders them on the visit which fills the cache: their metadata IDs
/// are numbered now, before those of the views `restore()` renders
/// ([`Uncached::RenderNow`]). `resources` must be the page's, at the point
/// PHP renders the view.
pub(crate) async fn render_phui_view_uncached_too<S: WebState>(
    state: &S,
    viewer: &Viewer,
    resources: &mut crate::phui::Resources,
    text: &str,
) -> Result<String, PageError> {
    let fragments = [oneoff_cache_fragment(text, None)];
    let config = phab_app_differential::markup::engine_config(state.config());
    let mut output = render_phui_cached(
        state,
        viewer,
        &[text],
        &fragments,
        config,
        Uncached::RenderNow,
    )
    .await?
    .pop()
    .unwrap_or_default();
    number_marks(resources, &mut output);
    resources.require("phabricator-remarkup-css");
    Ok(crate::phui::div("phabricator-remarkup", &output))
}

/// [`render_phui_view()`] of form instructions
/// (`appendRemarkupInstructions()`): a `PHUIRemarkupView` with
/// `OPTION_PRESERVE_LINEBREAKS` off, whose one-off PHP caches under the
/// same key (the options' digest only holds the table of contents).
pub(crate) async fn render_phui_instructions<S: WebState>(
    state: &S,
    viewer: &Viewer,
    resources: &mut crate::phui::Resources,
    text: &str,
) -> Result<String, PageError> {
    let config = phab_remarkup::Config {
        preserve_linebreaks: false,
        ..phab_app_differential::markup::engine_config(state.config())
    };
    let fragments = [oneoff_cache_fragment(text, None)];
    let mut output = render_phui_cached(
        state,
        viewer,
        &[text],
        &fragments,
        config,
        Uncached::Fallback,
    )
    .await?
    .pop()
    .unwrap_or_default();
    number_marks(resources, &mut output);
    resources.require("phabricator-remarkup-css");
    Ok(crate::phui::div("phabricator-remarkup", &output))
}

/// A `PhabricatorMarkupOneOff` with the default engine (preserving line
/// breaks) whose markup cache is disabled (`setDisableCache(true)`),
/// rendered now: its code blocks highlighted and its block views
/// rendered as PHP renders them on every request, its marks numbered, in
/// the `phabricator-remarkup` block `didMarkupText()` wraps it in.
pub(crate) async fn render_phui_uncached<S: WebState>(
    state: &S,
    viewer: &Viewer,
    resources: &mut crate::phui::Resources,
    text: &str,
) -> Result<String, PageError> {
    let mut code = CachedCode::default();
    if let Ok(engine) = crate::syntax::engine(state.config()) {
        code.highlight_missing(engine);
    }
    let config = phab_app_differential::markup::engine_config(state.config());
    let mut output = render_phui_with(state, viewer, &[text], (true, Some(&code)), config)
        .await?
        .pop()
        .unwrap_or_default();
    number_marks(resources, &mut output);
    resources.require("phabricator-remarkup-css");
    Ok(crate::phui::div("phabricator-remarkup", &output))
}

/// `RemarkupProcessConduitAPIMethod`: each of `texts` marked up by one
/// engine of `config` without the markup cache (`markupText()`), as PHP's
/// Conduit method renders them: Phabricator's rules as `PHUITagView`s and
/// icons, code blocks highlighted now, block views rendered now, and the
/// metadata IDs of their views numbered by the call's one static response
/// (block 0), text after text. What the pages leave to PHP (objects other
/// than revisions, files, images, mentions PHP marks) is a fallback.
pub async fn render_conduit<S: WebState>(
    state: &S,
    viewer: &Viewer,
    texts: &[&str],
    config: phab_remarkup::Config,
) -> Result<Vec<String>, PageError> {
    let mut code = CachedCode::default();
    if let Ok(engine) = crate::syntax::engine(state.config()) {
        code.highlight_missing(engine);
    }
    let mut outputs = render_phui_with(state, viewer, texts, (true, Some(&code)), config).await?;
    let mut resources = crate::phui::Resources::new(0);
    for output in &mut outputs {
        number_marks(&mut resources, output);
    }
    Ok(outputs)
}

/// The metadata IDs (`data-meta`) of a cached rendering, in order.
fn data_meta_ids(output: &str) -> Vec<String> {
    let mut ids = Vec::new();
    let mut rest = output;
    while let Some(at) = rest.find("data-meta=\"") {
        rest = &rest[at + "data-meta=\"".len()..];
        let Some(end) = rest.find('"') else { break };
        ids.push(rest[..end].to_owned());
        rest = &rest[end..];
    }
    ids
}

/// Numbers the metadata marks of an output of [`render_phui()`] (see
/// [`number_all_marks()`]).
pub(crate) fn number_marks(resources: &mut crate::phui::Resources, output: &mut String) {
    number_all_marks(resources, std::slice::from_mut(output), None);
}

/// The object marks of an output (`object<n>:`), in order: hovercards of
/// object tags and image embeds' lightbox metadata.
fn number_object_marks(resources: &mut crate::phui::Resources, output: &mut String) {
    let object_marks = format!("\x02{}", phab_remarkup::storage::OBJECT_MARK);
    let mut count = 0;
    while output.contains(&object_marks) {
        count += 1;
        let prefix = format!("{object_marks}{count}:");
        let Some(start) = output.find(&prefix) else {
            break;
        };
        let after = start + prefix.len();
        let Some(end) = output[after..].find('\x02') else {
            break;
        };
        let target = output[after..after + end].to_owned();
        let id = if let Some(lightbox) = target.strip_prefix("lightbox:") {
            // `renderImageFile()`: its resource, then the link's
            // metadata.
            resources.require("phui-lightbox-css");
            resources.add_metadata(lightbox_metadata(lightbox))
        } else {
            resources.require("phui-tag-view-css");
            resources.init_behavior("phui-hovercards");
            resources.add_metadata(serde_json::json!({
                "hovercardSpec": { "objectPHID": target },
            }))
        };
        output.replace_range(start..=after + end, &id);
    }
}

/// Numbers the metadata marks of the outputs of [`render_phui()`] in the
/// order PHP renders their views: the views block rules render as they
/// mark up their block (`early` marks), text by text, then the views
/// `restore()` renders, text by text. A mention's `PHUITagView` takes its
/// hovercard (with the markup engine's context object, if any), an icon
/// (`PHUIIconView`) empty metadata.
pub(crate) fn number_all_marks(
    resources: &mut crate::phui::Resources,
    outputs: &mut [String],
    context: Option<&Phid>,
) {
    const EARLY: &str = "\x02early\x02";
    const EARLY_TAG: &str = "\x02earlytag\x02";
    for output in outputs.iter_mut() {
        loop {
            let (icon, tag) = (output.find(EARLY), output.find(EARLY_TAG));
            match (icon, tag) {
                // A navigation sequence's tag, rendered at once.
                (_, Some(tag)) if icon.is_none_or(|icon| tag < icon) => {
                    resources.require("phui-tag-view-css");
                    output.replace_range(tag..tag + EARLY_TAG.len(), "");
                }
                (Some(icon), _) => {
                    resources.require("phui-icon-view-css");
                    resources.require("phui-font-icon-base-css");
                    resources.require("font-fontawesome");
                    let id = resources.add_metadata(serde_json::json!([]));
                    output.replace_range(icon..icon + EARLY.len(), &id);
                }
                _ => break,
            }
        }
    }
    for output in outputs.iter_mut() {
        if !output.contains('\x02') {
            continue;
        }
        // The object tags `didMarkupText()` rendered, before `restore()`
        // renders the mentions' (`PHUITagView` without a context object).
        number_object_marks(resources, output);
        let mut marks: Vec<(usize, String, String)> = Vec::new();
        let mut rest = output.as_str();
        while let Some(start) = rest.find('\x02') {
            let after = &rest[start + 1..];
            let Some(end) = after.find('\x02') else {
                break;
            };
            let mark = &after[..end];
            if let Some((number, target)) = mark.split_once(':')
                && let Ok(number) = number.parse()
            {
                marks.push((number, target.to_owned(), format!("\x02{mark}\x02")));
            }
            rest = &after[end + 1..];
        }
        marks.sort_by_key(|(number, _, _)| *number);
        let tagged: Vec<bool> = (0..marks.len())
            .map(|at| {
                marks
                    .get(at + 1)
                    .is_some_and(|next| next.1.starts_with(['~', '^']))
            })
            .collect();
        for ((_, target, mark), tagged) in marks.into_iter().zip(tagged) {
            if tagged {
                // A handle tag's icon: `render()` takes the tag's
                // attributes (its resources) before its content.
                resources.require("phui-tag-view-css");
                resources.init_behavior("phui-hovercards");
            }
            let id = if let Some(phid) = target.strip_prefix('~') {
                // A handle tag's hovercard (`renderTag()`), after its icon:
                // no context object.
                resources.require("phui-tag-view-css");
                resources.init_behavior("phui-hovercards");
                resources.add_metadata(serde_json::json!({
                    "hovercardSpec": { "objectPHID": phid },
                }))
            } else if let Some(phid) = target.strip_prefix('^') {
                // An exiled mention's hovercard, after its icon, with the
                // engine's context object.
                resources.require("phui-tag-view-css");
                resources.init_behavior("phui-hovercards");
                let spec = match context {
                    Some(context) => serde_json::json!({
                        "objectPHID": phid,
                        "contextPHID": context.as_str(),
                    }),
                    None => serde_json::json!({ "objectPHID": phid }),
                };
                resources.add_metadata(serde_json::json!({ "hovercardSpec": spec }))
            } else if target == "icon" {
                resources.require("phui-icon-view-css");
                resources.require("phui-font-icon-base-css");
                resources.require("font-fontawesome");
                resources.add_metadata(serde_json::json!([]))
            } else {
                // `PHUITagView::getTagAttributes()`.
                resources.require("phui-tag-view-css");
                resources.init_behavior("phui-hovercards");
                let spec = match context {
                    Some(context) => serde_json::json!({
                        "objectPHID": target,
                        "contextPHID": context.as_str(),
                    }),
                    None => serde_json::json!({ "objectPHID": target }),
                };
                resources.add_metadata(serde_json::json!({ "hovercardSpec": spec }))
            };
            *output = output.replacen(&mark, &id, 1);
        }
    }
}

/// The metadata of an image embed's link (`renderImageFile()`) from its
/// mark ([`phab_remarkup::rules::file::render_embed_phui()`]): the PHID,
/// URIs, alternative text and monogram, hex-encoded and separated by dots.
fn lightbox_metadata(mark: &str) -> serde_json::Value {
    let mut values = mark.split('.').map(|hex| {
        let bytes: Vec<u8> = (0..hex.len() / 2)
            .filter_map(|at| u8::from_str_radix(hex.get(at * 2..at * 2 + 2)?, 16).ok())
            .collect();
        String::from_utf8_lossy(&bytes).into_owned()
    });
    let mut next = || values.next().unwrap_or_default();
    let (phid, uri, download, alt, monogram) = (next(), next(), next(), next(), next());
    serde_json::json!({
        "phid": phid,
        "uri": uri,
        "dUri": download,
        "alt": alt,
        "viewable": true,
        "monogram": monogram,
    })
}

fn internal(error: impl std::error::Error + Send + Sync + 'static) -> PageError {
    PageError::Internal(Box::new(error))
}

/// What the texts refer to, gathered from all of them.
#[derive(Default)]
struct Wanted {
    /// Object references by rule prefix: the IDs as written.
    references: HashMap<&'static str, Vec<Vec<u8>>>,
    /// `{PHID-...}` handles by PHID type.
    handles: HashMap<PhidType, Vec<Phid>>,
    /// Lowercased usernames.
    usernames: Vec<String>,
    /// The lowercased usernames of links to profiles, whose tags show the
    /// handle's icon.
    linked_usernames: Vec<String>,
    /// Repositories of source links, by identifier as written.
    repositories: Vec<Vec<u8>>,
}

impl Wanted {
    fn gather(prepared: &[Prepared<'_>]) -> Self {
        let mut wanted = Self::default();
        for text in prepared {
            for (prefix, id) in text.object_references() {
                let ids = wanted.references.entry(prefix).or_default();
                if !ids.contains(&id) {
                    ids.push(id);
                }
            }
            for phid in text.handle_phids() {
                let phid = Phid::new(phid);
                let phids = wanted.handles.entry(phid.phid_type()).or_default();
                if !phids.contains(&phid) {
                    phids.push(phid);
                }
            }
            for name in text.mentioned_usernames() {
                if let Ok(name) = String::from_utf8(name)
                    && !wanted.usernames.contains(&name)
                {
                    wanted.usernames.push(name);
                }
            }
            for name in text.linked_usernames() {
                if let Ok(name) = String::from_utf8(name)
                    && !wanted.linked_usernames.contains(&name)
                {
                    wanted.linked_usernames.push(name);
                }
            }
            for identifier in text.repository_identifiers() {
                if !wanted.repositories.contains(&identifier) {
                    wanted.repositories.push(identifier);
                }
            }
        }
        wanted
    }

    fn ids(&self, prefix: &str) -> &[Vec<u8>] {
        self.references.get(prefix).map_or(&[], Vec::as_slice)
    }

    /// The IDs of numeric references, with the ID as written.
    fn numeric_ids(&self, prefix: &str) -> Vec<(Vec<u8>, i64)> {
        self.ids(prefix)
            .iter()
            .filter_map(|id| Some((id.clone(), std::str::from_utf8(id).ok()?.parse().ok()?)))
            .collect()
    }

    fn handles(&self, phid_type: PhidType) -> &[Phid] {
        self.handles.get(&phid_type).map_or(&[], Vec::as_slice)
    }
}

/// Loads what the references of `prepared` point to, keeping what
/// `viewer` may see.
async fn resolve<S: WebState>(
    state: &S,
    viewer: &Viewer,
    prepared: &[Prepared<'_>],
) -> Result<Resolved, PageError> {
    let wanted = Wanted::gather(prepared);
    let mut resolved = Resolved::default();
    resolve_revisions(state, viewer, &wanted, &mut resolved).await?;
    resolve_projects(state, viewer, &wanted, &mut resolved).await?;
    resolve_users(state, &wanted, &mut resolved).await?;
    resolve_repositories(state, viewer, &wanted, &mut resolved).await?;
    resolve_commits(state, viewer, &wanted, &mut resolved).await?;
    resolve_files(state, viewer, &wanted, &mut resolved).await?;
    resolve_herald_rules(state, viewer, &wanted, &mut resolved).await?;
    resolve_spaces(state, viewer, &wanted, &mut resolved).await?;
    Ok(resolved)
}

fn revision_handle(revision: &storage::Revision) -> ObjectHandle {
    let monogram = format!("D{}", revision.id);
    ObjectHandle {
        phid: revision.phid.as_str().to_owned(),
        name: monogram.clone().into_bytes(),
        full_name: format!("{monogram}: {}", revision.title).into_bytes(),
        uri: format!("/{monogram}").into_bytes(),
        closed: revision.is_closed(),
        reference_text: None,
        // `renderTag()`: the type's icon, the default color.
        tag: Some(HandleTag {
            icon: b"fa-cog".to_vec(),
            color: b"blue".to_vec(),
        }),
    }
}

/// `D123` and `{PHID-DREV-...}`.
async fn resolve_revisions<S: WebState>(
    state: &S,
    viewer: &Viewer,
    wanted: &Wanted,
    resolved: &mut Resolved,
) -> Result<(), PageError> {
    let ids = wanted.numeric_ids("D");
    let phids = wanted.handles(PhidType::REVISION);
    if ids.is_empty() && phids.is_empty() {
        return Ok(());
    }
    let numbers: Vec<i64> = ids.iter().map(|(_, number)| *number).collect();
    let mut revisions = storage::load_revisions_by_id(state.database(), &numbers).await?;
    revisions.extend(storage::load_revisions(state.database(), phids).await?);
    let revisions = storage::visible_revisions(
        state.database(),
        state.config(),
        viewer,
        revisions,
        state.now(),
    )
    .await
    .map_err(internal)?;
    for revision in &revisions {
        let handle = revision_handle(revision);
        if phids.contains(&revision.phid) {
            resolved
                .handles
                .insert(revision.phid.as_str().to_owned(), handle.clone());
        }
        for (written, _) in ids.iter().filter(|(_, number)| *number == revision.id) {
            resolved
                .objects
                .insert(("D", written.clone()), handle.clone());
        }
    }
    Ok(())
}

/// `#hashtag` and `{PHID-PROJ-...}`: hashtags match without case, like
/// `PhabricatorProjectProjectPHIDType::loadNamedObjects()`.
async fn resolve_projects<S: WebState>(
    state: &S,
    viewer: &Viewer,
    wanted: &Wanted,
    resolved: &mut Resolved,
) -> Result<(), PageError> {
    let written: Vec<(Vec<u8>, String)> = wanted
        .ids("#")
        .iter()
        .filter_map(|id| {
            let slug = String::from_utf8(id.clone()).ok()?.to_lowercase();
            Some((id.clone(), slug))
        })
        .collect();
    let phids = wanted.handles(PhidType::PROJECT);
    if written.is_empty() && phids.is_empty() {
        return Ok(());
    }
    let mut slugs: Vec<String> = written.iter().map(|(_, slug)| slug.clone()).collect();
    slugs.sort();
    slugs.dedup();
    let found = project::storage::load_by_slug(state.database(), &slugs).await?;
    let mut candidates: Vec<project::Project> =
        found.iter().map(|(_, project)| project.clone()).collect();
    candidates.extend(project::storage::load_by_phid(state.database(), phids).await?);
    let (visible, graph) = project::policy::visible_projects(
        state.database(),
        state.config(),
        viewer,
        candidates,
        state.now(),
    )
    .await
    .map_err(internal)?;
    let visible: HashMap<&Phid, &project::Project> = visible
        .iter()
        .map(|project| (&project.phid, project))
        .collect();
    let icons = project::typeahead::Icons::load(state.config());
    let handle = |project: &project::Project| {
        let name = project.display_name(graph.parent(project));
        // `renderTag()` of root projects: their icon and color
        // (`getDisplayIconIcon()`, `getDisplayColor()`; an empty color is
        // the handle's default, blue).
        let tag = match icons.display_icon(project) {
            Some(serde_json::Value::String(icon))
                if project.parent_phid.is_none() && icon.starts_with("fa-") =>
            {
                let color = if project.color.is_empty() {
                    "blue"
                } else {
                    project.color.as_str()
                };
                Some(HandleTag {
                    icon: icon.into_bytes(),
                    color: color.as_bytes().to_vec(),
                })
            }
            _ => None,
        };
        ObjectHandle {
            phid: project.phid.as_str().to_owned(),
            name: name.clone().into_bytes(),
            full_name: name.into_bytes(),
            uri: project.uri().into_bytes(),
            closed: project.is_archived(),
            reference_text: None,
            tag,
        }
    };
    for (id, slug) in written {
        let Some(project) = found
            .iter()
            .find(|(found_slug, _)| *found_slug == slug)
            .and_then(|(_, project)| visible.get(&project.phid))
        else {
            continue;
        };
        resolved.objects.insert(("#", id), handle(project));
    }
    for phid in phids {
        if let Some(project) = visible.get(phid) {
            resolved
                .handles
                .insert(phid.as_str().to_owned(), handle(project));
        }
    }
    Ok(())
}

/// `@username`, links to profiles and `{PHID-USER-...}`. Users are visible
/// to everyone who can log in.
async fn resolve_users<S: WebState>(
    state: &S,
    wanted: &Wanted,
    resolved: &mut Resolved,
) -> Result<(), PageError> {
    let names: Vec<&str> = wanted.usernames.iter().map(String::as_str).collect();
    let users = phab_auth::user::load_users_by_username(state.database(), &names).await?;
    // The icons of the users links name (`loadHandles()`): a mailing
    // list's, or the profile's (`PhabricatorPeopleIconSet::getIconIcon()`;
    // an unknown key falls back to the type's icon, which stays PHP's).
    let linked: Vec<Phid> = users
        .iter()
        .filter(|user| {
            wanted
                .linked_usernames
                .contains(&user.user_name.to_lowercase())
        })
        .map(|user| Phid::new(user.phid.as_str()))
        .collect();
    let icon_keys = phab_app_people::profile::load_icon_keys(state.database(), &linked).await?;
    for user in users {
        let tag_icon = if user.is_mailing_list {
            Some("fa-envelope-o")
        } else {
            icon_keys
                .get(user.phid.as_str())
                .and_then(|key| phab_app_people::profile::icon_icon(key))
        };
        let tag_icon = tag_icon
            .filter(|_| {
                linked
                    .iter()
                    .any(|phid| phid.as_str() == user.phid.as_str())
            })
            .map(|icon| icon.as_bytes().to_vec());
        resolved.users.insert(
            user.user_name.to_lowercase().into_bytes(),
            MentionedUser {
                phid: user.phid.as_str().to_owned(),
                user_name: user.user_name.clone().into_bytes(),
                is_disabled: user.is_disabled,
                // `!isResponsive()`: the address counts whatever
                // `auth.require-email-verification` says.
                is_unresponsive: !user.is_approved || !user.is_email_verified,
                can_view_context: true,
                tag_icon,
            },
        );
    }
    let phids = wanted.handles(PhidType::USER);
    for user in phab_auth::user::load_users_by_phid(state.database(), phids).await? {
        resolved.handles.insert(
            user.phid.as_str().to_owned(),
            ObjectHandle {
                phid: user.phid.as_str().to_owned(),
                name: user.user_name.clone().into_bytes(),
                full_name: format!("{} ({})", user.user_name, user.real_name).into_bytes(),
                uri: format!("/p/{}/", user.user_name).into_bytes(),
                closed: user.is_disabled,
                reference_text: None,
                tag: None,
            },
        );
    }
    Ok(())
}

fn repository_handle(repository: &Repository) -> ObjectHandle {
    let monogram = repository.monogram();
    ObjectHandle {
        phid: repository.phid.as_str().to_owned(),
        name: monogram.clone().into_bytes(),
        full_name: format!("{monogram} {}", repository.name).into_bytes(),
        uri: repository.uri().into_bytes(),
        closed: !repository.is_tracked(),
        reference_text: None,
        tag: None,
    }
}

fn repository_ref(trees: &Trees, repository: &Repository) -> RepositoryRef {
    RepositoryRef {
        phid: repository.phid.as_str().to_owned(),
        monogram: repository.monogram().into_bytes(),
        uri: repository.uri().into_bytes(),
        default_branch: repository.default_branch().map(String::into_bytes),
        searchfox: trees
            .tree_for(repository)
            .map(|tree| tree.root().into_bytes()),
    }
}

/// `rCALLSIGN`, `R12`, `{PHID-REPO-...}` and the repositories of source
/// links.
async fn resolve_repositories<S: WebState>(
    state: &S,
    viewer: &Viewer,
    wanted: &Wanted,
    resolved: &mut Resolved,
) -> Result<(), PageError> {
    // The rules load their IDs as identifiers: "rMOZ" is the callsign
    // "MOZ", "R12" the ID "12".
    let mut identifiers: Vec<(Option<&'static str>, String)> = Vec::new();
    for prefix in ["r", "R"] {
        for id in wanted.ids(prefix) {
            if let Ok(id) = String::from_utf8(id.clone()) {
                identifiers.push((Some(prefix), id));
            }
        }
    }
    for identifier in &wanted.repositories {
        if let Ok(identifier) = String::from_utf8(identifier.clone()) {
            identifiers.push((None, identifier));
        }
    }
    let phids = wanted.handles(PhidType::REPOSITORY);
    if identifiers.is_empty() && phids.is_empty() {
        return Ok(());
    }
    let mut names: Vec<String> = identifiers.iter().map(|(_, name)| name.clone()).collect();
    names.sort();
    names.dedup();
    let by_identifier = repository::load_by_identifiers(state.database(), &names).await?;
    let mut candidates: Vec<Repository> = by_identifier.values().cloned().collect();
    candidates.extend(repository::load(state.database(), phids).await?);
    let visible: HashSet<Phid> = repository::visible(
        state.database(),
        state.config(),
        viewer,
        candidates.clone(),
        state.now(),
    )
    .await
    .map_err(internal)?
    .into_iter()
    .map(|repository| repository.phid)
    .collect();
    let trees = state.searchfox_trees();
    for (prefix, identifier) in identifiers {
        let Some(repository) = by_identifier
            .get(&identifier)
            .filter(|repository| visible.contains(&repository.phid))
        else {
            continue;
        };
        match prefix {
            Some(prefix) => {
                resolved.objects.insert(
                    (prefix, identifier.into_bytes()),
                    repository_handle(repository),
                );
            }
            None => {
                resolved
                    .repositories
                    .insert(identifier.into_bytes(), repository_ref(trees, repository));
            }
        }
    }
    for repository in candidates {
        if phids.contains(&repository.phid) && visible.contains(&repository.phid) {
            resolved.handles.insert(
                repository.phid.as_str().to_owned(),
                repository_handle(&repository),
            );
        }
    }
    Ok(())
}

/// Commits: `rMOZabcdef`, `R12:abcdef` and bare hashes.
async fn resolve_commits<S: WebState>(
    state: &S,
    viewer: &Viewer,
    wanted: &Wanted,
    resolved: &mut Resolved,
) -> Result<(), PageError> {
    let identifiers: Vec<String> = wanted
        .ids("")
        .iter()
        .filter_map(|id| String::from_utf8(id.clone()).ok())
        .collect();
    if identifiers.is_empty() {
        return Ok(());
    }
    let commits = commit::load_visible_by_identifiers(
        state.database(),
        state.config(),
        viewer,
        &identifiers,
        state.now(),
    )
    .await
    .map_err(internal)?;
    for (identifier, commit) in commits {
        let name = commit.name();
        resolved.objects.insert(
            ("", identifier.into_bytes()),
            ObjectHandle {
                phid: commit.phid.as_str().to_owned(),
                name: name.clone().into_bytes(),
                full_name: commit.full_name().into_bytes(),
                uri: commit.uri().into_bytes(),
                closed: commit.is_unreachable,
                // A rewritten commit shows its name rather than what was
                // written (T11522).
                reference_text: commit.is_unreachable.then(|| name.into_bytes()),
                tag: None,
            },
        );
    }
    Ok(())
}

/// The originals of thumbnails (`originals`, by thumbnail); embeds whose
/// originals are thumbnails themselves go to PHP.
async fn original_files(
    database: &phab_db::Database,
    originals: &HashMap<Phid, Phid>,
) -> Result<Vec<files::File>, PageError> {
    let phids: Vec<Phid> = originals.values().cloned().collect();
    let original_files = files::load_by_phids(database, &phids).await?;
    if files::originals(database, &original_files)
        .await?
        .values()
        .any(|phid| phid.phid_type() != PhidType::VOID)
    {
        return Err(PageError::Fallback("embedded thumbnails of thumbnails"));
    }
    Ok(original_files)
}

/// The files of `candidates` the viewer may see: those whose policy lets
/// them, those they uploaded, those attached to a revision they can see,
/// and thumbnails of files they can see (`PhabricatorFileQuery`). None for a
/// viewer who can't see the Files application (the query's application
/// check).
pub(crate) async fn visible_files<S: WebState>(
    state: &S,
    viewer: &Viewer,
    candidates: Vec<files::File>,
) -> Result<Vec<files::File>, PageError> {
    if candidates.is_empty()
        || !crate::viewer::can_view_applications(state, viewer, &["PhabricatorFilesApplication"])
            .await?
            .into_iter()
            .all(|visible| visible)
    {
        return Ok(Vec::new());
    }
    let database = state.database();
    let attachments = files::attached_objects(database, &candidates).await?;
    let attached: Vec<Phid> = attachments
        .values()
        .flatten()
        .filter(|phid| phid.phid_type() == PhidType::REVISION)
        .cloned()
        .collect();
    let revisions = storage::load_revisions(database, &attached).await?;
    let visible_objects: HashSet<Phid> =
        storage::visible_revisions(database, state.config(), viewer, revisions, state.now())
            .await
            .map_err(internal)?
            .into_iter()
            .map(|revision| revision.phid)
            .collect();
    let originals = files::originals(database, &candidates).await?;
    // A thumbnail goes with its original; PHP follows an original's own
    // original too (previews of composed favicons): those embeds are PHP's.
    let original_files = original_files(database, &originals).await?;
    let original_attachments = files::attached_objects(database, &original_files).await?;
    let original_revisions: Vec<Phid> = original_attachments
        .values()
        .flatten()
        .filter(|phid| phid.phid_type() == PhidType::REVISION)
        .cloned()
        .collect();
    let original_revisions = storage::load_revisions(database, &original_revisions).await?;
    let original_objects: HashSet<Phid> = storage::visible_revisions(
        database,
        state.config(),
        viewer,
        original_revisions,
        state.now(),
    )
    .await
    .map_err(internal)?
    .into_iter()
    .map(|revision| revision.phid)
    .collect();
    let attached_to_visible =
        |attachments: &HashMap<Phid, Vec<Phid>>, objects: &HashSet<Phid>, file: &files::File| {
            attachments
                .get(&file.phid)
                .is_some_and(|phids| phids.iter().any(|phid| objects.contains(phid)))
        };
    let original_set: HashSet<Phid> = original_files
        .iter()
        .filter(|file| attached_to_visible(&original_attachments, &original_objects, file))
        .map(|file| file.phid.clone())
        .collect();
    let visible_originals: HashSet<Phid> = files::visible(
        database,
        state.config(),
        viewer,
        original_files,
        &original_set,
        state.now(),
    )
    .await
    .map_err(internal)?
    .into_iter()
    .map(|file| file.phid)
    .collect();
    let mut granted = HashSet::new();
    let mut kept = Vec::new();
    for file in candidates {
        match originals.get(&file.phid) {
            // PHID-VOID marks builtin thumbnails.
            Some(original) if original.phid_type() != PhidType::VOID => {
                if !visible_originals.contains(original) {
                    continue;
                }
                granted.insert(file.phid.clone());
            }
            _ => {}
        }
        if attached_to_visible(&attachments, &visible_objects, &file) {
            granted.insert(file.phid.clone());
        }
        kept.push(file);
    }
    files::visible(
        database,
        state.config(),
        viewer,
        kept,
        &granted,
        state.now(),
    )
    .await
    .map_err(internal)
}

fn file_handle(file: &files::File) -> ObjectHandle {
    let monogram = file.monogram();
    ObjectHandle {
        phid: file.phid.as_str().to_owned(),
        name: monogram.clone().into_bytes(),
        full_name: format!("{monogram}: {}", file.name).into_bytes(),
        uri: format!("/{monogram}").into_bytes(),
        closed: false,
        reference_text: None,
        tag: None,
    }
}

/// `F123`, `{F123}` and `{PHID-FILE-...}`.
async fn resolve_files<S: WebState>(
    state: &S,
    viewer: &Viewer,
    wanted: &Wanted,
    resolved: &mut Resolved,
) -> Result<(), PageError> {
    let ids = wanted.numeric_ids("F");
    let phids = wanted.handles(PhidType::FILE);
    if ids.is_empty() && phids.is_empty() {
        return Ok(());
    }
    let numbers: Vec<i64> = ids.iter().map(|(_, number)| *number).collect();
    let mut candidates = files::load_by_ids(state.database(), &numbers).await?;
    candidates.extend(files::load_by_phids(state.database(), phids).await?);
    let visible = visible_files(state, viewer, candidates).await?;
    let previews = files::transforms(state.database(), &visible, files::TRANSFORM_PREVIEW).await?;
    let config = state.config();
    for file in &visible {
        let handle = file_handle(file);
        if phids.contains(&file.phid) {
            resolved
                .handles
                .insert(file.phid.as_str().to_owned(), handle.clone());
        }
        let is_image = file.is_viewable_image(config);
        let preview = is_image.then(|| Preview {
            uri: previews
                .get(&file.phid)
                .map_or_else(
                    || file.transform_uri(config, files::TRANSFORM_PREVIEW),
                    |preview| preview.view_uri(config),
                )
                .into_bytes(),
            size: file
                .preview_size(config)
                .map(|(width, height)| (width.into_bytes(), height.into_bytes())),
        });
        let object = FileObject {
            name: file.name.clone().into_bytes(),
            mime_type: file.mime_type.clone().into_bytes(),
            best_uri: file.best_uri(config).into_bytes(),
            download_uri: file.download_uri(config).into_bytes(),
            preview,
            image_size: file.image_size(config),
            is_viewable_image: is_image,
            is_audio: file.is_audio(config),
            is_video: file.is_video(config),
            byte_size: file.byte_size,
            alt_text: file.alt_text(config).into_bytes(),
        };
        for (written, _) in ids.iter().filter(|(_, number)| *number == file.id) {
            resolved
                .objects
                .insert(("F", written.clone()), handle.clone());
            resolved.files.insert(written.clone(), object.clone());
        }
    }
    Ok(())
}

/// `H123`.
async fn resolve_herald_rules<S: WebState>(
    state: &S,
    viewer: &Viewer,
    wanted: &Wanted,
    resolved: &mut Resolved,
) -> Result<(), PageError> {
    let ids = wanted.numeric_ids("H");
    if ids.is_empty() {
        return Ok(());
    }
    let numbers: Vec<i64> = ids.iter().map(|(_, number)| *number).collect();
    let rules = herald::load_by_ids(state.database(), &numbers).await?;
    // Object rules are visible with their project or repository.
    let triggers: Vec<Phid> = rules
        .iter()
        .filter(|rule| rule.is_object_rule())
        .filter_map(|rule| rule.trigger_object_phid.clone())
        .collect();
    let mut visible_triggers = HashSet::new();
    let projects: Vec<Phid> = triggers
        .iter()
        .filter(|phid| phid.phid_type() == PhidType::PROJECT)
        .cloned()
        .collect();
    if !projects.is_empty() {
        let projects = project::storage::load_by_phid(state.database(), &projects).await?;
        let (projects, _) = project::policy::visible_projects(
            state.database(),
            state.config(),
            viewer,
            projects,
            state.now(),
        )
        .await
        .map_err(internal)?;
        visible_triggers.extend(projects.into_iter().map(|project| project.phid));
    }
    let repositories: Vec<Phid> = triggers
        .iter()
        .filter(|phid| phid.phid_type() == PhidType::REPOSITORY)
        .cloned()
        .collect();
    if !repositories.is_empty() {
        let repositories = repository::load(state.database(), &repositories).await?;
        let repositories = repository::visible(
            state.database(),
            state.config(),
            viewer,
            repositories,
            state.now(),
        )
        .await
        .map_err(internal)?;
        visible_triggers.extend(repositories.into_iter().map(|repository| repository.phid));
    }
    let rules = herald::visible(
        state.database(),
        state.config(),
        viewer,
        rules,
        &visible_triggers,
        state.now(),
    )
    .await
    .map_err(internal)?;
    for rule in rules {
        let monogram = rule.monogram();
        let handle = ObjectHandle {
            phid: rule.phid.as_str().to_owned(),
            name: monogram.clone().into_bytes(),
            full_name: format!("{monogram} {}", rule.name).into_bytes(),
            uri: format!("/{monogram}").into_bytes(),
            closed: rule.is_disabled,
            reference_text: None,
            tag: None,
        };
        for (written, _) in ids.iter().filter(|(_, number)| *number == rule.id) {
            resolved
                .objects
                .insert(("H", written.clone()), handle.clone());
        }
    }
    Ok(())
}

/// `S1`.
async fn resolve_spaces<S: WebState>(
    state: &S,
    viewer: &Viewer,
    wanted: &Wanted,
    resolved: &mut Resolved,
) -> Result<(), PageError> {
    let ids = wanted.numeric_ids("S");
    if ids.is_empty() {
        return Ok(());
    }
    let numbers: Vec<i64> = ids.iter().map(|(_, number)| *number).collect();
    let spaces = herald::spaces::load_by_ids(state.database(), &numbers).await?;
    let spaces = herald::spaces::visible(
        state.database(),
        state.config(),
        viewer,
        spaces,
        state.now(),
    )
    .await
    .map_err(internal)?;
    for space in spaces {
        let monogram = space.monogram();
        let handle = ObjectHandle {
            phid: space.phid.as_str().to_owned(),
            name: space.name.clone().into_bytes(),
            full_name: format!("{monogram} {}", space.name).into_bytes(),
            uri: format!("/{monogram}").into_bytes(),
            closed: space.is_archived,
            reference_text: None,
            tag: None,
        };
        for (written, _) in ids.iter().filter(|(_, number)| *number == space.id) {
            resolved
                .objects
                .insert(("S", written.clone()), handle.clone());
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    #[test]
    fn marks_pair_up_only_into_the_engines_marks() {
        use super::marks_pair_up;
        assert!(marks_pair_up("<p>plain</p>"));
        assert!(marks_pair_up(
            "<a data-meta=\"\x021:~PHID-PROJ-abc\x02\">x</a>\x02early\x02\
             <a data-meta=\"\x02object2:lightbox:5048.2f46\x02\">y</a>\x02earlytag\x02"
        ));
        // A title carrying a lone separator pairs with the next mark.
        assert!(!marks_pair_up(
            "<a>D1 \x027:</a><a data-meta=\"\x021:PHID-DREV-x\x02\">y</a>"
        ));
        assert!(!marks_pair_up("<p>a \x02 b</p>"));
        assert!(!marks_pair_up("\x021:<b>\x02"));
    }

    #[test]
    fn exiled_mentions_render_plain_without_a_context() {
        let exiled = "<a href=\"/p/bob/\" class=\"phui-tag-view phui-tag-type-person \
                      phui-tag-icon-view phui-tag-exiled \" data-sigil=\"hovercard\" \
                      data-meta=\"\x022:^PHID-USER-b\x02\"><span class=\"phui-tag-core \
                      phui-tag-color-person\"><span class=\"visual-only phui-icon-view \
                      phui-font-fa fa-eye-slash red\" data-meta=\"\x021:icon\x02\" \
                      aria-hidden=\"true\"></span>@bob</span></a>";
        assert_eq!(
            super::without_exile(exiled),
            "<a href=\"/p/bob/\" class=\"phui-tag-view phui-tag-type-person \" \
             data-sigil=\"hovercard\" data-meta=\"\x022:PHID-USER-b\x02\"><span \
             class=\"phui-tag-core phui-tag-color-person\">@bob</span></a>"
        );
    }

    use super::*;

    #[test]
    fn oneoff_fragments_are_php_keys() {
        // The options digest of the copy's cache entries.
        assert_eq!(
            oneoff_cache_fragment("x", None),
            format!(
                "remarkup({}, GsQsT4XwhXMx)",
                phab_core::hash::digest_for_index(b"x")
            )
        );
        assert_ne!(
            oneoff_cache_fragment("x", Some(true)),
            oneoff_cache_fragment("x", None)
        );
        assert_eq!(
            data_meta_ids(r#"<a data-meta="0_1"><b data-meta="1_2">"#),
            ["0_1", "1_2"]
        );
    }

    /// A cache entry as PHP serializes it: a navigation sequence behind
    /// a bold text's token, a code block, an icon view.
    fn entry() -> Vec<u8> {
        let safe = |html: &str| {
            format!(
                "O:14:\"PhutilSafeHTML\":1:{{s:23:\"\0PhutilSafeHTML\0content\";s:{}:\"{html}\";}}",
                html.len()
            )
        };
        let output = "<p>\x012Z then \x011Z</p>\n\n<div class=\"remarkup-code-block\" \
                      data-code-lang=\"rust\" data-sigil=\"remarkup-code-block\"><pre \
                      class=\"remarkup-code\"><span class=\"k\">fn</span> \
                      <span class=\"nf\">f</span>() &amp;&#39;a {}</pre></div>";
        let nav = "<span class=\"remarkup-nav-sequence\"><span class=\"phui-tag-view\" \
                   data-meta=\"0_7\">A</span></span>";
        let bold = "<strong>\x013Z</strong>";
        format!(
            "a:3:{{s:6:\"output\";{}s:7:\"storage\";a:4:{{s:3:\"\x011Z\";{}s:3:\"\x012Z\";{}\
             s:3:\"\x013Z\";{}s:3:\"\x014Z\";O:12:\"PHUIIconView\":0:{{}}}}\
             s:8:\"metadata\";a:0:{{}}}}",
            safe(output),
            safe("<tt>x</tt>"),
            safe(bold),
            safe(nav)
        )
        .into_bytes()
    }

    #[test]
    fn cache_entries_give_their_navigation_sequences_and_code() {
        let cached = CachedMarkup::parse(&entry()).unwrap();
        assert!(cached.output.starts_with("<p>\x012Z then"));
        let sequences = cached.nav_sequences();
        assert_eq!(sequences.len(), 1);
        assert!(sequences[0].contains("data-meta=\"0_7\""));
        let mut code = CachedCode::default();
        code.add(&cached.output);
        assert_eq!(
            CachedCode::get_in(&code.0, b"rust", b"fn f() &'a {}\n\n").map(String::as_str),
            Some("<span class=\"k\">fn</span> <span class=\"nf\">f</span>() &amp;&#39;a {}")
        );
        assert!(CachedCode::get_in(&code.0, b"c", b"fn f() &'a {}").is_none());
        assert!(CachedMarkup::parse(b"a:0:{}").is_none());
    }

    #[test]
    fn navigation_sequences_are_replaced_in_order() {
        let mut output = "<p><span class=\"remarkup-nav-sequence\"><span>a</span> &gt; \
                          <span>b</span></span> and <span class=\"remarkup-nav-sequence\">\
                          <span>c</span></span>.</p>"
            .to_owned();
        assert!(replace_nav_sequences(&mut output, &["ONE", "TWO"]));
        assert_eq!(output, "<p>ONE and TWO.</p>");
        let mut output = "<span class=\"remarkup-nav-sequence\"><span>a</span></span>".to_owned();
        assert!(!replace_nav_sequences(&mut output, &[]));
        assert!(!replace_nav_sequences(&mut output, &["ONE", "TWO"]));
        assert!(matching_span_end("<span>a<span>b</span>").is_none());
    }
}
