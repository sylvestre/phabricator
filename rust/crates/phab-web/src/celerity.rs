//! Celerity, PHP's static resources: the map `bin/celerity map` writes
//! (`resources/celerity/map.php`, `CelerityResourceMap`) and what an Ajax
//! answer lists of the resources, Javelin metadata and behaviors its views
//! required (`CelerityStaticResourceResponse::buildAjaxResponse()`).
//!
//! The map is PHP's, read where PHP's tree is (`PHAB_CELERITY_MAP`, else
//! `resources/celerity/map.php` next to `PHAB_CONFIG_DIR`'s `conf/local`),
//! and read again when it changes. A map Rust can't read is `None`, which
//! the pages using it leave to PHP. Mozilla's resources are a second
//! source, `moz-extensions` (`CelerityMozExtensionsResources`), with its
//! own map at the root of the library (`PHAB_MOZ_CELERITY_MAP`, else
//! `moz-extensions/resources/celerity/map.php` next to PHP's tree).

use std::collections::HashMap;
use std::fmt::Write as _;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::SystemTime;

use phab_core::Config;
use serde_json::{Map, Value};

/// `CelerityPhabricatorResources::getName()`, the source of PHP's own
/// views.
const SOURCE: &str = "phabricator";

/// `CelerityMozExtensionsResources::getName()`.
pub(crate) const MOZ_EXTENSIONS: &str = "moz-extensions";

/// The parsed `map.php`.
#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct ResourceMap {
    /// The source's name (`getName()`), in the resources' URIs.
    source: String,
    /// `names`: resource or package name to hash.
    names: HashMap<String, String>,
    /// `array_flip()` of `names`.
    hashes: HashMap<String, String>,
    /// `symbols`: symbol to hash.
    symbols: HashMap<String, String>,
    /// `requires`: hash to the symbols it requires, in order.
    requires: HashMap<String, Vec<String>>,
    /// `packages`: package name to its symbols.
    packages: HashMap<String, Vec<String>>,
    /// The package of each packaged symbol.
    components: HashMap<String, String>,
}

/// A single-quoted PHP string at the start of `text`, and what follows.
fn php_string(text: &str) -> Option<(String, &str)> {
    let mut chars = text.strip_prefix('\'')?.char_indices();
    let mut value = String::new();
    while let Some((index, character)) = chars.next() {
        match character {
            '\'' => return Some((value, &text[index + 2..])),
            '\\' => match chars.next()? {
                (_, escaped @ ('\'' | '\\')) => value.push(escaped),
                (_, other) => {
                    value.push('\\');
                    value.push(other);
                }
            },
            other => value.push(other),
        }
    }
    None
}

/// A key `var_export()` writes: a quoted string, or an integer (hashes
/// made of digits).
fn array_key(text: &str) -> Option<String> {
    if !text.is_empty() && text.bytes().all(|byte| byte.is_ascii_digit()) {
        return Some(text.to_owned());
    }
    php_string(text)
        .filter(|(_, rest)| rest.is_empty())
        .map(|(key, _)| key)
}

/// `'key' => 'value',`.
fn pair(line: &str) -> Option<(String, String)> {
    let (key, rest) = php_string(line)?;
    let (value, rest) = php_string(rest.strip_prefix(" => ")?)?;
    (rest == ",").then_some((key, value))
}

impl ResourceMap {
    /// Parses the map `bin/celerity map` generates; `None` for anything
    /// else.
    #[cfg(test)]
    pub(crate) fn parse(text: &str) -> Option<Self> {
        Self::parse_source(text, SOURCE)
    }

    /// [`Self::parse()`], for the map of another source.
    pub(crate) fn parse_source(text: &str, source: &str) -> Option<Self> {
        let mut map = Self {
            source: source.to_owned(),
            ..Self::default()
        };
        let mut section: Option<String> = None;
        // The list being read, in `requires` or `packages`.
        let mut list: Option<(String, Vec<String>)> = None;
        let mut names: Vec<(String, String)> = Vec::new();
        let mut packages: Vec<(String, Vec<String>)> = Vec::new();
        for line in text.lines() {
            let line = line.trim();
            if line.is_empty()
                || line.starts_with("<?php")
                || line.starts_with("/*")
                || line.starts_with('*')
                || line == "return array("
                || line == ");"
            {
                continue;
            }
            if let Some((key, items)) = &mut list {
                if line == ")," {
                    let finished = (std::mem::take(key), std::mem::take(items));
                    list = None;
                    match section.as_deref() {
                        Some("requires") => {
                            map.requires.insert(finished.0, finished.1);
                        }
                        Some("packages") => packages.push(finished),
                        _ => return None,
                    }
                    continue;
                }
                let (item, rest) = php_string(line)?;
                if rest != "," {
                    return None;
                }
                items.push(item);
                continue;
            }
            if line == ")," {
                section = None;
                continue;
            }
            // An empty section (`'requires' => array(),`).
            if section.is_none()
                && line
                    .strip_suffix(" => array(),")
                    .and_then(array_key)
                    .is_some()
            {
                continue;
            }
            if let Some(key) = line.strip_suffix(" => array(").and_then(array_key) {
                match section.as_deref() {
                    None => section = Some(key),
                    Some("requires" | "packages") => list = Some((key, Vec::new())),
                    Some(_) => return None,
                }
                continue;
            }
            let (key, value) = pair(line)?;
            match section.as_deref() {
                Some("names") => names.push((key, value)),
                Some("symbols") => {
                    map.symbols.insert(key, value);
                }
                _ => return None,
            }
        }
        if section.is_some() || list.is_some() || names.is_empty() {
            return None;
        }
        for (name, hash) in names {
            map.hashes.insert(hash.clone(), name.clone());
            map.names.insert(name, hash);
        }
        // A symbol in two packages belongs to the last one.
        for (package, symbols) in packages {
            for symbol in &symbols {
                map.components.insert(symbol.clone(), package.clone());
            }
            map.packages.insert(package, symbols);
        }
        Some(map)
    }

    /// `resolveResources()`: the symbols and those they require, depth
    /// first, in order, with their hash; `None` for an unknown symbol.
    fn resolve(&self, symbols: &[String]) -> Option<Vec<(String, String)>> {
        fn visit(
            map: &ResourceMap,
            resolved: &mut Vec<(String, String)>,
            symbol: &str,
        ) -> Option<()> {
            let hash = map.symbols.get(symbol)?;
            resolved.push((symbol.to_owned(), hash.clone()));
            for required in map.requires.get(hash).into_iter().flatten() {
                if !resolved.iter().any(|(known, _)| known == required) {
                    visit(map, resolved, required)?;
                }
            }
            Some(())
        }
        let mut resolved = Vec::new();
        for symbol in symbols {
            if !resolved.iter().any(|(known, _)| known == symbol) {
                visit(self, &mut resolved, symbol)?;
            }
        }
        Some(resolved)
    }

    /// `getPackagedNamesForSymbols()`: the resources and packages which
    /// hold the symbols.
    pub(crate) fn packaged_names(&self, symbols: &[String]) -> Option<Vec<String>> {
        let mut packaged = Vec::new();
        let mut handled: Vec<&str> = Vec::new();
        for (symbol, hash) in self.resolve(symbols)? {
            if handled.contains(&symbol.as_str()) {
                continue;
            }
            match self.components.get(&symbol) {
                None => packaged.push(self.hashes.get(&hash)?.clone()),
                Some(package) => {
                    packaged.push(package.clone());
                    for packaged_symbol in self.packages.get(package)? {
                        handled.push(packaged_symbol);
                    }
                }
            }
        }
        Some(packaged)
    }

    /// `getURIForName()`: `/res/phabricator/<hash>/<name>`.
    pub(crate) fn uri_for_name(&self, name: &str) -> Option<String> {
        let hash = self.names.get(name)?;
        Some(format!(
            "/res/{}/{hash}/{}",
            self.source,
            self.hashes.get(hash)?
        ))
    }

    /// Whether `symbol` is in the map.
    #[cfg(test)]
    pub(crate) fn has_symbol(&self, symbol: &str) -> bool {
        self.symbols.contains_key(symbol)
    }
}

/// `AphrontResponse::encodeJSONForHTTPResponse()`: `json_encode()` with
/// `<` and `>` escaped.
pub(crate) fn encode_json_for_http(value: &Value) -> String {
    phab_core::php::json_encode(value)
        .replace('<', "\\u003c")
        .replace('>', "\\u003e")
}

/// Where PHP's map is.
fn map_path() -> PathBuf {
    if let Some(path) = std::env::var_os("PHAB_CELERITY_MAP") {
        return PathBuf::from(path);
    }
    let config = std::env::var_os("PHAB_CONFIG_DIR").map_or_else(
        || PathBuf::from("/app/phabricator/conf/local"),
        PathBuf::from,
    );
    let installed = config.join("../../resources/celerity/map.php");
    if installed.exists() {
        return installed;
    }
    // A checkout, where the tests run.
    PathBuf::from(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../../resources/celerity/map.php"
    ))
}

/// Where the map of moz-extensions is: at the root of the library, which
/// PHP's image installs next to PHP's tree (`/app/moz-extensions`).
fn moz_map_path() -> PathBuf {
    if let Some(path) = std::env::var_os("PHAB_MOZ_CELERITY_MAP") {
        return PathBuf::from(path);
    }
    let config = std::env::var_os("PHAB_CONFIG_DIR").map_or_else(
        || PathBuf::from("/app/phabricator/conf/local"),
        PathBuf::from,
    );
    let installed = config.join("../../../moz-extensions/resources/celerity/map.php");
    if installed.exists() {
        return installed;
    }
    PathBuf::from(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../../moz-extensions/resources/celerity/map.php"
    ))
}

type Cached = Option<(PathBuf, SystemTime, Arc<ResourceMap>)>;

/// The map at `path` of `source`, read again when its file changes.
fn load_cached(cache: &Mutex<Cached>, path: PathBuf, source: &str) -> Option<Arc<ResourceMap>> {
    let modified = std::fs::metadata(&path).ok()?.modified().ok()?;
    let mut cache = cache.lock().ok()?;
    if let Some((known, time, map)) = cache.as_ref()
        && *known == path
        && *time == modified
    {
        return Some(Arc::clone(map));
    }
    let map = Arc::new(ResourceMap::parse_source(
        &std::fs::read_to_string(&path).ok()?,
        source,
    )?);
    *cache = Some((path, modified, Arc::clone(&map)));
    Some(map)
}

/// The map, read again when its file changes.
pub(crate) fn load() -> Option<Arc<ResourceMap>> {
    static CACHE: Mutex<Cached> = Mutex::new(None);
    load_cached(&CACHE, map_path(), SOURCE)
}

/// The map of another source (`CelerityResourceMap::getNamedInstance()`):
/// moz-extensions'; `None` for the others or a map Rust can't read.
pub(crate) fn load_source(source: &str) -> Option<Arc<ResourceMap>> {
    static MOZ: Mutex<Cached> = Mutex::new(None);
    match source {
        SOURCE => load(),
        MOZ_EXTENSIONS => load_cached(&MOZ, moz_map_path(), MOZ_EXTENSIONS),
        _ => None,
    }
}

/// The resources, metadata and behaviors of one answer
/// (`CelerityStaticResourceResponse`).
#[derive(Debug)]
pub(crate) struct Resources {
    /// `__metablock__`, the prefix of the metadata IDs.
    block: i64,
    /// The symbols required, in order.
    symbols: Vec<String>,
    /// The symbols required of other sources, by source in the order they
    /// were first required (`$this->symbols[$source_name]`).
    other_symbols: Vec<(String, Vec<String>)>,
    /// The other sources required before any of PHP's own symbols
    /// (`require_from_before_own()`), which list first.
    leading_sources: Vec<String>,
    metadata: Vec<Value>,
    /// The behaviors, in order, with their configurations.
    behaviors: Vec<(String, Vec<Value>)>,
    /// The next `celerity_generate_unique_node_id()`.
    next_id: usize,
    /// `hasRendered`: the resources a page already linked.
    rendered: Vec<String>,
}

impl Resources {
    pub(crate) fn new(block: i64) -> Self {
        Self {
            block,
            symbols: Vec::new(),
            other_symbols: Vec::new(),
            leading_sources: Vec::new(),
            metadata: Vec::new(),
            behaviors: Vec::new(),
            next_id: 0,
            rendered: Vec::new(),
        }
    }

    /// `celerity_generate_unique_node_id()`: `UQ<block>_<n>`.
    pub(crate) fn unique_id(&mut self) -> String {
        let id = format!("UQ{}_{}", self.block, self.next_id);
        self.next_id += 1;
        id
    }

    /// `f` with the metadata set aside: `renderAjaxResponse()` takes the
    /// metadata before it encodes the behaviors, so views rendered in
    /// their configurations number theirs from 0 again, and those are lost.
    pub(crate) fn with_lost_metadata<R>(&mut self, f: impl FnOnce(&mut Self) -> R) -> R {
        let kept = std::mem::take(&mut self.metadata);
        let result = f(self);
        self.metadata = kept;
        result
    }

    /// `Javelin::initBehavior()` with a configuration, which runs once
    /// per configuration.
    pub(crate) fn init_behavior_with(&mut self, behavior: &str, config: Value) {
        self.init_behavior(behavior);
        if let Some((_, configs)) = self
            .behaviors
            .iter_mut()
            .find(|(known, _)| known == behavior)
        {
            configs.push(config);
        }
    }

    /// The URI of a resource of the map (`getURI()`): with the viewer's
    /// postprocessor when there is one, on the CDN.
    fn uri(
        map: &ResourceMap,
        config: &Config,
        postprocessor: Option<&str>,
        name: &str,
    ) -> Option<String> {
        let uri = map.uri_for_name(name)?;
        let uri = match (uri.strip_prefix("/res/"), postprocessor) {
            (Some(rest), Some(key)) if !key.is_empty() => format!("/res/{key}X/{rest}"),
            _ => uri,
        };
        config.cdn_uri(&uri).ok()
    }

    /// `<link>` or `<script>` of a resource.
    fn resource_tag(uri: &str, name: &str) -> String {
        let uri = crate::diff_html::escape(uri);
        if std::path::Path::new(name)
            .extension()
            .is_some_and(|extension| extension.eq_ignore_ascii_case("css"))
        {
            format!(r#"<link rel="stylesheet" type="text/css" href="{uri}" />"#)
        } else {
            format!(r#"<script type="text/javascript" src="{uri}"></script>"#)
        }
    }

    /// `renderResourcesOfType()`: the tags of the required resources of a
    /// type (`css` or `js`) not linked yet; `None` when one isn't in the
    /// map.
    pub(crate) fn render_resources_of_type(
        &mut self,
        map: &ResourceMap,
        config: &Config,
        postprocessor: Option<&str>,
        extension: &str,
    ) -> Option<String> {
        let mut html = String::new();
        let mut sources = Vec::new();
        for leading in [true, false] {
            if !leading {
                sources.push((None, self.symbols.clone()));
            }
            for (source, symbols) in &self.other_symbols {
                if self.leading_sources.contains(source) == leading {
                    sources.push((Some(load_source(source)?), symbols.clone()));
                }
            }
        }
        for (other, symbols) in sources {
            let map = other.as_deref().unwrap_or(map);
            for name in map.packaged_names(&symbols)? {
                if !name.ends_with(&format!(".{extension}")) || self.rendered.contains(&name) {
                    continue;
                }
                html.push_str(&Self::resource_tag(
                    &Self::uri(map, config, postprocessor, &name)?,
                    &name,
                ));
                self.rendered.push(name);
            }
        }
        Some(html)
    }

    /// `renderSingleResource()`.
    pub(crate) fn render_single_resource(
        &mut self,
        map: &ResourceMap,
        config: &Config,
        postprocessor: Option<&str>,
        symbol: &str,
    ) -> Option<String> {
        let mut html = String::new();
        for name in map.packaged_names(&[symbol.to_owned()])? {
            if self.rendered.contains(&name) {
                continue;
            }
            html.push_str(&Self::resource_tag(
                &Self::uri(map, config, postprocessor, &name)?,
                &name,
            ));
            self.rendered.push(name);
        }
        Some(html)
    }

    /// `renderHTMLFooter()` of a page which can't be framed: the metadata
    /// and the behaviors, those which must run first in their own group.
    pub(crate) fn render_html_footer(&mut self) -> String {
        const FIRST: [&str; 3] = ["refresh-csrf", "aphront-basic-tokenizer", "history-install"];
        let behaviors = std::mem::take(&mut self.behaviors);
        let group = |first: bool| -> Map<String, Value> {
            let mut group = Map::new();
            if first {
                for name in FIRST {
                    if let Some((_, configs)) = behaviors.iter().find(|(known, _)| known == name) {
                        group.insert(name.to_owned(), Value::Array(configs.clone()));
                    }
                }
            } else {
                for (name, configs) in &behaviors {
                    if !FIRST.contains(&name.as_str()) {
                        group.insert(name.clone(), Value::Array(configs.clone()));
                    }
                }
            }
            group
        };
        let mut merge = Map::new();
        merge.insert("block".to_owned(), Value::from(self.block));
        merge.insert(
            "data".to_owned(),
            Value::Array(std::mem::take(&mut self.metadata)),
        );
        let mut initializers = vec![("merge", Value::Object(merge))];
        for first in [true, false] {
            let group = group(first);
            if !group.is_empty() {
                initializers.push(("behaviors", Value::Object(group)));
            }
        }
        let mut html = String::new();
        for (kind, data) in initializers {
            let _ = write!(
                html,
                r#"<data data-javelin-init-kind="{kind}" data-javelin-init-data="{}"></data>"#,
                crate::diff_html::escape(&encode_json_for_http(&data))
            );
        }
        html
    }

    /// `require_celerity_resource()`.
    pub(crate) fn require(&mut self, symbol: &str) {
        if !self.symbols.iter().any(|known| known == symbol) {
            self.symbols.push(symbol.to_owned());
        }
    }

    /// `require_celerity_resource()` of another source, like
    /// moz-extensions'. The page's resources list each source's after
    /// PHP's own, as PHP's pages always require PHP's first.
    pub(crate) fn require_from(&mut self, source: &str, symbol: &str) {
        if source == SOURCE {
            self.require(symbol);
            return;
        }
        match self
            .other_symbols
            .iter_mut()
            .find(|(known, _)| known == source)
        {
            Some((_, symbols)) => {
                if !symbols.iter().any(|known| known == symbol) {
                    symbols.push(symbol.to_owned());
                }
            }
            None => self
                .other_symbols
                .push((source.to_owned(), vec![symbol.to_owned()])),
        }
    }

    /// [`Self::require_from()`] where PHP requires the resource while its
    /// controller builds the page, before anything of its own: the source
    /// lists before PHP's own (`$this->symbols` keeps the sources in the
    /// order of their first resource).
    pub(crate) fn require_from_before_own(&mut self, source: &str, symbol: &str) {
        if source != SOURCE
            && !self.other_symbols.iter().any(|(known, _)| known == source)
            && !self.leading_sources.iter().any(|known| known == source)
        {
            self.leading_sources.push(source.to_owned());
        }
        self.require_from(source, symbol);
    }

    /// `addMetadata()`: the ID of the `data-meta` attribute.
    /// The metadata added so far, in order.
    pub(crate) fn metadata(&self) -> &[Value] {
        &self.metadata
    }

    pub(crate) fn add_metadata(&mut self, metadata: Value) -> String {
        let id = self.metadata.len();
        self.metadata.push(metadata);
        format!("{}_{id}", self.block)
    }

    /// `Javelin::initBehavior()` without a configuration.
    pub(crate) fn init_behavior(&mut self, behavior: &str) {
        self.require(&format!("javelin-behavior-{behavior}"));
        if !self.behaviors.iter().any(|(known, _)| known == behavior) {
            self.behaviors.push((behavior.to_owned(), Vec::new()));
        }
    }

    /// `buildAjaxResponse()`: the answer, with its metadata, behaviors and
    /// the URIs of its resources (`getURI()` with the viewer's
    /// postprocessor and the CDN); `None` when a symbol isn't in the map.
    pub(crate) fn ajax_answer(
        &self,
        map: &ResourceMap,
        config: &Config,
        postprocessor: &str,
        payload: Value,
    ) -> Option<Map<String, Value>> {
        let mut answer = Map::new();
        answer.insert("error".to_owned(), Value::Null);
        answer.insert("payload".to_owned(), payload);
        if !self.metadata.is_empty() {
            answer.insert(
                "javelin_metadata".to_owned(),
                Value::Array(self.metadata.clone()),
            );
        }
        if !self.behaviors.is_empty() {
            let behaviors = self
                .behaviors
                .iter()
                .map(|(name, configs)| (name.clone(), Value::Array(configs.clone())))
                .collect();
            answer.insert("javelin_behaviors".to_owned(), Value::Object(behaviors));
        }
        let mut resources = Vec::new();
        let mut sources = Vec::new();
        if !self.symbols.is_empty() {
            sources.push((None, &self.symbols));
        }
        for (source, symbols) in &self.other_symbols {
            sources.push((Some(load_source(source)?), symbols));
        }
        for (other, symbols) in sources {
            let map = other.as_deref().unwrap_or(map);
            for name in map.packaged_names(symbols)? {
                let uri = map.uri_for_name(&name)?;
                let uri = match uri.strip_prefix("/res/") {
                    Some(rest) if !postprocessor.is_empty() => {
                        format!("/res/{postprocessor}X/{rest}")
                    }
                    _ => uri,
                };
                resources.push(Value::String(config.cdn_uri(&uri).ok()?));
            }
        }
        if !resources.is_empty() {
            answer.insert("javelin_resources".to_owned(), Value::Array(resources));
        }
        Some(answer)
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    const MAP: &str = r"<?php

/**
 * This file is automatically generated. Use 'bin/celerity map' to rebuild it.
 *
 * @generated
 */
return array(
  'names' => array(
    'core.pkg.css' => 'c0',
    'rsrc/a.css' => 'a1',
    'rsrc/b.css' => 'b1',
    'rsrc/c.js' => 'c1',
    'rsrc/d.js' => '12',
  ),
  'symbols' => array(
    'a-css' => 'a1',
    'b-css' => 'b1',
    'c' => 'c1',
    'd' => '12',
  ),
  'requires' => array(
    'c1' => array(
      'd',
      'b-css',
    ),
    12 => array(
      'a-css',
    ),
  ),
  'packages' => array(
    'core.pkg.css' => array(
      'b-css',
    ),
  ),
);
";

    fn symbols(names: &[&str]) -> Vec<String> {
        names.iter().map(|name| (*name).to_owned()).collect()
    }

    #[test]
    fn maps_are_parsed_and_resolved_like_php() {
        let map = ResourceMap::parse(MAP).unwrap();
        assert_eq!(
            map.packaged_names(&symbols(&["a-css", "c"])).unwrap(),
            ["rsrc/a.css", "rsrc/c.js", "rsrc/d.js", "core.pkg.css"]
        );
        assert_eq!(
            map.uri_for_name("core.pkg.css").unwrap(),
            "/res/phabricator/c0/core.pkg.css"
        );
        assert!(map.packaged_names(&symbols(&["nope"])).is_none());
        assert!(ResourceMap::parse("<?php\nreturn 3;\n").is_none());
        assert_eq!(
            php_string(r"'it\'s' => x"),
            Some(("it's".to_owned(), " => x"))
        );
    }

    #[test]
    fn answers_list_metadata_behaviors_and_resources() {
        let map = ResourceMap::parse(MAP).unwrap();
        let mut config = Config::default();
        let mut values = Map::new();
        values.insert(
            "phabricator.base-uri".to_owned(),
            json!("http://phabricator.test/"),
        );
        config.push_layer("test", values);
        let mut resources = Resources::new(2);
        resources.require("a-css");
        assert_eq!(resources.add_metadata(json!([])), "2_0");
        resources.require("a-css");
        let answer = resources
            .ajax_answer(&map, &config, "default", json!({"x": 1}))
            .unwrap();
        assert_eq!(
            Value::Object(answer),
            json!({
                "error": null,
                "payload": {"x": 1},
                "javelin_metadata": [[]],
                "javelin_resources": ["http://phabricator.test/res/defaultX/phabricator/a1/rsrc/a.css"],
            })
        );
    }

    /// PHP's own map, when the tests run in a checkout.
    #[test]
    fn the_installed_map_is_read() {
        let path = map_path();
        if !path.exists() {
            return;
        }
        let map = load().expect("the map");
        assert!(map.has_symbol("phui-hovercard-view-css"));
    }

    /// moz-extensions' map, with its empty sections, and its resources
    /// listed after PHP's under their own source.
    #[test]
    fn the_moz_extensions_map_is_read() {
        if !moz_map_path().exists() {
            return;
        }
        let map = load_source(MOZ_EXTENSIONS).expect("the map");
        assert!(map.has_symbol("ai-change-css"));
        let name = map.packaged_names(&symbols(&["ai-change-css"])).unwrap();
        assert_eq!(name, ["rsrc/css/differential/ai-change.css"]);
        assert!(
            map.uri_for_name(&name[0])
                .unwrap()
                .starts_with("/res/moz-extensions/")
        );
        let php = ResourceMap::parse(MAP).unwrap();
        let mut config = Config::default();
        let mut values = Map::new();
        values.insert(
            "phabricator.base-uri".to_owned(),
            json!("http://phabricator.test/"),
        );
        config.push_layer("test", values);
        let mut resources = Resources::new(0);
        resources.require_from(MOZ_EXTENSIONS, "ai-change-css");
        resources.require("a-css");
        let html = resources
            .render_resources_of_type(&php, &config, Some("default"), "css")
            .unwrap();
        let moz = html.find("/res/defaultX/moz-extensions/").unwrap();
        assert!(html.find("/res/defaultX/phabricator/a1/").unwrap() < moz);
        assert!(load_source("elsewhere").is_none());
    }
}
