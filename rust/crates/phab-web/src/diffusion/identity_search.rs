//! `/diffusion/identity/` and its builtin query in the Phabricator style:
//! `DiffusionRepositoryIdentitySearchEngine` on [`crate::search_page`],
//! the identities as `renderResultList()` lists them, newest first, with
//! the user each matches or is assigned to.
//!
//! Left to PHP (`421`), on top of what [`crate::search_page`] leaves it:
//! any query string, more than a page of identities, configured identity
//! forms (the crumb's create action), and identities in other encodings.

use axum::http::HeaderMap;
use axum::response::Response;
use phab_core::Phid;

use super::search::DIFFUSION;
use crate::error::PageError;
use crate::harbormaster::{self, Scope};
use crate::phui::Resources;
use crate::phui::form::Control;
use crate::phui::views::{CrumbAction, ObjectItem, ObjectList};
use crate::search_page::{self, Engine};
use crate::state::WebState;
use crate::viewer::WebUser;

/// `DiffusionRepositoryIdentitySearchEngine`, whose "Edit Query" links to
/// Diffusion's search.
const ENGINE: Engine = Engine {
    class: "DiffusionRepositoryIdentitySearchEngine",
    base: "/diffusion/identity/",
    application_uri: "/diffusion/",
    parent_crumbs: &[],
    application: &DIFFUSION,
    builtins: &[("all", "All Identities")],
    can_export: false,
    can_use_in_panel: true,
    menu_crumb_actions: false,
    application_crumb: None,
    more_navigation: &[],
};

/// The page size of `PhabricatorApplicationSearchEngine`.
const PAGE_SIZE: usize = 100;

/// `DiffusionIdentityUnassignedDatasource::FUNCTION_TOKEN`.
const UNASSIGNED: &str = "unassigned()";

/// `PhabricatorRepositoryIdentityEditEngine::ENGINECONST`.
const EDIT_ENGINE: &str = "repository.identity";

/// `buildSearchForm()` of the builtin query.
fn controls() -> Vec<Control> {
    let tokenizer = |label: &str, name: &str, datasource: &str| Control::Tokenizer {
        label: label.to_owned(),
        name: name.to_owned(),
        datasource: datasource.to_owned(),
        placeholder: "Type a username or function...".to_owned(),
        tokens: Vec::new(),
    };
    let options = |pairs: &[(&str, &str)]| -> Vec<(String, String)> {
        pairs
            .iter()
            .map(|(key, name)| ((*key).to_owned(), (*name).to_owned()))
            .collect()
    };
    vec![
        tokenizer(
            "Matching Users",
            "effectivePHIDs",
            "PhabricatorPeopleUserFunctionDatasource",
        ),
        tokenizer(
            "Assigned To",
            "assignedPHIDs",
            "DiffusionIdentityAssigneeDatasource",
        ),
        Control::Text {
            label: "Identity Contains".to_owned(),
            name: "match".to_owned(),
            value: Some(String::new()),
            placeholder: None,
        },
        Control::Select {
            label: "Has Matching User".to_owned(),
            name: "hasEffectivePHID".to_owned(),
            value: Some(String::new()),
            options: options(&[
                ("", "(Show All)"),
                ("true", "Show Identities With Matching Users"),
                ("false", "Show Identities Without Matching Users"),
            ]),
        },
        Control::Select {
            label: "Order By".to_owned(),
            name: "order".to_owned(),
            value: None,
            options: options(&[
                ("newest", "Creation (Newest First)"),
                ("oldest", "Creation (Oldest First)"),
            ]),
        },
        Control::Submit {
            value: "Search".to_owned(),
        },
    ]
}

/// The parameters `buildSavedQueryFromRequest()` reads from a request
/// without any, in the order of the engine's fields.
fn empty_parameters() -> serde_json::Map<String, serde_json::Value> {
    use serde_json::{Value, json};
    let mut parameters = serde_json::Map::new();
    for (key, value) in [
        ("effectivePHIDs", json!([])),
        ("assignedPHIDs", json!([])),
        ("match", json!("")),
        ("hasEffectivePHID", Value::Null),
        ("ids", json!([])),
        ("phids", json!([])),
        ("order", Value::Null),
    ] {
        parameters.insert(key.to_owned(), value);
    }
    parameters
}

/// An identity as the list shows it.
struct Listed {
    id: i64,
    name: String,
    manual: Option<String>,
    effective: Option<String>,
}

/// The identities of the first page, newest first, and whether there are
/// more.
async fn load<S: WebState>(state: &S, size: usize) -> Result<(Vec<Listed>, bool), PageError> {
    let database = state.database();
    let sql = format!(
        "SELECT id, identityNameRaw, identityNameEncoding, manuallySetUserPHID, \
         currentEffectiveUserPHID FROM {} ORDER BY id DESC LIMIT {}",
        database.table("repository", "repository_identity"),
        size + 1
    );
    let rows = phab_db::sqlx::query(&sql)
        .fetch_all(database.pool())
        .await
        .map_err(phab_db::DbError::from)?;
    let mut listed = Vec::with_capacity(rows.len());
    for row in &rows {
        // `getUTF8StringFromStorage()` converts other encodings.
        if phab_db::rows::opt_text(row, "identityNameEncoding")?
            .is_some_and(|encoding| encoding != "utf8")
        {
            return Err(PageError::Fallback("an identity in another encoding"));
        }
        listed.push(Listed {
            id: phab_db::rows::int(row, "id")?,
            name: phab_db::rows::text(row, "identityNameRaw")?,
            manual: phab_db::rows::opt_text(row, "manuallySetUserPHID")?,
            effective: phab_db::rows::opt_text(row, "currentEffectiveUserPHID")?,
        });
    }
    let has_more = listed.len() > size;
    listed.truncate(size);
    Ok((listed, has_more))
}

/// Whether the identity forms were configured, which changes the crumb's
/// create action (`newCreateActionSpecifications()`).
async fn has_form_configurations<S: WebState>(state: &S) -> Result<bool, PageError> {
    let database = state.database();
    let sql = format!(
        "SELECT id FROM {} WHERE engineKey = ? LIMIT 1",
        database.table("search", "search_editengineconfiguration")
    );
    Ok(phab_db::sqlx::query(&sql)
        .bind(EDIT_ENGINE)
        .fetch_optional(database.pool())
        .await
        .map_err(phab_db::DbError::from)?
        .is_some())
}

/// The "Create Identity" crumb of the identity lists.
fn create_action() -> CrumbAction {
    CrumbAction {
        name: "Create Identity".to_owned(),
        href: "/diffusion/identity/edit/form/default/".to_owned(),
        icon: Some("fa-plus".to_owned()),
        workflow: false,
        disabled: false,
    }
}

/// `/diffusion/identity/query/edit/` (`processEditRequest()`): the "Saved
/// Queries" page of identity queries; any query string is PHP's.
async fn manage<S: WebState>(
    state: &S,
    viewer: &WebUser,
    headers: &HeaderMap,
    query: Option<&str>,
) -> Result<Response, PageError> {
    search_page::check_manage_request(query)?;
    if has_form_configurations(state).await? {
        return Err(PageError::Fallback("configured identity forms"));
    }
    search_page::manage(state, viewer, headers, &ENGINE, vec![create_action()]).await
}

/// `/diffusion/identity/` (`key` is `None`) or
/// `/diffusion/identity/query/<key>/` in the Phabricator style.
pub(crate) async fn render<S: WebState>(
    state: &S,
    viewer: &WebUser,
    headers: &HeaderMap,
    path: &str,
    key: Option<&str>,
    query: Option<&str>,
) -> Result<Response, PageError> {
    if key == Some("edit") {
        return manage(state, viewer, headers, query).await;
    }
    if key == Some("advanced") {
        if has_form_configurations(state).await? {
            return Err(PageError::Fallback("configured identity forms"));
        }
        return super::search::empty_advanced(
            state,
            viewer,
            (headers, path, query),
            &ENGINE,
            super::search::Advanced {
                builtin_controls: None,
                empty: empty_parameters(),
                controls: controls(),
                crumb_actions: vec![create_action()],
                navigation: Vec::new(),
            },
        )
        .await;
    }
    let (key, title) = ENGINE.check(state, viewer, key, query).await?;
    if has_form_configurations(state).await? {
        return Err(PageError::Fallback("configured identity forms"));
    }
    let (identities, has_more) = load(state, PAGE_SIZE).await?;
    if has_more {
        return Err(PageError::Fallback("more than a page of identities"));
    }
    let items = items(state, viewer, &identities).await?;
    let frame = search_page::Frame::load(state, viewer, headers).await?;
    let resources = Resources::new(0);
    let query = search_page::Query {
        key,
        title,
        controls: controls(),
        crumb_actions: vec![create_action()],
        result_actions: Vec::new(),
        table: false,
        new_user: false,
        application_menu: None,
        pager: None,
        results: Box::new(move |resources: &mut Resources| {
            ObjectList {
                items,
                no_data: Some("No Identities found.".to_owned()),
                ..ObjectList::default()
            }
            .render(resources)
        }),
    };
    search_page::render(
        state, viewer, headers, path, &ENGINE, &frame, resources, query,
    )
}

/// The identities of `renderResultList()`, with the names of the users
/// they match or are assigned to.
async fn items<S: WebState>(
    state: &S,
    viewer: &WebUser,
    identities: &[Listed],
) -> Result<Vec<ObjectItem>, PageError> {
    // `loadHandles()` of the users the identities match or are assigned
    // to.
    let phids: Vec<Phid> = identities
        .iter()
        .flat_map(|identity| [&identity.effective, &identity.manual])
        .flatten()
        .filter(|phid| phid.as_str() != UNASSIGNED)
        .map(Phid::new)
        .collect();
    let handles = if phids.is_empty() {
        std::collections::HashMap::new()
    } else {
        harbormaster::load_handles(state, &Scope::new(state, viewer), &phids).await?
    };
    let name = |phid: &str| {
        harbormaster::handle(&handles, &Phid::new(phid))
            .name
            .clone()
    };
    Ok(identities
        .iter()
        .map(|identity| {
            let mut icons = Vec::new();
            let mut status = "fa-circle-o grey";
            if let Some(effective) = identity
                .effective
                .as_deref()
                .filter(|phid| !phid.is_empty())
            {
                icons.push((
                    "fa-id-badge".to_owned(),
                    crate::diff_html::escape(&format!("Matches User: {}", name(effective))),
                ));
                status = "fa-id-badge";
            }
            match identity.manual.as_deref().filter(|phid| !phid.is_empty()) {
                Some(UNASSIGNED) => {
                    icons.push(("fa-ban".to_owned(), "Explicitly Unassigned".to_owned()));
                    status = "fa-ban";
                }
                Some(manual) => {
                    icons.push((
                        "fa-user".to_owned(),
                        crate::diff_html::escape(&format!("Assigned To: {}", name(manual))),
                    ));
                    status = "fa-user";
                }
                None => {}
            }
            ObjectItem {
                object_name: Some(format!("Identity {}", identity.id)),
                // `getIdentityShortName()` is the name.
                header: identity.name.clone(),
                href: Some(format!("/diffusion/identity/view/{}/", identity.id)),
                icons,
                status_icon: Some((status.to_owned(), String::new())),
                ..ObjectItem::default()
            }
        })
        .collect())
}

/// The results of a query panel of `DiffusionRepositoryIdentitySearchEngine`
/// (its builtin query, `all`): the first page of the panel's limit, and
/// whether there are more.
pub(crate) async fn panel_results<S: WebState>(
    state: &S,
    viewer: &WebUser,
    limit: Option<usize>,
) -> Result<(Vec<ObjectItem>, bool), PageError> {
    let (identities, has_more) = load(state, limit.unwrap_or(PAGE_SIZE)).await?;
    Ok((items(state, viewer, &identities).await?, has_more))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The key PHP gives the empty query (`GTc07d.4YXoK` on the copies).
    #[test]
    fn the_empty_query_has_phps_key() {
        assert_eq!(
            crate::saved_query_store::query_key(ENGINE.class, &empty_parameters()).as_deref(),
            Some("GTc07d.4YXoK")
        );
    }
}
