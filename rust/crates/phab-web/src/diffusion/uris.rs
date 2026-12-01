//! The pages of a repository's URIs: the clone dialog (`clone/`,
//! `DiffusionCloneController`) and a URI (`uri/view/<id>/`,
//! `DiffusionRepositoryURIViewController`), from the URIs as
//! `PhabricatorRepository::getURIs()` attaches them
//! ([`phab_app_diffusion::uri_edit::attached_uris()`]).
//!
//! Left to PHP (`421`): repositories with builtin URIs in use (their URIs
//! come from the `diffusion.ssh-*` options and the base URI), URIs
//! `PhutilURI` may read differently, URIs with transactions (the URI
//! page's timeline) or a credential (Passphrase isn't ported), and the
//! read I/O PHP can't place on a URI which is not builtin.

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
    uri_edit::attached_uris(
        state.database(),
        state.config(),
        context.repository.phid.as_str(),
    )
    .await
    .map_err(method_error)
}

/// `getDisplayURI()`.
fn display_uri(uri: &AttachedUri) -> Result<&(String, String), PageError> {
    uri.display_uri
        .as_ref()
        .ok_or(PageError::Fallback("URIs PhutilURI may read differently"))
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
        let display = uri.effective_display().ok_or(PageError::Fallback(
            "a read I/O on a URI which is not builtin",
        ))?;
        if display == "never" {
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

/// `getIOTypeMap()`'s icon, color, label and note.
fn io_spec(io: &str) -> (&'static str, &'static str, &'static str, &'static str) {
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
        "read" => (
            "fa-folder",
            "blue",
            "Read Only",
            "A read-only copy of the repository will be served from this URI.",
        ),
        _ => (
            "fa-folder-open",
            "blue",
            "Read/Write",
            "A read/write copy of the repository will be served from this URI.",
        ),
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

/// The credential property of a URI without a credential
/// (`DiffusionCommandEngine` of its protocol).
fn credential(protocol: &str) -> String {
    let supported = matches!(protocol, "ssh" | "svn+ssh" | "http" | "https" | "svn");
    let optional = !matches!(protocol, "ssh" | "svn+ssh");
    if !supported {
        status(
            "fa-circle-o",
            "grey",
            "Not Supported",
            "This protocol does not support authentication.",
        )
    } else if optional {
        status(
            "fa-circle-o",
            "green",
            "No Credential",
            "Configured for anonymous access.",
        )
    } else {
        status(
            "fa-times",
            "red",
            "Required",
            "Credential required but not configured.",
        )
    }
}

/// `GET <repository>/uri/view/<id>/`.
pub(crate) async fn view<S: WebState>(
    state: &S,
    viewer: &WebUser,
    context: Context,
    id: i64,
) -> Result<Response, PageError> {
    let uris = uris(state, &context).await?;
    let uri = uris
        .iter()
        .find(|uri| uri.id == id)
        .ok_or(PageError::NotFound)?;
    if uri.credential.is_some() {
        return Err(PageError::Fallback("URIs with a credential"));
    }
    if has_transactions(state, &uri.phid).await? {
        return Err(PageError::Fallback("URIs with transactions"));
    }
    let (text, protocol) = display_uri(uri)?;
    let display = uri.effective_display().ok_or(PageError::Fallback(
        "a read I/O on a URI which is not builtin",
    ))?;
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
        Property::html("Credential", credential(protocol)),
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
            system::Link::new("Set Credential", format!("{base}uri/credential/{id}/edit/"))
                .icon("fa-key")
                .inactive(!can_edit),
        )
        .side(
            system::Link::new(
                "Remove Credential",
                format!("{base}uri/credential/{id}/remove/"),
            )
            .icon("fa-times")
            .inactive(true),
        )
        .side(
            system::Link::new(disable_name, format!("{base}uri/disable/{id}/"))
                .icon(disable_icon)
                .inactive(!can_edit),
        );
    let current = context.current.parse().unwrap_or_default();
    Ok(page.build(state, viewer, &current).into_response())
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
