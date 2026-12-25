//! `/diffusion/identity/[query/<key>/]` (`DiffusionIdentityListController`,
//! the builtin "All Identities" query of
//! `DiffusionRepositoryIdentitySearchEngine`) and
//! `/diffusion/identity/view/<id>/` (`DiffusionIdentityViewController`):
//! the names commits are written under and the users they match.
//! Identities follow the most open policy. Saved queries, filters,
//! identities with transactions (the timeline) or referenced files, and
//! names in other encodings are PHP's.

use std::collections::HashMap;
use std::sync::Arc;

use axum::extract::{Path, RawQuery, State};
use axum::http::{HeaderMap, Uri};
use axum::response::{IntoResponse as _, Response};
use phab_core::Phid;
use phab_db::rows;
use phab_db::sqlx::mysql::MySqlRow;

use super::APPLICATION;
use crate::diff_html::escape;
use crate::error::PageError;
use crate::harbormaster::{self, Handle, Scope};
use crate::response::Page;
use crate::state::WebState;
use crate::style::Style;
use crate::system::{Body, Item, Link, List, PageBuilder, Property, Section, SystemPage};
use crate::viewer::WebUser;

/// `PhabricatorApplicationSearchEngine` shows this many results a page.
const PAGE_SIZE: usize = 100;

/// `DiffusionIdentityUnassignedDatasource::FUNCTION_TOKEN`.
const UNASSIGNED: &str = "unassigned()";

/// A `repository_identity`.
struct Identity {
    id: i64,
    phid: Phid,
    name: String,
    automatic: Option<String>,
    manual: Option<String>,
    effective: Option<String>,
    email: Option<String>,
}

const COLUMNS: &str = "id, phid, identityNameRaw, identityNameEncoding, \
     automaticGuessedUserPHID, manuallySetUserPHID, currentEffectiveUserPHID, emailAddress";

impl Identity {
    fn from_row(row: &MySqlRow) -> Result<Self, PageError> {
        // `getUTF8StringFromStorage()` converts other encodings.
        if rows::opt_text(row, "identityNameEncoding")?.is_some_and(|encoding| encoding != "utf8") {
            return Err(PageError::Fallback("an identity in another encoding"));
        }
        let nonempty = |column: &str| -> Result<Option<String>, PageError> {
            Ok(rows::opt_text(row, column)?.filter(|value| !value.is_empty()))
        };
        Ok(Self {
            id: rows::int(row, "id")?,
            phid: Phid::new(rows::text(row, "phid")?),
            name: rows::text(row, "identityNameRaw")?,
            automatic: nonempty("automaticGuessedUserPHID")?,
            manual: nonempty("manuallySetUserPHID")?,
            effective: nonempty("currentEffectiveUserPHID")?,
            email: rows::opt_text(row, "emailAddress")?,
        })
    }

    /// `getURI()`.
    fn uri(&self) -> String {
        format!("/diffusion/identity/view/{}/", self.id)
    }

    /// The user PHIDs the pages name.
    fn user_phids(&self) -> impl Iterator<Item = Phid> + '_ {
        [&self.automatic, &self.manual, &self.effective]
            .into_iter()
            .flatten()
            .filter(|phid| phid.as_str() != UNASSIGNED)
            .map(Phid::new)
    }
}

async fn handles<S: WebState>(
    state: &S,
    viewer: &WebUser,
    identities: &[Identity],
) -> Result<HashMap<Phid, Handle>, PageError> {
    let phids: Vec<Phid> = identities.iter().flat_map(Identity::user_phids).collect();
    if phids.is_empty() {
        return Ok(HashMap::new());
    }
    harbormaster::load_handles(state, &Scope::new(state, viewer), &phids).await
}

/// The `after` cursor of the query string; any other parameter is a query
/// PHP builds.
fn cursor(query: Option<&str>) -> Result<Option<i64>, PageError> {
    let mut after = None;
    for (key, value) in form_urlencoded::parse(query.unwrap_or("").as_bytes()) {
        match key.as_ref() {
            "after" if !value.is_empty() && value.bytes().all(|byte| byte.is_ascii_digit()) => {
                after = Some(
                    value
                        .parse()
                        .map_err(|_| PageError::Fallback("an unusual cursor"))?,
                );
            }
            _ => return Err(PageError::Fallback("a search query")),
        }
    }
    Ok(after)
}

async fn list_page<S: WebState>(
    state: &S,
    viewer: &WebUser,
    query: Option<&str>,
    uri: &Uri,
) -> Result<Page<SystemPage>, PageError> {
    let after = cursor(query)?;
    if phab_app_harbormaster::web::has_named_queries(
        state.database(),
        &viewer.user.phid,
        "DiffusionRepositoryIdentitySearchEngine",
    )
    .await?
    {
        return Err(PageError::Fallback("saved search queries"));
    }
    let database = state.database();
    let sql = format!(
        "SELECT {COLUMNS} FROM {} WHERE id < ? ORDER BY id DESC LIMIT {}",
        database.table("repository", "repository_identity"),
        PAGE_SIZE + 1
    );
    let found = phab_db::sqlx::query(&sql)
        .bind(after.unwrap_or(i64::MAX))
        .fetch_all(database.pool())
        .await
        .map_err(phab_db::DbError::from)?;
    let mut identities = found
        .iter()
        .map(Identity::from_row)
        .collect::<Result<Vec<_>, _>>()?;
    let next = (identities.len() > PAGE_SIZE).then(|| identities[PAGE_SIZE - 1].id);
    identities.truncate(PAGE_SIZE);
    let handles = handles(state, viewer, &identities).await?;
    let name = |phid: &str| {
        harbormaster::handle(&handles, &Phid::new(phid))
            .name
            .clone()
    };
    let items = identities
        .iter()
        .map(|identity| {
            let mut icon = "fa-circle-o grey";
            let mut attributes_html = vec![escape(&format!("Identity {}", identity.id))];
            if let Some(effective) = &identity.effective {
                attributes_html.push(format!(
                    "<span class=\"fa fa-id-badge\" aria-hidden=\"true\"></span> {}",
                    escape(&format!("Matches User: {}", name(effective)))
                ));
                icon = "fa-id-badge";
            }
            match identity.manual.as_deref() {
                Some(UNASSIGNED) => {
                    attributes_html.push(
                        "<span class=\"fa fa-ban\" aria-hidden=\"true\"></span> Explicitly \
                         Unassigned"
                            .to_owned(),
                    );
                    icon = "fa-ban";
                }
                Some(manual) => {
                    attributes_html.push(format!(
                        "<span class=\"fa fa-user\" aria-hidden=\"true\"></span> {}",
                        escape(&format!("Assigned To: {}", name(manual)))
                    ));
                    icon = "fa-user";
                }
                None => {}
            }
            Item {
                name: identity.name.clone(),
                uri: Some(identity.uri()),
                icon: Some(icon.to_owned()),
                attributes_html,
                ..Item::default()
            }
        })
        .collect();
    let mut page = PageBuilder::new("All Identities")
        .title("Query: All Identities")
        .nav(vec![
            Link::new("All Identities", "/diffusion/identity/query/all/").inactive(true),
        ])
        .section(Section::untitled(Body::List(List {
            items,
            empty: "No Identities found.".to_owned(),
        })))
        .side(Link::new("Create Identity", "/diffusion/identity/edit/").icon("fa-plus-square"));
    if let Some(next) = next {
        page = page.section(Section::untitled(Body::Html(format!(
            "<nav class=\"pager\"><a href=\"?after={next}\">Next Page</a></nav>"
        ))));
    }
    Ok(page.build(state, viewer, uri))
}

/// `GET /diffusion/identity/`: the default query, "All Identities".
pub(crate) async fn list<S: WebState>(
    State(state): State<Arc<S>>,
    crate::viewer::UsersOnly(viewer): crate::viewer::UsersOnly,
    style: Style,
    headers: HeaderMap,
    RawQuery(query): RawQuery,
    uri: Uri,
) -> Result<Response, PageError> {
    if style == Style::Phabricator {
        return super::identity_search::render(
            state.as_ref(),
            &viewer,
            &headers,
            uri.path(),
            None,
            query.as_deref(),
        )
        .await;
    }
    viewer.require_application(&*state, APPLICATION).await?;
    Ok(list_page(state.as_ref(), &viewer, query.as_deref(), &uri)
        .await?
        .into_response())
}

/// `GET /diffusion/identity/query/{key}/`: the builtin query.
pub(crate) async fn query<S: WebState>(
    State(state): State<Arc<S>>,
    crate::viewer::UsersOnly(viewer): crate::viewer::UsersOnly,
    style: Style,
    headers: HeaderMap,
    Path(key): Path<String>,
    RawQuery(query): RawQuery,
    uri: Uri,
) -> Result<Response, PageError> {
    if style == Style::Phabricator {
        return super::identity_search::render(
            state.as_ref(),
            &viewer,
            &headers,
            uri.path(),
            Some(&key),
            query.as_deref(),
        )
        .await;
    }
    viewer.require_application(&*state, APPLICATION).await?;
    if key != "all" {
        return Err(PageError::Fallback("a saved search query"));
    }
    Ok(list_page(state.as_ref(), &viewer, query.as_deref(), &uri)
        .await?
        .into_response())
}

/// Whether a row of `table` names the object.
async fn has_rows<S: WebState>(
    state: &S,
    database: &str,
    table: &str,
    phid: &Phid,
) -> Result<bool, PageError> {
    let db = state.database();
    let sql = format!(
        "SELECT 1 FROM {} WHERE objectPHID = ? LIMIT 1",
        db.table(database, table)
    );
    Ok(phab_db::sqlx::query(&sql)
        .bind(phid.as_str())
        .fetch_optional(db.pool())
        .await
        .map_err(phab_db::DbError::from)?
        .is_some())
}

/// `GET /diffusion/identity/view/{id}/`.
pub(crate) async fn view<S: WebState>(
    State(state): State<Arc<S>>,
    crate::viewer::UsersOnly(viewer): crate::viewer::UsersOnly,
    Path(id): Path<String>,
    (uri, style, headers): (Uri, crate::style::Style, axum::http::HeaderMap),
) -> Result<axum::response::Response, PageError> {
    use axum::response::IntoResponse;

    viewer.require_application(&*state, APPLICATION).await?;
    if style == crate::style::Style::Phabricator
        && let Some(reason) = crate::phui::page::unsupported_request(uri.query())
    {
        return Err(PageError::Fallback(reason));
    }
    crate::system::no_query(&uri)?;
    let state = state.as_ref();
    let id = crate::system::parse_id(&id)?;
    let database = state.database();
    let sql = format!(
        "SELECT {COLUMNS} FROM {} WHERE id = ?",
        database.table("repository", "repository_identity")
    );
    let row = phab_db::sqlx::query(&sql)
        .bind(id)
        .fetch_optional(database.pool())
        .await
        .map_err(phab_db::DbError::from)?
        .ok_or(PageError::NotFound)?;
    let identity = Identity::from_row(&row)?;
    if has_rows(
        state,
        "repository",
        "repository_identitytransaction",
        &identity.phid,
    )
    .await?
    {
        return Err(PageError::Fallback("an identity with transactions"));
    }
    // `PhabricatorFilesCurtainExtension`.
    let show_files = harbormaster::can_use(state, &viewer, "PhabricatorFilesApplication").await?;
    if show_files && has_rows(state, "file", "file_attachment", &identity.phid).await? {
        return Err(PageError::Fallback("an identity with referenced files"));
    }
    let handles = handles(state, &viewer, std::slice::from_ref(&identity)).await?;
    if style == crate::style::Style::Phabricator {
        return phabricator_view(state, &viewer, &headers, &identity, (&handles, show_files)).await;
    }
    // `buildPropertyValue()`.
    let value = |phid: &Option<String>| match phid.as_deref() {
        Some(UNASSIGNED) => "<em>Explicitly Unassigned</em>".to_owned(),
        None => "<em>None</em>".to_owned(),
        Some(phid) => harbormaster::handle(&handles, &Phid::new(phid)).short_link_html(),
    };
    let properties = vec![
        Property::text("Email Address", identity.email.as_deref().unwrap_or("")),
        Property::html("Effective User", value(&identity.effective)),
        Property::html("Automatically Detected User", value(&identity.automatic)),
        Property::html("Assigned To", value(&identity.manual)),
    ];
    let assigned = if identity.effective.is_some() {
        "<span class=\"tag\"><span class=\"fa fa-check\" aria-hidden=\"true\"></span> \
         Assigned</span>"
    } else {
        "<span class=\"tag\"><span class=\"fa fa-bomb\" aria-hidden=\"true\"></span> \
         Unassigned</span>"
    };
    let mut page = PageBuilder::new(&identity.name)
        .title(format!("Identity {}", identity.id))
        .icon("fa-globe")
        .nav(vec![
            Link::new("Identities", "/diffusion/identity/"),
            Link::new(format!("Identity {}", identity.id), identity.uri()).inactive(true),
        ])
        .section(Section::new(
            "Identity Assignments",
            Body::Html(assigned.to_owned()),
        ))
        .section(Section::untitled(Body::Properties(properties)))
        // The most open policy: every user can edit identities.
        .side(
            Link::new(
                "Edit Identity",
                format!("/diffusion/identity/edit/{}/", identity.id),
            )
            .icon("fa-pencil"),
        );
    if show_files {
        page = page.section(Section::new(
            "Referenced Files",
            Body::Html("<p class=\"muted\">None</p>".to_owned()),
        ));
    }
    Ok(page.build(state, &viewer, &uri).into_response())
}

/// `DiffusionIdentityViewController` in the Phabricator style: the
/// curtain ("Edit Identity", which every user may, and the "Referenced
/// Files" panel), the assignments and the timeline of an identity
/// without transactions. Users who are away go to PHP.
#[expect(
    clippy::too_many_lines,
    reason = "PHP builds the page in one method, whose order the metadata follows"
)]
async fn phabricator_view<S: WebState>(
    state: &S,
    viewer: &WebUser,
    headers: &axum::http::HeaderMap,
    identity: &Identity,
    (handles, show_files): (&HashMap<Phid, Handle>, bool),
) -> Result<axum::response::Response, PageError> {
    use crate::phui::Resources;
    use crate::phui::views::{Action, Crumb, Header, ObjectBox, Tag};

    // `buildPropertyValue()`: `renderHandle()` of the users, disabled
    // users and users who can't be reached with their availability;
    // users who are away are PHP's.
    let user_phids: Vec<Phid> = [&identity.effective, &identity.automatic, &identity.manual]
        .into_iter()
        .flatten()
        .filter(|phid| phid.starts_with("PHID-USER-"))
        .map(Phid::new)
        .collect();
    let users = crate::hovercard::load_handles(state, viewer, &user_phids).await?;
    let value = |phid: &Option<String>| -> Result<String, PageError> {
        Ok(match phid.as_deref() {
            Some(UNASSIGNED) => "<em>Explicitly Unassigned</em>".to_owned(),
            None => "<em>None</em>".to_owned(),
            Some(phid) => {
                let handle = harbormaster::handle(handles, &Phid::new(phid));
                match (&handle.uri, users.get(phid)) {
                    (Some(_), Some(user)) => user.plain_link(),
                    _ => return Err(PageError::Fallback("identities of users Rust can't link")),
                }
            }
        })
    };
    let properties = vec![
        (
            "Email Address",
            crate::diff_html::escape(identity.email.as_deref().unwrap_or("")),
        ),
        ("Effective User", value(&identity.effective)?),
        ("Automatically Detected User", value(&identity.automatic)?),
        ("Assigned To", value(&identity.manual)?),
    ];
    let tag = if identity.effective.is_some() {
        ("green", "fa-check", "Assigned")
    } else {
        ("indigo", "fa-bomb", "Unassigned")
    };
    let chrome = crate::phui::page::Chrome::load(state, viewer, headers).await?;

    let mut resources = Resources::new(0);
    // `newCurtainView()` gives the action list its ID.
    let action_list_id = resources.unique_id();
    // `PHUITwoColumnView`: the main column, the curtain, then the header.
    let mut assignments = ObjectBox::new();
    assignments.header = Some(Header {
        text_tag: Some(Tag {
            name: tag.2.to_owned(),
            icon: Some(tag.1.to_owned()),
            color: Some(tag.0.to_owned()),
            ..Tag::default()
        }),
        ..Header::new("Identity Assignments")
    });
    assignments.background = Some("phui-box-blue-property".to_owned());
    assignments.children = Box::new(move |resources: &mut Resources| {
        crate::phui::div(
            "phui-property-list-view ",
            &crate::phui::views::property_list(resources, &properties),
        )
    });
    let mut main = assignments.render(&mut resources);
    main.push_str(&crate::phui::timeline::render(
        &mut resources,
        &chrome,
        &[],
        &serde_json::json!([]),
        true,
    ));
    // Every user may edit identities (the most open policy).
    let actions = [Action {
        icon: Some("fa-pencil".to_owned()),
        ..Action::link(
            "Edit Identity",
            format!("/diffusion/identity/edit/{}/", identity.id),
        )
    }];
    let mut panels = Vec::new();
    if show_files {
        panels.push((
            "Referenced Files".to_owned(),
            crate::object_curtain::ref_list(&mut resources, ""),
        ));
    }
    let side = crate::phui::views::curtain(&mut resources, &action_list_id, &actions, &panels);
    let header = Header {
        action_list_id: Some(action_list_id),
        icon: Some("fa-globe".to_owned()),
        ..Header::new(identity.name.clone())
    }
    .render(&mut resources);
    let body = crate::phui::views::two_column(&mut resources, &[], &main, &side, &header);
    let title = format!("Identity {}", identity.id);
    let page = crate::phui::page::Page {
        title: title.clone(),
        application: &super::search::DIFFUSION,
        crumb_actions: Vec::new(),
        crumbs: vec![
            Crumb {
                name: "Diffusion".to_owned(),
                href: Some("/diffusion/".to_owned()),
                icon: Some("fa-code".to_owned()),
            },
            Crumb {
                name: "Identities".to_owned(),
                href: Some("/diffusion/identity/".to_owned()),
                icon: None,
            },
            Crumb {
                name: title,
                href: None,
                icon: None,
            },
        ],
        crumbs_border: true,
        nav: None,
        application_menu: Vec::new(),
        classes: Vec::new(),
    };
    let config = state.config();
    let html = chrome.render(&mut resources, config, &page, &body, headers)?;
    Ok(crate::phui::page::html_response(
        config,
        headers,
        state.now(),
        html,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_cursor_is_ported() {
        assert_eq!(cursor(Some("after=5")).unwrap(), Some(5));
        assert!(cursor(Some("match=alice")).is_err());
    }
}
