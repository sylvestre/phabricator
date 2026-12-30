//! `/F<id>[$<lines>]` and `/file/view/<id>/[<engine>/][$<lines>]` in the
//! Phabricator style: `PhabricatorFileViewController` as
//! PHP renders it, in its order. The file's content is the view of
//! `PhabricatorFileDocumentRenderingEngine::newDocumentView()` the engine
//! key selects (the first one otherwise), its lines highlighted, with the
//! "View Options" of every document engine which can render the file
//! (`PhabricatorDocumentEngine::getEnginesForRef()`); then the "File
//! Metadata" box with its "Details" and "Attached" tabs, the empty timeline
//! and the comment form ([`crate::phui::comment`]), the curtain (the file's
//! actions, then subscriptions, mute and flag, and the "Size",
//! "Dimensions", "Referenced Files" and "Subscribers" panels, after the
//! author's) and the header. The author can edit the file, and changes its
//! subscribers from the comment form.
//!
//! Left to PHP (`421`), on top of what the chrome can't draw
//! ([`crate::phui::page::Chrome`]) and what [`ObjectCurtain`] doesn't draw:
//! query strings, authors Rust can't show, temporary and partial files,
//! files attached to objects other than revisions and build logs, file
//! transactions other than the edit form's (name, alternate text, view
//! policy, subscribers), view policy changes Rust can't name, chunked files and storage Rust doesn't read, view
//! policies other than global ones, MIME types with capitals, PDFs (the PDF
//! engine renders a `PhabricatorFileLinkView`) and text other engines than
//! the source engine show first (JSON, Remarkup); notebooks render later,
//! from the Jupyter engine's Ajax answer ([`super::document`]). The
//! source engine highlights text with Pygments, as PHP does
//! ([`crate::syntax`]).

use std::collections::HashMap;

use axum::http::HeaderMap;
use axum::response::Response;
use phab_app_files::storage::{ENGINE_BLOB, ENGINE_CHUNKS, FORMAT_RAW, Storage};
use phab_app_files::{self as files, File};
use phab_core::{Phid, PhidType};
use serde_json::{Value, json};

use super::engines::{
    Engine, Kind, RenderingEngine, SNIPPET_LENGTH, Selection, SourceText, document_box,
    selected_engine,
};
use super::search::{ENGINE, FILES};
use super::{APPLICATION, load_visible};
use crate::diff_html::escape;
use crate::error::PageError;
use crate::harbormaster::{Scope, method_error};
use crate::herald::rule_page::{Piece, PieceTimeline};
use crate::hovercard::Handle;
use crate::object_curtain::{self, ObjectCurtain};
use crate::phui::Resources;
use crate::phui::comment::{self, CommentActions, CommentForm, tokenizer_action};
use crate::phui::layout::{self, Tab, Table};
use crate::phui::page::{self, Chrome, Page};
use crate::phui::views::{Action, Button, Crumb, Header, ObjectBox, Tag, property_list};
use crate::state::WebState;
use crate::viewer::WebUser;

/// `getTitle()` and `getIcon()` of the file's transactions Rust renders:
/// the name and the alternate text (`PhabricatorFileNameTransaction`,
/// `PhabricatorFileAltTextTransaction`), subscribers and the view policy
/// (`renderPolicyName()` of [`policy_names()`], custom policies linking
/// their dialog); the others, comments (refused by [`PieceTimeline`]) and
/// files made by the edit form go to PHP.
fn title(
    transaction: &phab_app_harbormaster::web::Transaction,
    policies: &HashMap<String, String>,
) -> Result<(&'static str, Option<&'static str>, Vec<Piece>), PageError> {
    if transaction.metadata_flag("core.create") {
        return Err(PageError::Fallback("files created by their edit form"));
    }
    // `renderValue()`.
    let value = |value: &Value| match value {
        Value::Null => Ok("<span class=\"phui-timeline-value\"></span>".to_owned()),
        Value::String(text) => Ok(format!(
            "<span class=\"phui-timeline-value\">{}</span>",
            escape(text)
        )),
        _ => Err(PageError::Fallback("an unusual file transaction")),
    };
    let nonempty = |value: &Value| value.as_str().is_some_and(|text| !text.is_empty());
    let (old, new) = (&transaction.old_value, &transaction.new_value);
    let text = match transaction.transaction_type.as_str() {
        "file:name" => format!(
            " updated the name for this file from \"{}\" to \"{}\".",
            value(old)?,
            value(new)?
        ),
        "file:alt" if !nonempty(old) => {
            format!(" set the alternate text for this file to {}.", value(new)?)
        }
        "file:alt" if !nonempty(new) => format!(
            " removed the alternate text for this file (was {}).",
            value(old)?
        ),
        "file:alt" => format!(
            " changed the alternate text for this file from {} to {}.",
            value(old)?,
            value(new)?
        ),
        "core:subscribers" => {
            let (icon, pieces) = crate::herald::rule_page::subscribers_title(transaction)?;
            return Ok((icon, None, pieces));
        }
        "core:view-policy" => {
            // `shouldHide()` hides a change from `null` (before the
            // creation flags), which [`never_hidden()`] can't.
            if old.is_null() {
                return Err(PageError::Fallback("view policy changes from no policy"));
            }
            let name = |value: &Value, mode: &str| match value.as_str() {
                Some(policy) if policy.starts_with("PHID-PLCY-") => Ok(format!(
                    "<a href=\"/transactions/{mode}/{}/\" data-sigil=\"workflow\">Custom \
                     Policy</a>",
                    escape(transaction.phid.as_str())
                )),
                Some(policy) => policies
                    .get(policy)
                    .cloned()
                    .ok_or(PageError::Fallback("view policies Rust can't describe")),
                None => Err(PageError::Fallback("an unusual file transaction")),
            };
            return Ok((
                "fa-lock",
                None,
                vec![
                    Piece::Link(transaction.author_phid.clone()),
                    Piece::Html(format!(
                        " changed the visibility from \"{}\" to \"{}\".",
                        name(old, "old")?,
                        name(new, "new")?
                    )),
                ],
            ));
        }
        _ => return Err(PageError::Fallback("a file transaction not ported")),
    };
    Ok((
        "fa-pencil",
        None,
        vec![
            Piece::Link(transaction.author_phid.clone()),
            Piece::Html(text),
        ],
    ))
}

/// The file's transactions aren't hidden: those `shouldHide()` hides are
/// the edit form's, which [`title()`] leaves to PHP.
fn never_hidden(_: &phab_app_harbormaster::web::Transaction) -> bool {
    false
}

/// `renderPolicyName()` in HTML of the view policies the file's
/// transactions name (`PhabricatorPolicyRef::newTransactionLink()`): a
/// global policy's name, a user's link (the handle's full name), a
/// project's link with " (Project)" when the viewer sees it. Custom
/// policies link to their transaction's dialog ([`title()`]); the
/// others (object policies, users who don't exist, projects the viewer
/// can't see) are left out, and their titles are PHP's.
async fn policy_names<S: WebState>(
    state: &S,
    viewer: &WebUser,
    transactions: &[phab_app_harbormaster::web::Transaction],
) -> Result<HashMap<String, String>, PageError> {
    let mut policies: Vec<&str> = transactions
        .iter()
        .filter(|transaction| transaction.transaction_type == "core:view-policy")
        .flat_map(|transaction| [&transaction.old_value, &transaction.new_value])
        .filter_map(Value::as_str)
        .filter(|policy| !policy.starts_with("PHID-PLCY-"))
        .collect();
    policies.sort_unstable();
    policies.dedup();
    let mut names = HashMap::new();
    for policy in policies {
        let name = if policy.starts_with("PHID-USER-") {
            phab_auth::user::load_users_by_phid(state.database(), &[Phid::new(policy)])
                .await?
                .pop()
                .map(|user| {
                    let full_name = if user.real_name.is_empty() {
                        user.user_name.clone()
                    } else {
                        format!("{} ({})", user.user_name, user.real_name)
                    };
                    format!(
                        "<a href=\"{}\">{}</a>",
                        escape(&format!("/p/{}/", user.user_name)),
                        escape(&full_name)
                    )
                })
        } else {
            crate::project_manage_page::policy_link(state, viewer, policy).await?
        };
        if let Some(name) = name {
            names.insert(policy.to_owned(), name);
        }
    }
    Ok(names)
}

/// `getPolicy(CAN_VIEW)` of a file, and the icon and short name the
/// header names (`PhabricatorPolicy::getShortName()`): the global
/// policies, custom policies and users (the handle's full name, as for
/// the files a drop or an upload gives its author's policy).
async fn view_policy<S: WebState>(state: &S, file: &File) -> Result<(String, String), PageError> {
    let config = state.config();
    let policy = if file.is_builtin() || file.metadata_truthy("profile") {
        if config.allow_public() {
            "public"
        } else {
            "users"
        }
    } else {
        file.view_policy.as_str()
    };
    let named = |icon: &str, name: &str| Ok((icon.to_owned(), name.to_owned()));
    match policy {
        "public" => named("fa-globe", "Public"),
        "users" => named("fa-users", "All Users"),
        "admin" => named("fa-eye", "Administrators"),
        "no-one" => named("fa-ban", "No One"),
        _ if policy.starts_with("PHID-PLCY-") => named("fa-certificate", "Custom Policy"),
        _ if policy.starts_with("PHID-USER-") => {
            let user = phab_auth::user::load_users_by_phid(state.database(), &[Phid::new(policy)])
                .await?
                .pop()
                .ok_or(PageError::Fallback("view policies Rust can't describe"))?;
            let name = if user.real_name.is_empty() {
                user.user_name
            } else {
                format!("{} ({})", user.user_name, user.real_name)
            };
            Ok(("fa-user".to_owned(), name))
        }
        _ => Err(PageError::Fallback("view policies Rust can't describe")),
    }
}

/// The "Dimensions" panel: `getImageWidth()` and `getImageHeight()`, as
/// stored, when either is set.
fn dimensions(file: &File) -> Result<Option<String>, PageError> {
    let side = |key: &str| match file.metadata_value(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::Number(number)) => number
            .as_u64()
            .map(Some)
            .ok_or(PageError::Fallback("image sizes Rust can't format")),
        Some(_) => Err(PageError::Fallback("image sizes Rust can't format")),
    };
    let (width, height) = (side("width")?, side("height")?);
    let truthy = |value: Option<u64>| value.is_some_and(|value| value != 0);
    if !truthy(width) && !truthy(height) {
        return Ok(None);
    }
    let (Some(width), Some(height)) = (width, height) else {
        return Err(PageError::Fallback("images with one dimension"));
    };
    Ok(Some(format!(
        "{}px \u{d7} {}px",
        files::group_thousands(width),
        files::group_thousands(height)
    )))
}

/// `PhabricatorTypeaheadTokenView::getWireFormat()` of a user's token.
fn user_token(user: &phab_auth::User) -> Value {
    crate::object_curtain::user_token(user)
}

/// A row of the "Attached" tab: the object's handle and the attachment's
/// mode.
struct Attachment {
    object: Phid,
    handle: Handle,
    mode: String,
}

/// `PhabricatorFileAttachmentQuery` of the file, newest first: the
/// attachments to objects the viewer can see. Objects other than
/// revisions go to PHP.
async fn load_attachments<S: WebState>(
    state: &S,
    viewer: &WebUser,
    file: &File,
) -> Result<Vec<Attachment>, PageError> {
    let database = state.database();
    let sql = format!(
        "SELECT objectPHID, attachmentMode FROM {} WHERE filePHID = ? ORDER BY id DESC",
        database.table("file", "file_attachment")
    );
    let rows: Vec<(Phid, String)> = phab_db::sqlx::query(&sql)
        .bind(file.phid.as_str())
        .fetch_all(database.pool())
        .await
        .map_err(phab_db::DbError::from)?
        .iter()
        .map(|row| {
            Ok((
                Phid::new(phab_db::rows::text(row, "objectPHID")?),
                phab_db::rows::text(row, "attachmentMode")?,
            ))
        })
        .collect::<Result<_, phab_db::DbError>>()?;
    // Revisions, diffs (raw changeset files), repositories (raw diffs of
    // commits), and the build logs archived into files.
    if rows.iter().any(|(object, _)| {
        !matches!(
            object.phid_type(),
            PhidType::REVISION | PhidType::DIFF | PhidType::REPOSITORY
        ) && object.as_str().get(5..9) != Some("HMCL")
    }) {
        return Err(PageError::Fallback(
            "files attached to objects other than revisions, diffs, repositories and build logs",
        ));
    }
    let objects: Vec<Phid> = rows.iter().map(|(object, _)| object.clone()).collect();
    let scope = Scope::new(state, viewer);
    let handles = crate::harbormaster::load_handles(state, &scope, &objects).await?;
    Ok(rows
        .into_iter()
        .filter_map(|(object, mode)| {
            let handle = handles.get(&object)?;
            // Objects the viewer can't see are left out.
            let uri = handle.uri.clone()?;
            Some(Attachment {
                handle: Handle {
                    phid: object.clone(),
                    name: handle.full_name.clone(),
                    uri,
                    closed: handle.closed,
                    is_user: false,
                    availability: crate::hovercard::Availability::Full,
                },
                object,
                mode,
            })
        })
        .collect())
}

/// `newAttachmentsView()`.
fn attachments_table(resources: &mut Resources, file: &File, attachments: &[Attachment]) -> String {
    let mut rows = Vec::new();
    for attachment in attachments {
        let mode = match attachment.mode.as_str() {
            "attach" => "Attached".to_owned(),
            "reference" => "Referenced".to_owned(),
            other => format!("Unknown (\"{other}\")"),
        };
        let mut detach = Button {
            text: Some("Detach File".to_owned()),
            color: Some("grey"),
            size: Some("small"),
            icon_last: true,
            disabled: attachment.mode != "attach",
            ..Button::link(format!(
                "/file/ui/detach/{}/{}/",
                attachment.object, file.phid
            ))
        };
        detach.view.workflow = true;
        rows.push(vec![
            Some(crate::hovercard::handle_link(
                resources,
                &attachment.handle,
                false,
            )),
            Some(escape(&mode)),
            Some(detach.render(resources)),
        ]);
    }
    Table {
        headers: vec!["Attached To".to_owned(), "Mode".to_owned(), String::new()],
        column_classes: vec!["pri wide", "", ""],
        rows,
        zebra: true,
        ..Table::default()
    }
    .render(resources)
}

/// The "Chunks" tab: the counts, then each chunk's offsets and whether
/// it is complete.
fn chunks_view(resources: &mut Resources, chunks: &[(i64, i64, bool)]) -> String {
    let rows = chunks
        .iter()
        .map(|(start, end, complete)| {
            vec![
                Some(start.to_string()),
                Some(end.to_string()),
                Some(if *complete { "Yes" } else { "No" }.to_owned()),
            ]
        })
        .collect();
    let table = Table {
        headers: vec!["Offset".to_owned(), "End".to_owned(), "Complete".to_owned()],
        column_classes: vec!["", "", "wide"],
        rows,
        zebra: true,
        ..Table::default()
    }
    .render(resources);
    let completed = chunks.iter().filter(|(_, _, complete)| *complete).count();
    crate::phui::views::property_list_with_raw(
        resources,
        &[
            ("Total Chunks", chunks.len().to_string()),
            ("Completed Chunks", completed.to_string()),
        ],
        &table,
    )
}

/// The events of a file's timeline as `/transactions/showolder/` answers
/// them: the page the cursor names, with the link to the next one, which
/// keeps the request's quote target. Files which don't load, the viewer
/// can't see, or the file page leaves to PHP (deleted, temporary or
/// partial) are PHP's.
pub(crate) async fn older_events<S: WebState>(
    state: &S,
    viewer: &WebUser,
    headers: &HeaderMap,
    (phid, cursor, quote): (
        &Phid,
        Option<crate::herald::rule_page::TimelineCursor>,
        (Option<&str>, Option<&str>),
    ),
    resources: &mut Resources,
) -> Result<String, PageError> {
    viewer.require_application(state, APPLICATION).await?;
    let database = state.database();
    let details = files::details(database, std::slice::from_ref(phid))
        .await?
        .remove(phid)
        .ok_or(PageError::Fallback("objects which don't load"))?;
    if details.is_deleted {
        return Err(PageError::Fallback("objects which don't load"));
    }
    let file = load_visible(state, viewer, phid)
        .await
        .map_err(|error| match error {
            PageError::Internal(error) => PageError::Internal(error),
            _ => PageError::Fallback("objects which don't load"),
        })?;
    if file.is_partial {
        return Err(PageError::Fallback("partial files"));
    }
    let transactions = phab_app_harbormaster::web::transactions(
        database,
        phab_app_harbormaster::web::TransactionTable::File,
        phid,
    )
    .await?;
    let scope = Scope::new(state, viewer);
    let policies = policy_names(state, viewer, &transactions).await?;
    let timeline = PieceTimeline::load_page(
        state,
        (&scope, viewer),
        (&transactions, cursor),
        never_hidden,
        |transaction| title(transaction, &policies),
    )
    .await?;
    let chrome = Chrome::load(state, viewer, headers).await?;
    timeline.render_older(resources, &chrome, phid, quote)
}

/// `GET /F<id>` in the Phabricator style.
#[expect(
    clippy::too_many_lines,
    reason = "PHP renders it in one method, whose order the IDs and metadata follow"
)]
pub(crate) async fn render<S: WebState>(
    state: &S,
    viewer: &WebUser,
    headers: &HeaderMap,
    id: i64,
    query: Option<&str>,
    selection: Selection<'_>,
) -> Result<Response, PageError> {
    // The controller reads no parameter.
    page::ignored_parameters(query, "query parameters")?;
    viewer.require_application(state, APPLICATION).await?;
    let database = state.database();
    let config = state.config();
    let phid = files::load_by_ids(database, &[id])
        .await?
        .into_iter()
        .next()
        .ok_or(PageError::NotFound)?
        .phid;
    let details = files::details(database, std::slice::from_ref(&phid))
        .await?
        .remove(&phid)
        .ok_or(PageError::NotFound)?;
    if details.is_deleted {
        return Err(PageError::NotFound);
    }
    let file = load_visible(state, viewer, &phid).await?;
    if file.is_partial {
        return Err(PageError::Fallback("partial files"));
    }
    let transactions = phab_app_harbormaster::web::transactions(
        database,
        phab_app_harbormaster::web::TransactionTable::File,
        &phid,
    )
    .await?;
    let scope = Scope::new(state, viewer);
    let policies = policy_names(state, viewer, &transactions).await?;
    let timeline = PieceTimeline::load_page(
        state,
        (&scope, viewer),
        (&transactions, None),
        never_hidden,
        |transaction| title(transaction, &policies),
    )
    .await?;
    let attachments = load_attachments(state, viewer, &file).await?;
    let storage = Storage::load(database, phid.as_str())
        .await
        .map_err(method_error)?
        .ok_or(PageError::NotFound)?;
    // Raw data in MySQL, whole or in chunks (past the MySQL engine's size
    // limit).
    if !matches!(storage.engine.as_str(), ENGINE_BLOB | ENGINE_CHUNKS)
        || storage.format != FORMAT_RAW
    {
        return Err(PageError::Fallback("storage Rust doesn't describe"));
    }
    if storage.engine == ENGINE_CHUNKS && file.byte_size > MAX_CHUNKED_BYTES {
        return Err(PageError::Fallback("large chunked files"));
    }
    let data = storage.load_data(database).await.map_err(method_error)?;
    // The "Chunks" tab of a chunked file.
    let chunks = if storage.engine == ENGINE_CHUNKS {
        Some(files::chunks(database, &storage.handle).await?)
    } else {
        None
    };

    let kind = Kind::of(&file, config, &data[..data.len().min(SNIPPET_LENGTH)])?;
    // The source engine highlights text with Pygments, when it shows; the
    // JSON engine formats the document and the Remarkup engine renders it
    // when they show and the file isn't too large for them (else their
    // message, drawn without the text).
    let engine = selected_engine(&kind, selection.engine)?;
    let source = match engine {
        Engine::Source => {
            let (name, config, data) = (file.name.clone(), config.clone(), data.clone());
            Some(
                tokio::task::spawn_blocking(move || SourceText::new(&name, &data, &config, None))
                    .await
                    .map_err(|error| PageError::Internal(Box::new(error)))??,
            )
        }
        Engine::Json if engine.can_render_complete(&kind) => {
            // `loadTextData()`, without an encoding setting.
            let (text, message) = super::engines::text_data(&data, None)?;
            let config = config.clone();
            Some(
                tokio::task::spawn_blocking(move || SourceText::json(&text, &config))
                    .await
                    .map_err(|error| PageError::Internal(Box::new(error)))??
                    .with_encoding(message.as_deref()),
            )
        }
        Engine::Remarkup if engine.can_render_complete(&kind) => {
            // `phutil_utf8ize()` replaces what isn't UTF-8.
            let text = std::str::from_utf8(&data)
                .map_err(|_| PageError::Fallback("text which is not UTF-8"))?;
            let html = crate::remarkup::render_phui_views(state, &viewer.user.viewer(), &[text])
                .await?
                .pop()
                .unwrap_or_default();
            Some(SourceText::remarkup(html))
        }
        _ => None,
    };
    let policy = view_policy(state, &file).await?;
    let dimensions = dimensions(&file)?;
    // `hasAutomaticCapability()` and `isAutomaticallySubscribed()`: the
    // author.
    let can_edit = !viewer.is_anonymous() && file.author_phid.as_ref() == Some(&viewer.user.phid);
    // A logged-out visitor gets the "Log In to Comment" button when they
    // may see the edit form, nothing after a terminated timeline when not.
    let logged_out_form = if viewer.is_anonymous() {
        Some(crate::web_edit::logged_out_sees_edit_form(state, "files.file").await?)
    } else {
        None
    };
    let author = match &file.author_phid {
        Some(author) => object_curtain::load_user_refs(state, viewer, std::slice::from_ref(author))
            .await?
            .pop(),
        None => None,
    };
    let curtain = ObjectCurtain::load(state, viewer, &phid, can_edit).await?;
    let draft = comment::load_draft(
        state,
        ("file", "file_transaction"),
        &phid,
        &viewer.user.phid,
    )
    .await?;
    let chunk_threshold = files::storage::Engines::from_config(config)
        .map_err(|_| PageError::Fallback("file storage Rust can't describe"))?
        .chunk_threshold();
    let chrome = Chrome::load(state, viewer, headers).await?;

    let mut resources = Resources::new(0);
    // `newCurtainView()` gives the action list its ID, and
    // `setTransactionTimeline()` the comment its own.
    let action_list_id = resources.unique_id();
    let comment_id = resources.unique_id();
    let (engine_uri, view_uri) = RenderingEngine::file_uris(&file);
    let rendering = RenderingEngine {
        engine_uri: &engine_uri,
        view_uri: &view_uri,
        blame_uri: None,
        blame: true,
        encode: None,
        highlight: None,
        symbols: json!([]),
    };
    let document_box = document_box(
        &mut resources,
        (&file, config, &data),
        &kind,
        (source.as_ref(), &rendering),
        selection,
    )?;

    // `PHUITwoColumnView`: the main column, the curtain, then the header.
    let mut main = document_box.render(&mut resources);
    let mut properties: Vec<(&str, String)> = super::properties(&file, config, &details, &storage)
        .into_iter()
        .map(|property| {
            // `phabricator_datetime()` in the viewer's zone and the time
            // left (`phutil_format_relative_time_detailed()`).
            let value = match details.ttl {
                Some(ttl) if property.name == "Expires" => format!(
                    "{} ({})",
                    chrome.datetime(ttl),
                    crate::system::relative_time_detailed(ttl - state.now())
                ),
                _ => property.value,
            };
            (property.name, escape(&value))
        })
        .collect();
    let mut metadata_box = ObjectBox::new();
    metadata_box.header_text = Some("File Metadata".to_owned());
    metadata_box.background = Some("phui-box-blue-property".to_owned());
    let (file_ref, attachments_ref) = (&file, &attachments);
    metadata_box.children = Box::new(move |resources: &mut Resources| {
        let properties = std::mem::take(&mut properties);
        let mut tabs = vec![
            Tab {
                key: "details".to_owned(),
                name: "Details".to_owned(),
                content: Box::new(move |resources: &mut Resources| {
                    property_list(resources, &properties)
                }),
                color: None,
            },
            Tab {
                key: "attached".to_owned(),
                name: "Attached".to_owned(),
                content: Box::new(move |resources: &mut Resources| {
                    attachments_table(resources, file_ref, attachments_ref)
                }),
                color: None,
            },
        ];
        if let Some(chunks) = chunks {
            tabs.push(Tab {
                key: "chunks".to_owned(),
                name: "Chunks".to_owned(),
                content: Box::new(move |resources: &mut Resources| chunks_view(resources, &chunks)),
                color: None,
            });
        }
        layout::tab_group(resources, tabs, "details", false)
    });
    main.push_str(&metadata_box.render(&mut resources));
    // A logged-out visitor who can't see the comment form: no form, and a
    // timeline which terminates; otherwise the form's quote target.
    main.push_str(&if logged_out_form == Some(false) {
        timeline.render_terminated(&mut resources, &chrome, &phid, true)
    } else {
        timeline.render_quoted(
            &mut resources,
            &chrome,
            &phid,
            (&comment_id, &file.monogram()),
        )
    }?);
    // `renderCommentPanel()`: the author changes the subscribers; the
    // actions render with the form.
    let comment_actions = can_edit.then(|| {
        let values: Vec<(String, Value)> = curtain
            .subscriber_users()
            .into_iter()
            .map(|user| (user.phid.as_str().to_owned(), user_token(user)))
            .collect();
        vec![(
            "subscriberPHIDs".to_owned(),
            tokenizer_action(
                &mut resources,
                "subscriberPHIDs",
                "Change Subscribers",
                "PhabricatorMetaMTAMailableDatasource",
                "Type a user, project, package, or mailing list name...",
                None,
                &values,
            ),
        )]
    });
    let view_data = json!([]);
    if let Some(visible) = logged_out_form {
        if visible {
            // The file controller sets no request URI.
            main.push_str(&comment::login_to_comment(&mut resources, ""));
        }
    } else {
        main.push_str(&comment::render(
            &mut resources,
            &CommentForm {
                object_phid: &phid,
                action_uri: format!("/file/edit/{id}/comment/"),
                comment_id: &comment_id,
                csrf: &viewer.csrf_token,
                viewer_image: chrome.profile_image(),
                draft: &draft,
                chunk_threshold,
                submit: "Submit",
                actions: comment_actions.map(|actions| CommentActions {
                    actions,
                    groups: &[],
                    view_data: &view_data,
                    warning: None,
                }),
            },
        ));
    }

    // `buildCurtainView()`, then the actions of the event listeners.
    let mut actions = vec![if file.is_viewable_in_browser(config) {
        Action {
            icon: Some("fa-file-o".to_owned()),
            ..Action::link("View File", file.view_uri(config))
        }
    } else {
        Action {
            icon: Some("fa-download".to_owned()),
            sigils: vec!["download"],
            ..Action::link("Download File", file.download_uri(config))
        }
    }];
    actions.push(Action {
        icon: Some("fa-pencil".to_owned()),
        disabled: !can_edit,
        workflow: !can_edit,
        ..Action::link("Edit File", format!("/file/edit/{id}/"))
    });
    actions.push(Action {
        icon: Some("fa-times".to_owned()),
        disabled: !can_edit,
        workflow: true,
        ..Action::link("Delete File", format!("/file/delete/{id}/"))
    });
    actions.push(Action {
        icon: Some("fa-crop".to_owned()),
        ..Action::link("View Transforms", format!("/file/transforms/{id}/"))
    });
    actions.extend(curtain.actions());
    let mut panels = Vec::new();
    if let Some(author) = &author {
        let epoch = chrome.dual_datetime(&mut resources, details.date_created);
        let author_ref = object_curtain::user_ref(
            &mut resources,
            author,
            author.handle.phid == viewer.user.phid,
            Some(&epoch),
        );
        panels.push((
            "Authored By".to_owned(),
            object_curtain::ref_list(&mut resources, &author_ref),
        ));
    }
    panels.push((
        "Size".to_owned(),
        escape(&files::format_bytes(file.byte_size)),
    ));
    if let Some(dimensions) = dimensions {
        panels.push(("Dimensions".to_owned(), escape(&dimensions)));
    }
    let side = curtain.render(&mut resources, &action_list_id, &actions, panels);
    let header = Header {
        icon: Some("fa-file-o".to_owned()),
        action_list_id: Some(action_list_id),
        policy: Some((phid.as_str().to_owned(), policy.0, policy.1)),
        // `addTag()` of a file with a TTL.
        tags: details
            .ttl
            .map(|_| Tag {
                name: "Temporary".to_owned(),
                color: Some("yellow".to_owned()),
                ..Tag::default()
            })
            .into_iter()
            .collect(),
        ..Header::new(file.name.clone())
    }
    .render(&mut resources);
    let body = crate::phui::views::two_column(&mut resources, &[], &main, &side, &header);
    let monogram = file.monogram();
    let page = Page {
        title: file.name.clone(),
        application: &FILES,
        crumb_actions: Vec::new(),
        crumbs: vec![
            Crumb {
                name: FILES.name.to_owned(),
                href: Some("/file/".to_owned()),
                icon: Some(FILES.icon.to_owned()),
            },
            Crumb {
                name: monogram.clone(),
                href: Some(format!("/{monogram}")),
                icon: None,
            },
        ],
        crumbs_border: true,
        nav: None,
        application_menu: ENGINE.navigation_for(viewer, None),
        classes: Vec::new(),
    };
    let html = chrome.render(&mut resources, config, &page, &body, headers)?;
    Ok(page::html_response(config, headers, state.now(), html))
}

/// Chunked files Rust reads whole for their page and documents: larger
/// ones go to PHP, whose `memory_limit` bounds each request, rather than
/// into the shared process's memory.
pub(crate) const MAX_CHUNKED_BYTES: u64 = 16 * 1024 * 1024;
