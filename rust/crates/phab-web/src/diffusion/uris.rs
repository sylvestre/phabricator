//! The pages of a repository's URIs: the clone dialog (`clone/`,
//! `DiffusionCloneController`) and a URI (`uri/view/<id>/`,
//! `DiffusionRepositoryURIViewController`), from the URIs as
//! `PhabricatorRepository::getURIs()` attaches them
//! ([`phab_app_diffusion::uri_edit::attached_uris()`]).
//!
//! Left to PHP (`421`): URIs `PhutilURI` may read differently and URIs
//! with transactions (the URI page's timeline).

use axum::response::{IntoResponse, Response};
use phab_app_differential::repository;
use phab_app_diffusion::uri_edit::{self, AttachedUri};

use super::{Context, Link};
use crate::diff_html::escape;
use crate::error::PageError;
use crate::harbormaster::{internal, method_error};
use crate::state::WebState;
use crate::system::{self, Body, PageBuilder, Property, Section};
use crate::viewer::WebUser;

/// `PhutilCommandString::escapeArgument()` in the default mode.
fn escape_argument(text: &str) -> String {
    format!("'{}'", text.replace('\'', "'\\''"))
}

/// `csprintf('%R', ...)`: the text as is when it is safe, quoted otherwise.
pub(crate) fn readable_argument(text: &str) -> String {
    let safe = !text.is_empty()
        && text
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b":/@._+-".contains(&byte));
    if safe {
        text.to_owned()
    } else {
        escape_argument(text)
    }
}

/// The repository's URIs, or why PHP shows them.
async fn uris<S: WebState>(state: &S, context: &Context) -> Result<Vec<AttachedUri>, PageError> {
    uri_edit::attached_uris(state.database(), context.repository.phid.as_str())
        .await
        .map_err(method_error)
}

/// A row of the URIs panel: the icons and labels of the URI's status, I/O
/// and display, its display URI and its page.
#[derive(Clone)]
pub(crate) struct UriRow {
    pub(crate) status_icon: String,
    pub(crate) display_uri: String,
    pub(crate) view_uri: String,
    pub(crate) io_icon: String,
    pub(crate) io_label: String,
    pub(crate) display_icon: String,
    pub(crate) display_label: String,
}

/// The rows of the URIs panel, in `getURIs()`'s order.
pub(crate) async fn attached<S: WebState>(
    state: &S,
    context: &Context,
) -> Result<Vec<UriRow>, PageError> {
    let mut rows = Vec::new();
    for uri in uris(state, context).await? {
        let (display_uri, _) = display_uri(&uri)?;
        let (io_icon, io_color, io_label, _) = io_spec(uri.effective_io());
        let (display_icon, display_color, display_label, _) = display_spec(uri.effective_display());
        rows.push(UriRow {
            status_icon: if uri.disabled {
                "fa-times grey".to_owned()
            } else {
                "fa-check green".to_owned()
            },
            display_uri: display_uri.clone(),
            view_uri: format!("{}uri/view/{}/", context.repository.uri(), uri.id),
            io_icon: format!("{io_icon} {io_color}"),
            io_label: io_label.to_owned(),
            display_icon: format!("{display_icon} {display_color}"),
            display_label: display_label.to_owned(),
        });
    }
    Ok(rows)
}

/// `getDisplayURI()`.
fn display_uri(uri: &AttachedUri) -> Result<&(String, String), PageError> {
    uri.display_uri
        .as_ref()
        .ok_or(PageError::Fallback("URIs PhutilURI may read differently"))
}

/// The URIs "Clone Repository" shows, in order, as `renderCloneURI()`
/// displays them (`csprintf('%R', $uri->getDisplayURI())`).
pub(crate) async fn shown_display_uris<S: WebState>(
    state: &S,
    context: &Context,
) -> Result<Vec<String>, PageError> {
    let mut shown = Vec::new();
    for uri in uris(state, context).await? {
        if uri.disabled || uri.effective_display() == "never" {
            continue;
        }
        let (text, _) = display_uri(&uri)?;
        shown.push(readable_argument(text));
    }
    Ok(shown)
}

/// `GET <repository>/clone/`: the URIs to clone the repository from.
pub(crate) async fn clone<S: WebState>(
    state: &S,
    viewer: &WebUser,
    context: Context,
) -> Result<Response, PageError> {
    let mut properties = Vec::new();
    for uri in uris(state, &context).await? {
        if uri.disabled {
            continue;
        }
        if uri.effective_display() == "never" {
            continue;
        }
        let (text, _) = display_uri(&uri)?;
        properties.push(Property::html(
            "Clone",
            format!("<code>{}</code>", escape(&readable_argument(text))),
        ));
    }
    let title = context.title("Clone Repository");
    let mut page = PageBuilder::new("Clone Repository").title(title);
    page = if properties.is_empty() {
        page.section(Section::untitled(Body::Notice(
            "Repository has no URIs set.".to_owned(),
        )))
    } else {
        page.section(Section::untitled(Body::Properties(properties)))
    };
    if !context.ref_alternatives().await?.is_empty() {
        let refs = context.uri("refs", Link::default());
        page = page.section(Section::untitled(Body::Html(format!(
            "<p class=\"notice\">{} <a href=\"{}\">View Alternatives</a></p>",
            escape(&format!(
                "The ref \"{}\" is ambiguous in this repository.",
                context.branch
            )),
            escape(&refs)
        ))));
    }
    let close = context.uri(
        "branch",
        Link {
            path: Some("/"),
            ..Link::default()
        },
    );
    let uri = context.current.parse().unwrap_or_default();
    Ok(page
        .side(system::Link::new("Close", close))
        .build(state, viewer, &uri)
        .into_response())
}

/// Whether a row of the URI's transactions exists: PHP shows them in a
/// timeline.
async fn has_transactions<S: WebState>(state: &S, phid: &str) -> Result<bool, PageError> {
    let database = state.database();
    let sql = format!(
        "SELECT 1 FROM {} WHERE objectPHID = ? LIMIT 1",
        database.table("repository", "repository_uritransaction")
    );
    Ok(phab_db::sqlx::query(&sql)
        .bind(phid)
        .fetch_optional(database.pool())
        .await
        .map_err(phab_db::DbError::from)?
        .is_some())
}

/// `PHUIStatusItemView` of a property: an icon, a label and a note.
fn status(icon: &str, color: &str, label: &str, note: &str) -> String {
    format!(
        "<span class=\"fa {icon} {color}\" aria-hidden=\"true\"></span> <strong>{}</strong> \
         <span class=\"note\">{}</span>",
        escape(label),
        escape(note)
    )
}

/// `getIOTypeMap()`'s icon, color, label and note; a type the map doesn't
/// have (the read I/O types of hosting) shows as its name.
fn io_spec(io: &str) -> (&'static str, &'static str, &str, &'static str) {
    match io {
        "observe" => (
            "fa-download",
            "green",
            "Observe",
            "Changes to this URI will be observed and pulled.",
        ),
        "mirror" => (
            "fa-upload",
            "green",
            "Mirror",
            "A copy of any changes will be pushed to this URI.",
        ),
        "none" => (
            "fa-times",
            "grey",
            "No I/O",
            "No changes will be pushed or pulled from this URI.",
        ),
        _ => ("", "", io, ""),
    }
}

/// `getDisplayTypeMap()`'s icon, color, label and note.
fn display_spec(display: &str) -> (&'static str, &'static str, &'static str, &'static str) {
    if display == "always" {
        (
            "fa-eye",
            "green",
            "Visible",
            "This URI will be shown to users as a clone URI.",
        )
    } else {
        (
            "fa-eye-slash",
            "grey",
            "Hidden",
            "This URI will be hidden from users.",
        )
    }
}

/// `GET <repository>/uri/view/<id>/`, in the Phabricator style when
/// `phabricator` has the request's headers.
pub(crate) async fn view<S: WebState>(
    state: &S,
    viewer: &WebUser,
    context: Context,
    id: i64,
    phabricator: Option<&axum::http::HeaderMap>,
) -> Result<Response, PageError> {
    let uris = uris(state, &context).await?;
    let uri = uris
        .iter()
        .find(|uri| uri.id == id)
        .ok_or(PageError::NotFoundRequiring(super::CONTEXT_RESOURCES))?;
    if let Some(headers) = phabricator {
        return view_phabricator(state, viewer, &context, uri, headers).await;
    }
    if has_transactions(state, &uri.phid).await? {
        return Err(PageError::Fallback("URIs with transactions"));
    }
    let (text, _) = display_uri(uri)?;
    let display = uri.effective_display();
    let repository = &context.repository;
    let can_edit = repository::can_edit(
        state.database(),
        state.config(),
        &viewer.user.viewer(),
        repository,
        state.now(),
    )
    .await
    .map_err(internal)?;
    let io = io_spec(uri.effective_io());
    let shown = display_spec(display);
    let properties = vec![
        Property::text("URI", text),
        Property::html("I/O", status(io.0, io.1, io.2, io.3)),
        Property::html("Display", status(shown.0, shown.1, shown.2, shown.3)),
    ];
    let base = repository.uri();
    let (disable_name, disable_icon) = if uri.disabled {
        ("Enable URI", "fa-check")
    } else {
        ("Disable URI", "fa-ban")
    };
    let page = PageBuilder::new(format!("{}: URI {id}", repository.display_name()))
        .title(format!("URI · {}", repository.display_name()))
        .icon("fa-pencil")
        .tag(if uri.disabled { "Disabled" } else { "Active" })
        .nav(vec![
            system::Link::new(repository.display_name(), base.clone()),
            system::Link::new("Manage", format!("{base}manage/")),
            system::Link::new("URIs", format!("{base}manage/uris/")),
        ])
        .section(Section::new("Details", Body::Properties(properties)))
        .side(
            system::Link::new("Edit URI", format!("{base}uri/edit/{id}/"))
                .icon("fa-pencil")
                .inactive(!can_edit),
        )
        .side(
            system::Link::new(disable_name, format!("{base}uri/disable/{id}/"))
                .icon(disable_icon)
                .inactive(!can_edit),
        );
    let current = context.current.parse().unwrap_or_default();
    Ok(page.build(state, viewer, &current).into_response())
}

/// `getTitle()` of a URI's transactions Rust draws: its creation. The
/// others, unless hidden, are PHP's.
fn uri_title(
    transaction: &phab_app_harbormaster::web::Transaction,
    object: &phab_core::Phid,
) -> Result<Vec<crate::herald::rule_page::Piece>, PageError> {
    use crate::herald::rule_page::Piece;
    match transaction.transaction_type.as_str() {
        "core:create" => Ok(vec![
            Piece::Link(transaction.author_phid.clone()),
            Piece::Discard(object.clone()),
            Piece::Html(" created this object.".to_owned()),
        ]),
        _ => Err(PageError::Fallback("URI transactions not ported")),
    }
}

/// `DiffusionRepositoryURIViewController` in the Phabricator style: the
/// header with the URI's status, the details (URI, I/O, display), the
/// timeline and the curtain (its two actions and "Referenced Files").
#[expect(
    clippy::too_many_lines,
    reason = "the page, in PHP's order of rendering"
)]
async fn view_phabricator<S: WebState>(
    state: &S,
    viewer: &WebUser,
    context: &Context,
    uri: &AttachedUri,
    headers: &axum::http::HeaderMap,
) -> Result<Response, PageError> {
    use crate::herald::rule_page;
    use crate::phui::layout::{StatusItem, status_list};
    use crate::phui::page::{Chrome, Page};
    use crate::phui::views::{self, Action, Crumb, Header, ObjectBox, Tag};
    use crate::phui::{Resources, timeline};
    use phab_app_harbormaster::web::TransactionTable;

    let (text, _) = display_uri(uri)?;
    let io = io_spec(uri.effective_io());
    if io.0.is_empty() {
        return Err(PageError::Fallback("unusual I/O types"));
    }
    let shown = display_spec(uri.effective_display());
    let repository = &context.repository;
    let can_edit = repository::can_edit(
        state.database(),
        state.config(),
        &viewer.user.viewer(),
        repository,
        state.now(),
    )
    .await
    .map_err(internal)?;
    // The timeline: the transactions the viewer sees, their titles, the
    // authors' handles and images.
    let scope = crate::harbormaster::Scope::new(state, viewer);
    let object = phab_core::Phid::new(&uri.phid);
    let all = phab_app_harbormaster::web::transactions(
        state.database(),
        TransactionTable::RepositoryUri,
        &object,
    )
    .await?;
    let transactions = rule_page::visible_transactions(state, &scope, &all).await?;
    let groups = rule_page::group_shown(&transactions, rule_page::should_hide, |transaction| {
        Ok(("fa-pencil", None, uri_title(transaction, &object)?))
    })?;
    let mut authors: Vec<phab_core::Phid> = Vec::new();
    for item in groups.iter().flatten() {
        if !authors.contains(&item.transaction.author_phid) {
            authors.push(item.transaction.author_phid.clone());
        }
    }
    let handles = crate::page_handles::PageHandles::load(state, viewer, &authors).await?;
    let images = rule_page::author_images(state, &authors).await?;
    let chrome = Chrome::load(state, viewer, headers).await?;

    let mut resources = Resources::new(0);
    // `loadDiffusionContext()`.
    resources.require("diffusion-repository-css");
    // `newCurtainView()`'s action list, as the controller builds it first.
    let action_list_id = resources.unique_id();
    let status = |resources: &mut Resources,
                  (icon, color, label, note): (&str, &str, &str, &str)| {
        status_list(
            resources,
            &[StatusItem {
                icon: Some((format!("{icon} {color}"), None)),
                target: format!("<strong>{}</strong>", escape(label)),
                note: Some(escape(note)),
                highlighted: false,
            }],
        )
    };
    let text = escape(text);
    let mut details = ObjectBox::new();
    details.header = Some(Header::new("Details"));
    details.background = Some("phui-box-blue-property".to_owned());
    details.children = Box::new(move |resources: &mut Resources| {
        // The list requires its stylesheet before its values render.
        resources.require("phui-property-list-view-css");
        let io = status(resources, io);
        let display = status(resources, shown);
        views::property_list(
            resources,
            &[("URI", text.clone()), ("I/O", io), ("Display", display)],
        )
    });
    let mut main = details.render(&mut resources);
    let events = rule_page::build_events(&mut resources, &handles, &groups, &images)?;
    main.push_str(&timeline::render(
        &mut resources,
        &chrome,
        &events,
        &serde_json::json!([]),
        true,
    ));
    let id = uri.id;
    let base = repository.uri();
    let (disable_name, disable_icon) = if uri.disabled {
        ("Enable URI", "fa-check")
    } else {
        ("Disable URI", "fa-ban")
    };
    let actions = vec![
        Action {
            icon: Some("fa-pencil".to_owned()),
            disabled: !can_edit,
            workflow: !can_edit,
            ..Action::link("Edit URI", format!("{base}uri/edit/{id}/"))
        },
        Action {
            icon: Some(disable_icon.to_owned()),
            disabled: !can_edit,
            workflow: true,
            ..Action::link(disable_name, format!("{base}uri/disable/{id}/"))
        },
    ];
    let files = crate::object_curtain::ref_list(&mut resources, "");
    let side = views::curtain(
        &mut resources,
        &action_list_id,
        &actions,
        &[("Referenced Files".to_owned(), files)],
    );
    let (status_icon, status_color, status_name) = if uri.disabled {
        ("fa-ban", "dark", "Disabled")
    } else {
        ("fa-check", "bluegrey", "Active")
    };
    let header = Header {
        icon: Some("fa-pencil".to_owned()),
        action_list_id: Some(action_list_id),
        status: Some(Tag {
            name: status_name.to_owned(),
            icon: Some(status_icon.to_owned()),
            color: Some(status_color.to_owned()),
            ..Tag::default()
        }),
        ..Header::new(format!("{}: URI {id}", repository.display_name()))
    }
    .render(&mut resources);
    let body = views::two_column(&mut resources, &[], &main, &side, &header);
    let diffusion = &super::search::DIFFUSION;
    let page = Page {
        title: format!("URI \u{b7} {}", repository.display_name()),
        application: diffusion,
        crumb_actions: Vec::new(),
        crumbs: vec![
            Crumb {
                name: diffusion.name.to_owned(),
                href: Some("/diffusion/".to_owned()),
                icon: Some(diffusion.icon.to_owned()),
            },
            Crumb {
                name: repository.display_name(),
                href: Some(base.clone()),
                icon: None,
            },
            Crumb {
                name: "Manage".to_owned(),
                href: Some(format!("{base}manage/")),
                icon: None,
            },
            Crumb {
                name: "URIs".to_owned(),
                href: Some(format!("{base}manage/uris/")),
                icon: None,
            },
            Crumb {
                name: format!("URI {id}"),
                href: None,
                icon: None,
            },
        ],
        crumbs_border: true,
        nav: None,
        application_menu: Vec::new(),
        classes: Vec::new(),
    };
    let html = chrome.render(&mut resources, state.config(), &page, &body, headers)?;
    Ok(crate::phui::page::html_response(
        state.config(),
        headers,
        state.now(),
        html,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quotes_arguments_like_csprintf() {
        assert_eq!(
            readable_argument("https://example.com/a.git"),
            "https://example.com/a.git"
        );
        assert_eq!(
            readable_argument("ssh://git@example.com:22/a b"),
            "'ssh://git@example.com:22/a b'"
        );
        assert_eq!(readable_argument("it's"), "'it'\\''s'");
    }
}
