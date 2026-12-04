//! `/F<id>` and `/file/view/<id>/` in the Phabricator style:
//! `PhabricatorFileViewController` as
//! PHP renders it, in its order. The file's content is the first view of
//! `PhabricatorFileDocumentRenderingEngine::newDocumentView()`, with the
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
//! files attached to objects other than revisions, files with
//! transactions, chunked files and storage Rust doesn't read, view
//! policies other than global ones, MIME types with capitals, text (the
//! source engine highlights with Pygments), and PDFs (the PDF engine
//! renders a `PhabricatorFileLinkView`).

use axum::http::HeaderMap;
use axum::response::Response;
use phab_app_files::storage::{ENGINE_BLOB, FORMAT_RAW, Storage};
use phab_app_files::{self as files, File};
use phab_core::{Config, Phid, PhidType};
use serde_json::{Value, json};

use super::search::{ENGINE, FILES};
use super::{APPLICATION, load_visible};
use crate::diff_html::escape;
use crate::error::PageError;
use crate::harbormaster::{Scope, method_error};
use crate::hovercard::Handle;
use crate::object_curtain::{self, ObjectCurtain};
use crate::phui::comment::{self, CommentActions, CommentForm, tokenizer_action};
use crate::phui::layout::{self, Tab, Table};
use crate::phui::page::{self, Chrome, Page};
use crate::phui::views::{Action, Button, Crumb, Header, Icon, ObjectBox, property_list};
use crate::phui::{Attrs, Resources, div, phutil_tag, timeline};
use crate::state::WebState;
use crate::viewer::WebUser;

/// `PhabricatorDocumentRef::getSnippet()`: how much of the file tells
/// whether it is text.
const SNIPPET_LENGTH: usize = 1024 * 1024;

/// The document engines which can render files that aren't text, in the
/// order `getAllEngines()` loads them (the class map's, depth first).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Engine {
    Audio,
    Hexdump,
    Image,
    Pdf,
    Video,
    Void,
}

const ENGINES: [Engine; 6] = [
    Engine::Audio,
    Engine::Hexdump,
    Engine::Image,
    Engine::Pdf,
    Engine::Video,
    Engine::Void,
];

impl Engine {
    /// `getDocumentEngineKey()`.
    fn key(self) -> &'static str {
        match self {
            Self::Audio => "audio",
            Self::Hexdump => "hexdump",
            Self::Image => "image",
            Self::Pdf => "pdf",
            Self::Video => "video",
            Self::Void => "void",
        }
    }

    /// `getViewAsLabel()`: the void engine isn't offered.
    fn label(self) -> Option<&'static str> {
        Some(match self {
            Self::Audio => "View as Audio",
            Self::Hexdump => "View as Hexdump",
            Self::Image => "View as Image",
            Self::Pdf => "View as PDF",
            Self::Video => "View as Video",
            Self::Void => return None,
        })
    }

    /// `getDocumentIconIcon()`.
    fn icon(self) -> &'static str {
        match self {
            Self::Audio => "fa-file-sound-o",
            Self::Hexdump => "fa-microchip",
            Self::Image => "fa-file-image-o",
            Self::Pdf => "fa-file-pdf-o",
            Self::Video => "fa-film",
            Self::Void => "fa-file",
        }
    }

    /// `getByteLengthLimit()`.
    fn byte_limit(self) -> Option<u64> {
        match self {
            Self::Audio | Self::Video | Self::Void => None,
            Self::Hexdump => Some(1024 * 1024),
            Self::Image => Some(1024 * 1024 * 64),
            Self::Pdf => Some(1024 * 1024 * 8),
        }
    }

    /// `getContentScore()`.
    fn content_score(self) -> i64 {
        match self {
            Self::Hexdump => 500,
            Self::Void => 1000,
            Self::Video => 2500,
            Self::Audio | Self::Image | Self::Pdf => 2000,
        }
    }

    /// `canRenderDocumentType()` of a file which isn't text.
    fn can_render(self, kind: &Kind) -> bool {
        match self {
            Self::Audio => kind.audio,
            Self::Hexdump | Self::Void => true,
            Self::Image => kind.image,
            // Mozilla's PDF engine takes the base class's check: a
            // viewable MIME type.
            Self::Pdf => kind.viewable,
            Self::Video => kind.video,
        }
    }

    /// `canRenderCompleteDocument()`.
    fn can_render_complete(self, kind: &Kind) -> bool {
        self.byte_limit()
            .is_none_or(|limit| kind.byte_size <= limit)
    }

    /// `canRenderPartialDocument()`.
    fn can_render_partial(self) -> bool {
        self == Self::Hexdump
    }

    /// `newSortVector()`: engines which render the whole file first, then
    /// by content score.
    fn sort_vector(self, kind: &Kind) -> (u8, i64) {
        let limit_score = if self.can_render_complete(kind) {
            0
        } else if self.can_render_partial() {
            1
        } else {
            2
        };
        (limit_score, -self.content_score())
    }

    /// `getViewAsIconIcon()`.
    fn view_icon(self, kind: &Kind) -> &'static str {
        if !self.can_render_complete(kind) && !self.can_render_partial() {
            "fa-times"
        } else {
            self.icon()
        }
    }
}

/// What the engines ask of a file which isn't text.
#[derive(Debug, Clone, Copy, Default)]
#[expect(clippy::struct_excessive_bools, reason = "the file's kinds")]
struct Kind {
    /// `hasAnyMimeType()` of the viewable types.
    viewable: bool,
    image: bool,
    audio: bool,
    video: bool,
    byte_size: u64,
}

impl Kind {
    /// The file's kinds. Its MIME type must be lowercase: PHP's document
    /// refs lowercase it, the file's own checks don't.
    fn of(file: &File, config: &Config) -> Result<Self, PageError> {
        if file.mime_type.chars().any(char::is_uppercase) {
            return Err(PageError::Fallback("MIME types with capitals"));
        }
        Ok(Self {
            viewable: file.is_viewable_in_browser(config),
            image: file.is_viewable_image(config),
            audio: file.is_audio(config),
            video: file.is_video(config),
            byte_size: file.byte_size,
        })
    }
}

/// `getEnginesForRef()` of a file which isn't text: the engines which can
/// render it, sorted (stably) by their vectors.
fn engines_for(kind: &Kind) -> Vec<Engine> {
    let mut engines: Vec<Engine> = ENGINES
        .into_iter()
        .filter(|engine| engine.can_render(kind))
        .collect();
    engines.sort_by_key(|engine| engine.sort_vector(kind));
    engines
}

/// `newDocument()` of the engine shown first, for the engines Rust
/// renders: the image, audio, video and void engines (the hexdump engine
/// never comes first, after the void one).
fn document(
    engine: Engine,
    kind: &Kind,
    file: &File,
    config: &Config,
) -> Result<String, PageError> {
    if !engine.can_render_complete(kind) && !engine.can_render_partial() {
        return Ok(format!(
            "<div class=\"document-engine-error\">{}</div>",
            escape(&format!(
                "This document is too large to be rendered inline. (The document is {} \
                 bytes, the limit for this engine is {} bytes.)",
                files::group_thousands(file.byte_size),
                files::group_thousands(engine.byte_limit().unwrap_or_default())
            ))
        ));
    }
    let source = file.view_uri(config);
    let media = |tag: &str| {
        let source = phutil_tag(
            "source",
            &Attrs::new()
                .with("src", source.as_str())
                .with("type", file.mime_type.as_str()),
            None,
        );
        let media = phutil_tag(
            tag,
            &Attrs::new().with("controls", "controls"),
            Some(&source),
        );
        div(&format!("document-engine-{tag}"), &media)
    };
    Ok(match engine {
        Engine::Image => {
            let image = phutil_tag(
                "img",
                &Attrs::new()
                    .with("alt", file.alt_text(config))
                    .with("src", source.as_str()),
                None,
            );
            let link = phutil_tag(
                "a",
                &Attrs::new()
                    .with("href", source.as_str())
                    .with("rel", "noreferrer"),
                Some(&image),
            );
            div("document-engine-image", &link)
        }
        Engine::Audio => media("audio"),
        Engine::Video => media("video"),
        Engine::Void => div(
            "document-engine-message",
            "No document engine can render the contents of this file.",
        ),
        Engine::Hexdump | Engine::Pdf => {
            return Err(PageError::Fallback("a document engine Rust doesn't run"));
        }
    })
}

/// `newDocumentView()`: the "View Options" and the first engine's
/// document, in a box whose header renders later.
fn document_box(
    resources: &mut Resources,
    file: &File,
    config: &Config,
    kind: &Kind,
) -> Result<ObjectBox<'static>, PageError> {
    let engines = engines_for(kind);
    let engine = *engines
        .first()
        .ok_or(PageError::Fallback("files no engine renders"))?;
    let mut views = Vec::new();
    for candidate in &engines {
        let Some(label) = candidate.label() else {
            continue;
        };
        let spinner = Icon::new("fa-gear").class("ph-spin").render(resources);
        let key = candidate.key();
        views.push(json!({
            "viewKey": key,
            "icon": candidate.view_icon(kind),
            "color": if candidate.can_render_complete(kind) { Value::Null } else { json!("grey") },
            "name": label,
            "engineURI": format!("/file/document/{key}/{}/", file.phid),
            "viewURI": format!("/file/view/{}/{key}/", file.id),
            "loadingMarkup": div("document-engine-loading", &format!("{spinner}Loading...")),
            "canEncode": false,
            "canHighlight": false,
            "canBlame": false,
        }));
    }
    let viewport_id = resources.unique_id();
    let control_id = resources.unique_id();
    let content = document(engine, kind, file, config)?;
    resources.init_behavior_with("document-engine", json!({ "controlID": control_id }));
    let viewport = phutil_tag(
        "div",
        &Attrs::new().with("id", &viewport_id),
        Some(&content),
    );
    let meta = json!({
        "viewportID": viewport_id,
        "viewKey": engine.key(),
        "views": views,
        "encode": {
            "icon": "fa-font",
            "name": "Change Text Encoding...",
            "uri": "/services/encoding/",
            "value": null,
        },
        "highlight": {
            "icon": "fa-lightbulb-o",
            "name": "Highlight As...",
            "uri": "/services/highlight/",
            "value": null,
        },
        "blame": {
            "icon": "fa-backward",
            "hide": "Hide Blame",
            "show": "Show Blame",
            "uri": null,
            "enabled": true,
            "value": null,
        },
        "coverage": {
            "labels": [{
                "C": "Covered",
                "U": "Not Covered",
                "N": "Not Executable",
                "X": "Not Reachable",
            }],
        },
    });
    let mut button = Button {
        tag: "a",
        text: Some("View Options".to_owned()),
        icon: Some(Icon::new("fa-file-image-o")),
        color: Some("grey"),
        dropdown: true,
        ..Button::default()
    };
    button.view.id = Some(control_id);
    button.view.metadata = Some(meta);
    button
        .view
        .sigils
        .push("document-engine-view-dropdown".to_owned());
    let mut document_box = ObjectBox::new();
    document_box.background = Some("phui-box-blue-property".to_owned());
    document_box.header = Some(Header {
        icon: Some(engine.icon().to_owned()),
        action_links: vec![button],
        ..Header::new(file.name.clone())
    });
    document_box.children = Box::new(move |_| viewport.clone());
    Ok(document_box)
}

/// `getPolicy(CAN_VIEW)` of a file, and the icon and short name of the
/// global policies the header names.
fn view_policy(file: &File, config: &Config) -> Result<(&'static str, &'static str), PageError> {
    let policy = if file.is_builtin() || file.metadata_truthy("profile") {
        if config.allow_public() {
            "public"
        } else {
            "users"
        }
    } else {
        file.view_policy.as_str()
    };
    Ok(match policy {
        "public" => ("fa-globe", "Public"),
        "users" => ("fa-users", "All Users"),
        "admin" => ("fa-eye", "Administrators"),
        "no-one" => ("fa-ban", "No One"),
        _ => return Err(PageError::Fallback("view policies Rust can't describe")),
    })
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
    let name = if user.real_name.is_empty() {
        user.user_name.clone()
    } else {
        format!("{} ({})", user.user_name, user.real_name)
    };
    json!([
        null,
        null,
        user.phid.as_str(),
        null,
        name,
        null,
        null,
        null,
        "fa-user",
        null,
        null,
        "blue",
        "object"
    ])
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
    if rows
        .iter()
        .any(|(object, _)| object.phid_type() != PhidType::REVISION)
    {
        return Err(PageError::Fallback(
            "files attached to objects other than revisions",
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
) -> Result<Response, PageError> {
    if let Some(reason) = page::unsupported_request(query) {
        return Err(PageError::Fallback(reason));
    }
    if query.is_some_and(|query| !query.is_empty()) {
        return Err(PageError::Fallback("query parameters"));
    }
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
    if details.ttl.is_some() || file.is_partial {
        return Err(PageError::Fallback("temporary and partial files"));
    }
    if files::has_transactions(database, &phid).await? {
        return Err(PageError::Fallback("a file with a timeline"));
    }
    let attachments = load_attachments(state, viewer, &file).await?;
    let storage = Storage::load(database, phid.as_str())
        .await
        .map_err(method_error)?
        .ok_or(PageError::NotFound)?;
    if storage.engine != ENGINE_BLOB || storage.format != FORMAT_RAW {
        return Err(PageError::Fallback("storage Rust doesn't describe"));
    }
    // `isProbablyText()`: text goes to the source engine, which
    // highlights with Pygments.
    let data = storage.load_data(database).await.map_err(method_error)?;
    if !data[..data.len().min(SNIPPET_LENGTH)].contains(&0) {
        return Err(PageError::Fallback("text documents"));
    }
    let kind = Kind::of(&file, config)?;
    let policy = view_policy(&file, config)?;
    let dimensions = dimensions(&file)?;
    // `hasAutomaticCapability()` and `isAutomaticallySubscribed()`: the
    // author.
    let can_edit = file.author_phid.as_ref() == Some(&viewer.user.phid);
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
    let document_box = document_box(&mut resources, &file, config, &kind)?;

    // `PHUITwoColumnView`: the main column, the curtain, then the header.
    let mut main = document_box.render(&mut resources);
    let mut properties: Vec<(&str, String)> = super::properties(&file, config, &details, &storage)
        .into_iter()
        .map(|property| (property.name, escape(&property.value)))
        .collect();
    let mut metadata_box = ObjectBox::new();
    metadata_box.header_text = Some("File Metadata".to_owned());
    metadata_box.background = Some("phui-box-blue-property".to_owned());
    let (file_ref, attachments_ref) = (&file, &attachments);
    metadata_box.children = Box::new(move |resources: &mut Resources| {
        let properties = std::mem::take(&mut properties);
        layout::tab_group(
            resources,
            vec![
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
            ],
            "details",
            false,
        )
    });
    main.push_str(&metadata_box.render(&mut resources));
    main.push_str(&timeline::render(
        &mut resources,
        &chrome,
        &[],
        &json!([]),
        false,
    ));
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
            }),
        },
    ));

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
        policy: Some((
            phid.as_str().to_owned(),
            policy.0.to_owned(),
            policy.1.to_owned(),
        )),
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
        application_menu: ENGINE.navigation(None),
        classes: Vec::new(),
    };
    let html = chrome.render(&mut resources, config, &page, &body, headers)?;
    Ok(page::html_response(config, headers, state.now(), html))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn kind(viewable: bool, image: bool, byte_size: u64) -> Kind {
        Kind {
            viewable,
            image,
            byte_size,
            ..Kind::default()
        }
    }

    #[test]
    fn images_are_viewed_as_images_then_pdfs_then_hexdumps() {
        let engines = engines_for(&kind(true, true, 3000));
        assert_eq!(
            engines,
            [Engine::Image, Engine::Pdf, Engine::Void, Engine::Hexdump]
        );
        let labels: Vec<_> = engines.iter().filter_map(|engine| engine.label()).collect();
        assert_eq!(labels, ["View as Image", "View as PDF", "View as Hexdump"]);
    }

    #[test]
    fn binaries_are_void_documents() {
        assert_eq!(
            engines_for(&kind(false, false, 3000)),
            [Engine::Void, Engine::Hexdump]
        );
        // Hexdumps of large files are partial, images too large aren't.
        let large = kind(false, false, 2 * 1024 * 1024);
        assert_eq!(Engine::Hexdump.sort_vector(&large), (1, -500));
        assert_eq!(Engine::Hexdump.view_icon(&large), "fa-microchip");
        let huge = kind(true, true, 1 << 27);
        assert_eq!(Engine::Image.view_icon(&huge), "fa-times");
        assert_eq!(
            engines_for(&huge),
            [Engine::Void, Engine::Hexdump, Engine::Image, Engine::Pdf]
        );
    }
}
