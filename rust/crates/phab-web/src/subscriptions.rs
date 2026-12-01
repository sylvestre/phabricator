//! `/subscriptions/list/<phid>/` (`PhabricatorSubscriptionsListController`):
//! the subscribers of a revision, as a page for direct links; and
//! `/subscriptions/transaction/{add|rem}/<phid>/`
//! (`PhabricatorSubscriptionsTransactionController`), the subscribers a
//! revision transaction added or removed. PHP's pages open them as dialogs
//! (Ajax requests), which stay with PHP, as do the subscribers of other
//! objects.

use std::sync::Arc;

use askama::Template;
use axum::extract::{Path, RawQuery, State};
use axum::http::Uri;
use phab_app_differential::storage;
use phab_core::Phid;
use phab_db::edges;
use serde_json::Value;

use crate::error::PageError;
use crate::harbormaster::{Handle, Scope, handle, link_html, load_handles};
use crate::response::Page;
use crate::shell::Shell;
use crate::state::WebState;
use crate::viewer::WebUser;

#[derive(Template)]
#[template(path = "subscribers.html")]
pub(crate) struct SubscriberList {
    shell: Shell,
    /// The title, as HTML.
    heading_html: String,
    object_uri: String,
    object_name: String,
    /// Each subscriber's link.
    subscribers: Vec<String>,
}

/// `GET /subscriptions/list/<phid>/`.
pub(crate) async fn list<S: WebState>(
    State(state): State<Arc<S>>,
    viewer: WebUser,
    Path(phid): Path<String>,
    RawQuery(query): RawQuery,
    uri: Uri,
) -> Result<Page<SubscriberList>, PageError> {
    if form_urlencoded::parse(query.as_deref().unwrap_or("").as_bytes())
        .any(|(key, _)| key == "__ajax__" || key == "__dialog__")
    {
        return Err(PageError::Fallback("the subscribers dialog"));
    }
    if !phid.starts_with("PHID-DREV-") {
        return Err(PageError::Fallback("subscribers of an object not ported"));
    }
    viewer
        .require_application(&*state, "PhabricatorDifferentialApplication")
        .await?;
    let database = state.database();
    let phid = Phid::new(phid);
    let revision = storage::visible_revisions(
        database,
        state.config(),
        &viewer.user.viewer(),
        storage::load_revisions(database, std::slice::from_ref(&phid)).await?,
        state.now(),
    )
    .await
    .map_err(|error| PageError::Internal(Box::new(error)))?
    .pop()
    .ok_or(PageError::NotFound)?;
    // `loadSubscribersForPHID()`: the newest first.
    let subscribers: Vec<Phid> = edges::load_edges(
        database,
        std::slice::from_ref(&phid),
        &[edges::OBJECT_HAS_SUBSCRIBER],
        None,
    )
    .await?
    .into_iter()
    .map(|edge| edge.dst)
    .collect();
    let scope = Scope::new(state.as_ref(), &viewer);
    let handles = load_handles(state.as_ref(), &scope, &subscribers).await?;
    let current = uri.path_and_query().map_or("/", |path| path.as_str());
    Ok(Page(SubscriberList {
        shell: Shell::for_user(state.config(), &viewer, "Subscribers", current),
        heading_html: "Subscribers".to_owned(),
        object_uri: format!("/D{}", revision.id),
        object_name: format!("D{}: {}", revision.id, revision.title),
        subscribers: subscriber_links(state.as_ref(), &handles, &subscribers).await?,
    }))
}

/// The subscribers as `SubscriptionListDialogBuilder` lists them, under
/// `getFullName()`: users as "username (Real Name)", or their username
/// without a real name.
async fn subscriber_links<S: WebState>(
    state: &S,
    handles: &std::collections::HashMap<Phid, Handle>,
    subscribers: &[Phid],
) -> Result<Vec<String>, PageError> {
    let users: Vec<&Phid> = subscribers
        .iter()
        .filter(|phid| phid.as_str().starts_with("PHID-USER-"))
        .collect();
    let mut real_names = std::collections::HashMap::new();
    if !users.is_empty() {
        let database = state.database();
        let sql = format!(
            "SELECT phid, realName FROM {} WHERE phid IN ({})",
            database.table("user", "user"),
            phab_db::placeholders(users.len())
        );
        let found = phab_db::bind_all(
            phab_db::sqlx::query(&sql),
            users.iter().map(|phid| phid.as_str()),
        )
        .fetch_all(database.pool())
        .await
        .map_err(phab_db::DbError::from)?;
        for row in &found {
            real_names.insert(
                phab_db::rows::text(row, "phid")?,
                phab_db::rows::text(row, "realName")?,
            );
        }
    }
    Ok(subscribers
        .iter()
        .map(|subscriber| {
            let handle = handle(handles, subscriber);
            match real_names.get(subscriber.as_str()) {
                Some(real_name) if !real_name.is_empty() => link_html(
                    &format!("{} ({real_name})", handle.name),
                    handle.uri.as_deref(),
                    handle.closed,
                ),
                _ => handle.link_html(),
            }
        })
        .collect())
}

/// The values of a list of PHIDs PHP's `array_diff()` reads: a list, or a
/// map's values.
fn phid_values(value: &Value) -> Option<Vec<String>> {
    let values: Vec<&Value> = match value {
        Value::Array(list) => list.iter().collect(),
        Value::Object(map) => map.values().collect(),
        _ => return None,
    };
    values
        .into_iter()
        .map(|value| value.as_str().map(str::to_owned))
        .collect()
}

/// `GET /subscriptions/transaction/{add|rem}/<phid>/`: the subscribers a
/// revision transaction added or removed.
pub(crate) async fn transaction<S: WebState>(
    State(state): State<Arc<S>>,
    viewer: WebUser,
    Path((kind, phid)): Path<(String, String)>,
    RawQuery(query): RawQuery,
    uri: Uri,
) -> Result<Page<SubscriberList>, PageError> {
    if crate::transactions::is_ajax(query.as_deref()) {
        return Err(PageError::Fallback("the subscribers dialog"));
    }
    let (transaction, revision) = crate::transactions::load(state.as_ref(), &viewer, &phid).await?;
    let (Some(old), Some(new)) = (
        phid_values(&transaction.old_value),
        phid_values(&transaction.new_value),
    ) else {
        return Err(PageError::Fallback(
            "transactions which aren't subscriber lists",
        ));
    };
    let (changed, verb): (Vec<String>, &str) = match kind.as_str() {
        "add" => (
            new.into_iter().filter(|phid| !old.contains(phid)).collect(),
            "added",
        ),
        "rem" => (
            old.into_iter().filter(|phid| !new.contains(phid)).collect(),
            "removed",
        ),
        _ => return Err(PageError::NotFound),
    };
    let subscribers: Vec<Phid> = changed
        .iter()
        .map(|phid| Phid::new(phid.as_str()))
        .collect();
    let mut phids = subscribers.clone();
    phids.push(transaction.author_phid.clone());
    let scope = Scope::new(state.as_ref(), &viewer);
    let handles = load_handles(state.as_ref(), &scope, &phids).await?;
    let author = handle(&handles, &transaction.author_phid).link_html();
    let current = uri.path_and_query().map_or("/", |path| path.as_str());
    Ok(Page(SubscriberList {
        shell: Shell::for_user(state.config(), &viewer, "Subscribers", current),
        heading_html: format!("All {} subscribers {verb} by {author}", subscribers.len()),
        object_uri: format!("/D{}", revision.id),
        object_name: format!("D{}: {}", revision.id, revision.title),
        subscribers: subscriber_links(state.as_ref(), &handles, &subscribers).await?,
    }))
}
