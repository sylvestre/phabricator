//! The remarkup engine's options from the configuration, which pages and
//! editors share, and whether a text has remarkup effects on an edit.

use std::collections::BTreeSet;

use phab_core::Config;

/// The engine options from the configuration
/// (`getMarkupEngineDefaultConfiguration()`), without syntax highlighting.
pub fn engine_config(config: &Config) -> phab_remarkup::Config {
    let allowed_protocols = config
        .object("uri.allowed-protocols")
        .map(|protocols| {
            protocols
                .iter()
                .filter(|(_, enabled)| phab_core::php::is_truthy(enabled))
                .map(|(protocol, _)| protocol.clone())
                .collect()
        })
        .unwrap_or_default();
    let string = |key: &str| config.nonempty_string(key).map(str::to_owned);
    phab_remarkup::Config {
        allowed_protocols,
        base_uri: string("phabricator.base-uri"),
        production_uri: string("phabricator.production-uri"),
        ignored_object_names: string("remarkup.ignored-object-names"),
        bugzilla_url: string("bugzilla.url"),
        self_hosts: self_hosts(config),
        youtube: config.truthy("remarkup.enable-embedded-youtube"),
        ..phab_remarkup::phabricator::default_config()
    }
}

/// `PhabricatorEnv::getSelfURIMap()`: the hosts of the base and production
/// URIs and of `phabricator.allowed-uris`, lowercased.
fn self_hosts(config: &Config) -> BTreeSet<String> {
    let mut uris: Vec<String> = ["phabricator.production-uri", "phabricator.base-uri"]
        .iter()
        .filter_map(|key| config.nonempty_string(key).map(str::to_owned))
        .collect();
    if let Some(allowed) = config
        .value("phabricator.allowed-uris")
        .and_then(|value| value.as_array())
    {
        uris.extend(
            allowed
                .iter()
                .filter_map(|uri| uri.as_str().map(str::to_owned)),
        );
    }
    uris.iter()
        .filter_map(|uri| {
            let (_, rest) = uri.split_once("://")?;
            let authority = rest.split(['/', '?', '#']).next()?;
            let host = authority.rsplit('@').next()?;
            let host = host.split(':').next()?;
            (!host.is_empty()).then(|| host.to_lowercase())
        })
        .collect()
}

/// Whether `text` references objects or attaches files: the remarkup
/// effects an editor gives any object (mention edges, attachments), while
/// mentioned users only subscribe to objects one can subscribe to.
pub fn has_object_effects(config: &Config, text: &str) -> bool {
    let engine = phab_remarkup::phabricator::engine(engine_config(config));
    let prepared = engine.prepare(text.as_bytes(), phab_remarkup::Mode::Html);
    !prepared.object_references().is_empty() || !prepared.file_attach_intent_ids().is_empty()
}

/// Whether `text` has none of the remarkup effects an editor gives a
/// remarkup field (`expandRemarkupBlockTransactions()`): no mentioned
/// user, no object reference, no file to attach. Editors which don't port
/// those effects write only such texts.
pub fn is_inert(config: &Config, text: &str) -> bool {
    let engine = phab_remarkup::phabricator::engine(engine_config(config));
    let prepared = engine.prepare(text.as_bytes(), phab_remarkup::Mode::Html);
    prepared.mentioned_usernames().is_empty()
        && prepared.object_references().is_empty()
        && prepared.file_attach_intent_ids().is_empty()
}
