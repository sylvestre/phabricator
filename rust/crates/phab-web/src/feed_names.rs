//! What the text view of `feed.query` and `feed.query_id`
//! (`phab_app_feed::text`) needs of the pages: the handles of the objects
//! the feed crate doesn't load (applications, buildables, diffs...), as
//! Harbormaster's pages load them ([`crate::harbormaster::load_handles()`])
//! for the call's user, and the labels of application capabilities.

use std::collections::HashMap;

use phab_app_feed::handles::Handle;
use phab_app_feed::text::{HandlesFuture, TitleNames};
use phab_conduit::{ApiRequest, MethodError};
use phab_core::{Config, Phid};
use phab_db::Database;

use crate::error::PageError;
use crate::state::WebState;

/// [`TitleNames`] for the Conduit methods of `phab-app-feed`.
#[derive(Debug, Default, Clone, Copy)]
pub struct FeedTitleNames;

/// What the handle queries need, for one call.
struct State {
    database: Database,
    config: Config,
    now: i64,
    engine: phab_remarkup::Engine,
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

    fn remarkup(&self) -> &phab_remarkup::Engine {
        &self.engine
    }

    fn php(&self) -> Option<&crate::php::PhpConduit> {
        None
    }
}

fn method_error(error: PageError) -> MethodError {
    match error {
        PageError::Fallback(reason) => MethodError::Unsupported(reason),
        other => MethodError::internal(format!("{other:?}")),
    }
}

async fn handles(
    request: &ApiRequest<'_>,
    phids: &[Phid],
) -> Result<HashMap<Phid, Handle>, MethodError> {
    if !phids.iter().all(crate::harbormaster::is_supported) {
        return Err(MethodError::Unsupported(
            "feed title names an object whose handle is not ported",
        ));
    }
    let user = request.user.clone().ok_or(MethodError::Unsupported(
        "feed titles of a call without a user",
    ))?;
    let context = request.context;
    let state = State {
        database: context.database.clone(),
        config: context.config.clone(),
        now: request.now,
        engine: crate::remarkup::new_engine(&context.config),
    };
    let scope = crate::harbormaster::Scope::for_user(
        phab_conduit::Context {
            database: context.database.clone(),
            config: context.config.clone(),
            hostname: context.hostname.clone(),
        },
        user,
        request.now,
    );
    let loaded = crate::harbormaster::load_handles(&state, &scope, phids)
        .await
        .map_err(method_error)?;
    phids
        .iter()
        .map(|phid| {
            let handle = loaded.get(phid).ok_or(MethodError::Unsupported(
                "feed title names an object whose handle is not ported",
            ))?;
            // `getLinkName()`: the full name, but for users (which the feed
            // crate loads).
            Ok((
                phid.clone(),
                Handle {
                    name: handle.full_name.clone(),
                    short_name: handle.name.clone(),
                    full_name: handle.full_name.clone(),
                    uri: handle.uri.clone(),
                },
            ))
        })
        .collect()
}

impl TitleNames for FeedTitleNames {
    fn handles<'a>(&'a self, request: &'a ApiRequest<'a>, phids: &'a [Phid]) -> HandlesFuture<'a> {
        Box::pin(handles(request, phids))
    }

    fn capability_label(&self, capability: &str) -> Option<String> {
        crate::feed::capability_label(capability).map(str::to_owned)
    }
}
