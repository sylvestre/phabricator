//! The remarkup engine's options from the configuration, which pages and
//! editors share, and whether a text has remarkup effects on an edit.

use std::collections::BTreeSet;

use phab_core::Config;
use phab_db::sqlx::MySqlConnection;

use crate::{ApiRequest, MethodError};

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

/// Whether `text` embeds files an editor would attach to the object
/// (`newFileTransaction()`), which editors without attachments leave to
/// PHP.
pub fn attaches_files(config: &Config, text: &str) -> bool {
    let engine = phab_remarkup::phabricator::engine(engine_config(config));
    let prepared = engine.prepare(text.as_bytes(), phab_remarkup::Mode::Html);
    !prepared.file_attach_intent_ids().is_empty()
}

/// Who edits an object whose remarkup mentions others, and how: what the
/// inverse edits of its mention edges take from its editor.
#[derive(Debug, Clone, Copy)]
pub struct MentionOrigin<'a> {
    /// The object whose text mentions the others.
    pub object: &'a str,
    /// The acting user.
    pub actor: &'a str,
    /// The serialized content source of the object's transactions.
    pub content_source: &'a str,
    /// The object's transaction group (`getTransactionGroupID()`), which
    /// the sub-editors' transactions carry too.
    pub group_id: &'a str,
}

/// A future of the mention hooks.
pub type MentionFuture<'a, T> =
    std::pin::Pin<Box<dyn std::future::Future<Output = Result<T, MethodError>> + Send + 'a>>;

/// The mention edges an edit adds to an object, planned by the
/// application which owns the mentioned objects (Differential's revisions,
/// Diffusion's commits), for editors of applications it depends on.
pub trait ObjectMentions: Send + Sync {
    /// The PHIDs mentioned, in the order of the edges: the new value of
    /// the `core:edge` transaction.
    fn phids(&self) -> Vec<String>;
    /// The edges and their inverses, in the edit's database transaction.
    fn write_edges<'a>(
        &'a self,
        request: &'a ApiRequest<'a>,
        object: &'a str,
        connection: &'a mut MySqlConnection,
    ) -> MentionFuture<'a, ()>;
    /// The inverse edits, once the edit is committed.
    fn write_inverse_edits<'a>(
        &'a self,
        request: &'a ApiRequest<'a>,
        origin: MentionOrigin<'a>,
        connection: &'a mut MySqlConnection,
    ) -> MentionFuture<'a, ()>;
    /// The sub-editors' publish tasks, after the object's.
    fn queue_publishing<'a>(
        &'a self,
        request: &'a ApiRequest<'a>,
        connection: &'a mut MySqlConnection,
    ) -> MentionFuture<'a, ()>;
}

/// Plans the mentions of texts (`expandRemarkupBlockTransactions()`).
pub trait MentionPlanner: Send + Sync {
    /// The mentions `texts` add to `object`, edited by `actor` with the
    /// serialized `content_source`, if any.
    fn plan<'a>(
        &'a self,
        request: &'a ApiRequest<'a>,
        origin: (&'a str, &'a str, &'a str),
        texts: &'a [&'a str],
    ) -> MentionFuture<'a, Option<Box<dyn ObjectMentions>>>;
}

static PLANNER: std::sync::OnceLock<Box<dyn MentionPlanner>> = std::sync::OnceLock::new();

/// Registers the planner of [`plan_mentions()`] (once; later calls are
/// ignored).
pub fn set_mention_planner(planner: Box<dyn MentionPlanner>) {
    let _ = PLANNER.set(planner);
}

/// The mentions `texts` add to `object`, through the registered planner.
///
/// # Errors
///
/// [`MethodError::Unsupported`] when texts reference objects and no
/// planner is registered, and the planner's errors.
pub async fn plan_mentions(
    request: &ApiRequest<'_>,
    origin: (&str, &str, &str),
    texts: &[&str],
) -> Result<Option<Box<dyn ObjectMentions>>, MethodError> {
    let config = &request.context.config;
    if !texts.iter().any(|text| has_object_effects(config, text)) {
        return Ok(None);
    }
    match PLANNER.get() {
        Some(planner) => planner.plan(request, origin, texts).await,
        None => Err(MethodError::Unsupported("texts with references")),
    }
}
