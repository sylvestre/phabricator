//! The choosers of PHP's pages: `/services/encoding/`
//! (`PhabricatorSystemSelectEncodingController`), `/services/highlight/`
//! (`PhabricatorSystemSelectHighlightController`) and `/services/viewas/`
//! (`PhabricatorSystemSelectViewAsController`).
//!
//! Their form posts answer the choice as `AphrontAjaxResponse` JSON, which
//! Rust sends byte for byte. The dialogs of the highlighting and of the
//! document engine (any other request) are rendered in PHP's markup, as
//! JSON to `JX.Workflow` and as pages in the Phabricator style, and as
//! modern dialogs in the modern style. The encoding's dialog lists
//! `mb_list_encodings()` of PHP's image ([`ENCODINGS`], to update with
//! PHP's mbstring). Posts with an invalid CSRF token (PHP's error page),
//! values PHP's `getStr()` would rewrite (arrays, carriage returns) and a
//! configured `pygments.dropdown-choices` go to PHP. PHP serves them
//! without login (`shouldRequireLogin()`): logged-out visitors of public
//! installs (the choosers of public Diffusion files) get the same answers,
//! their CSRF token being their anonymous session's.

use std::sync::Arc;

use axum::body::Bytes;
use axum::extract::State;
use axum::http::{HeaderMap, Method, Uri};
use axum::response::Response;
use serde_json::{Map, Value};

use super::object::APPLICATION;
use crate::error::PageError;
use crate::login::request::LoginRequest;
use crate::phui::form::{self, Control};
use crate::phui::views::{Crumb, Dialog, LazyHtml};
use crate::phui::{Resources, page};
use crate::state::WebState;
use crate::style::Style;
use crate::viewer::WebUser;
use crate::workflow;

/// The default of `pygments.dropdown-choices`: languages and their names.
const LANGUAGES: [(&str, &str); 44] = [
    ("apacheconf", "Apache Configuration"),
    ("bash", "Bash Scripting"),
    ("brainfuck", "Brainf*ck"),
    ("c", "C"),
    ("coffee-script", "CoffeeScript"),
    ("cpp", "C++"),
    ("csharp", "C#"),
    ("css", "CSS"),
    ("d", "D"),
    ("diff", "Diff"),
    ("django", "Django Templating"),
    ("docker", "Docker"),
    ("erb", "Embedded Ruby/ERB"),
    ("erlang", "Erlang"),
    ("go", "Golang"),
    ("groovy", "Groovy"),
    ("haskell", "Haskell"),
    ("html", "HTML"),
    ("http", "HTTP"),
    ("invisible", "Invisible"),
    ("java", "Java"),
    ("js", "Javascript"),
    ("json", "JSON"),
    ("make", "Makefile"),
    ("mysql", "MySQL"),
    ("nginx", "Nginx Configuration"),
    ("objc", "Objective-C"),
    ("perl", "Perl"),
    ("php", "PHP"),
    ("postgresql", "PostgreSQL"),
    ("pot", "Gettext Catalog"),
    ("puppet", "Puppet"),
    ("python", "Python"),
    ("rainbow", "Rainbow"),
    ("remarkup", "Remarkup"),
    ("rst", "reStructuredText"),
    ("robotframework", "RobotFramework"),
    ("ruby", "Ruby"),
    ("sql", "SQL"),
    ("tex", "LaTeX"),
    ("text", "Plain Text"),
    ("twig", "Twig"),
    ("xml", "XML"),
    ("yaml", "YAML"),
];

/// The keys and `getViewAsLabel()`s of `PhabricatorDocumentEngine`s with
/// a label, sorted by label (`asort()`).
const ENGINES: [(&str, &str); 9] = [
    ("audio", "View as Audio"),
    ("hexdump", "View as Hexdump"),
    ("image", "View as Image"),
    ("json", "View as JSON"),
    ("jupyter", "View as Jupyter Notebook"),
    ("pdf", "View as PDF"),
    ("remarkup", "View as Remarkup"),
    ("source", "View as Source"),
    ("video", "View as Video"),
];

/// What a chooser's dialog shows: its title, instructions, label and
/// submit button, and its options after "(Use Default)".
struct Chooser {
    title: &'static str,
    instructions: &'static str,
    label: &'static str,
    submit: &'static str,
    options: Vec<(&'static str, &'static str)>,
}

/// `mb_list_encodings()` of PHP's image (PHP 8.4's mbstring), as the
/// encoding chooser lists them: sorted by `asort()`, without `pass` and
/// `auto`.
const ENCODINGS: [&str; 79] = [
    "7bit",
    "8bit",
    "ASCII",
    "ArmSCII-8",
    "BASE64",
    "BIG-5",
    "CP50220",
    "CP50221",
    "CP50222",
    "CP51932",
    "CP850",
    "CP866",
    "CP932",
    "CP936",
    "CP950",
    "EUC-CN",
    "EUC-JP",
    "EUC-JP-2004",
    "EUC-KR",
    "EUC-TW",
    "GB18030",
    "GB18030-2022",
    "HTML-ENTITIES",
    "HZ",
    "ISO-2022-JP",
    "ISO-2022-JP-2004",
    "ISO-2022-JP-MOBILE#KDDI",
    "ISO-2022-JP-MS",
    "ISO-2022-KR",
    "ISO-8859-1",
    "ISO-8859-10",
    "ISO-8859-13",
    "ISO-8859-14",
    "ISO-8859-15",
    "ISO-8859-16",
    "ISO-8859-2",
    "ISO-8859-3",
    "ISO-8859-4",
    "ISO-8859-5",
    "ISO-8859-6",
    "ISO-8859-7",
    "ISO-8859-8",
    "ISO-8859-9",
    "JIS",
    "KOI8-R",
    "KOI8-U",
    "Quoted-Printable",
    "SJIS",
    "SJIS-2004",
    "SJIS-Mobile#DOCOMO",
    "SJIS-Mobile#KDDI",
    "SJIS-Mobile#SOFTBANK",
    "SJIS-mac",
    "SJIS-win",
    "UCS-2",
    "UCS-2BE",
    "UCS-2LE",
    "UCS-4",
    "UCS-4BE",
    "UCS-4LE",
    "UHC",
    "UTF-16",
    "UTF-16BE",
    "UTF-16LE",
    "UTF-32",
    "UTF-32BE",
    "UTF-32LE",
    "UTF-7",
    "UTF-8",
    "UTF-8-Mobile#DOCOMO",
    "UTF-8-Mobile#KDDI-A",
    "UTF-8-Mobile#KDDI-B",
    "UTF-8-Mobile#SOFTBANK",
    "UTF7-IMAP",
    "UUENCODE",
    "Windows-1251",
    "Windows-1252",
    "Windows-1254",
    "eucJP-win",
];

/// The chooser of `key`: the highlighting's, the encoding's or the
/// document engine's.
fn chooser<S: WebState>(
    state: &S,
    key: &str,
    request: &LoginRequest,
) -> Result<Chooser, PageError> {
    match key {
        "highlight" => {
            if state.config().value("pygments.dropdown-choices").is_some() {
                return Err(PageError::Fallback(
                    "a configured pygments.dropdown-choices",
                ));
            }
            Ok(Chooser {
                title: "Select Syntax Highlighting",
                instructions: "Choose a syntax highlighting to use.",
                label: "Highlighting",
                submit: "Choose Highlighting",
                options: LANGUAGES.to_vec(),
            })
        }
        "engine" => {
            let options = engine_options(request);
            Ok(Chooser {
                title: "Select Document Engine",
                instructions: "Choose a document engine to use.",
                label: "View As",
                submit: "Choose Engine",
                options: ENGINES
                    .into_iter()
                    .filter(|(key, _)| {
                        options.is_empty() || options.iter().any(|option| option == key)
                    })
                    .collect(),
            })
        }
        _ => Ok(Chooser {
            title: "Select Character Encoding",
            instructions: "Choose a text encoding to use.",
            label: "Encoding",
            submit: "Choose Encoding",
            options: ENCODINGS
                .iter()
                .map(|encoding| (*encoding, *encoding))
                .collect(),
        }),
    }
}

/// `getStrList('options')`: the request's `options` split on commas and
/// PCRE's white space, empty parts dropped.
fn engine_options(request: &LoginRequest) -> Vec<String> {
    request
        .str("options")
        .unwrap_or_default()
        .split([',', ' ', '\t', '\n', '\x0b', '\x0c', '\r'])
        .filter(|part| !part.is_empty())
        .map(str::to_owned)
        .collect()
}

/// The chooser's dialog, as JSON to `JX.Workflow` or as a page in the
/// Phabricator style.
async fn chooser_dialog<S: WebState>(
    state: &S,
    viewer: &WebUser,
    key: &'static str,
    request: &LoginRequest,
    uri: &Uri,
) -> Result<Response, PageError> {
    let is_workflow = workflow::is_workflow(request);
    if !is_workflow && Style::from_headers(request.headers()) != Style::Phabricator {
        // The same chooser in a modern dialog, posting the same form (for
        // users only).
        viewer.require_logged_in()?;
        let chooser = chooser(state, key, request)?;
        let mut options = vec![(String::new(), "(Use Default)".to_owned())];
        options.extend(
            chooser
                .options
                .iter()
                .map(|(key, label)| ((*key).to_owned(), (*label).to_owned())),
        );
        let value = request.str(key).unwrap_or_default().to_owned();
        let dialog = crate::modern_dialog::ModernDialog::new(
            state,
            viewer,
            uri,
            chooser.title.to_owned(),
            "/".to_owned(),
        )
        .action(uri.path())
        .paragraph(chooser.instructions)
        .field(crate::modern_dialog::DialogField::select(
            chooser.label,
            key,
            value,
            options,
        ))
        .submit(chooser.submit);
        return Ok(dialog.response());
    }
    if !is_workflow && let Some(reason) = page::unsupported_request(uri.query()) {
        return Err(PageError::Fallback(reason));
    }
    let chooser = chooser(state, key, request)?;
    let mut resources = if is_workflow {
        workflow::resources(state, viewer, request).await?
    } else {
        Resources::new(0)
    };
    let instructions = crate::remarkup::render_phui_instructions(
        state,
        &viewer.user.viewer(),
        &mut resources,
        chooser.instructions,
    )
    .await?;
    let mut options = vec![(String::new(), "(Use Default)".to_owned())];
    options.extend(
        chooser
            .options
            .iter()
            .map(|(key, label)| ((*key).to_owned(), (*label).to_owned())),
    );
    let controls = vec![
        Control::Html(crate::phui::div("aphront-form-instructions", &instructions)),
        Control::Select {
            label: chooser.label.to_owned(),
            name: key.to_owned(),
            // `null` selects "(Use Default)", as `'' == null`.
            value: Some(request.str(key).unwrap_or_default().to_owned()),
            options,
        },
    ];
    let user_name = viewer.user.user_name.clone();
    let dialog = Dialog {
        title: chooser.title.to_owned(),
        submit_uri: Some(uri.path().to_owned()),
        submit: Some(chooser.submit.to_owned()),
        children: Some(LazyHtml(Arc::new(move |resources| {
            form::layout_view(resources, &user_name, &controls)
        }))),
        cancel_uri: "/".to_owned(),
        cancel_text: "Cancel".to_owned(),
        ..Dialog::default()
    };
    if is_workflow {
        return workflow::dialog_in(state, viewer, request, resources, &dialog);
    }
    let crumbs = vec![Crumb {
        name: "System".to_owned(),
        href: Some(String::new()),
        icon: Some(super::readonly::SYSTEM_DIALOG.icon.to_owned()),
    }];
    crate::revision_edit_page::application_dialog_page_in(
        state,
        viewer,
        request.headers(),
        (resources, &dialog),
        (&super::readonly::SYSTEM_DIALOG, crumbs),
        None,
    )
    .await
}

/// `isFormPost()`, which validates the CSRF token.
fn is_form_post<S: WebState>(
    state: &S,
    viewer: &WebUser,
    request: &LoginRequest,
) -> Result<bool, PageError> {
    if !(request.is_post() && request.exists("__form__") && !request.exists("__hisec__")) {
        return Ok(false);
    }
    let token = request.str("__csrf__").unwrap_or_default();
    if !viewer.is_valid_csrf_token(token, state.now())? {
        return Err(PageError::Fallback("an invalid CSRF token"));
    }
    Ok(true)
}

/// Answers the form post of a chooser with `{"<key>": getStr(<key>)}`.
async fn choose<S: WebState>(
    state: &S,
    viewer: &WebUser,
    key: &'static str,
    request: &LoginRequest,
    headers: &HeaderMap,
    uri: &Uri,
) -> Result<Response, PageError> {
    viewer.require_application(state, APPLICATION).await?;
    if request.str(key).is_some_and(|value| value.contains('\r')) {
        return Err(PageError::Fallback("a value with carriage returns"));
    }
    if !is_form_post(state, viewer, request)? {
        return chooser_dialog(state, viewer, key, request, uri).await;
    }
    let value = match request.str(key) {
        Some(value) => Value::String(value.to_owned()),
        None => Value::Null,
    };
    let mut payload = Map::new();
    payload.insert(key.to_owned(), value);
    let answer = serde_json::json!({"error": null, "payload": Value::Object(payload)});
    let body = format!("for (;;);{}", phab_conduit::json::encode(&answer));
    Ok(crate::datasource::ajax_response(state, headers, body))
}

/// The request, refusing array fields named like the key (`key[]=...`)
/// or `options`, which `getStr()` turns into `"Array"`.
fn request_for(
    key: &str,
    method: Method,
    uri: Uri,
    headers: HeaderMap,
    body: &Bytes,
) -> Result<LoginRequest, PageError> {
    let is_array = |data: &[u8]| {
        form_urlencoded::parse(data)
            .any(|(name, _)| name.starts_with(&format!("{key}[")) || name.starts_with("options["))
    };
    if is_array(body) || is_array(uri.query().unwrap_or_default().as_bytes()) {
        return Err(PageError::Fallback("an array parameter"));
    }
    Ok(LoginRequest::new(method, uri, headers, body))
}

/// `/services/encoding/`.
pub(crate) async fn encoding<S: WebState>(
    State(state): State<Arc<S>>,
    crate::viewer::PublicPostViewer(viewer): crate::viewer::PublicPostViewer,
    method: Method,
    uri: Uri,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, PageError> {
    let request = request_for("encoding", method, uri.clone(), headers.clone(), &body)?;
    choose(
        state.as_ref(),
        &viewer,
        "encoding",
        &request,
        &headers,
        &uri,
    )
    .await
}

/// `/services/highlight/`.
pub(crate) async fn highlight<S: WebState>(
    State(state): State<Arc<S>>,
    crate::viewer::PublicPostViewer(viewer): crate::viewer::PublicPostViewer,
    method: Method,
    uri: Uri,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, PageError> {
    let request = request_for("highlight", method, uri.clone(), headers.clone(), &body)?;
    choose(
        state.as_ref(),
        &viewer,
        "highlight",
        &request,
        &headers,
        &uri,
    )
    .await
}

/// `/services/viewas/`.
pub(crate) async fn view_as<S: WebState>(
    State(state): State<Arc<S>>,
    crate::viewer::PublicPostViewer(viewer): crate::viewer::PublicPostViewer,
    method: Method,
    uri: Uri,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, PageError> {
    let request = request_for("engine", method, uri.clone(), headers.clone(), &body)?;
    choose(state.as_ref(), &viewer, "engine", &request, &headers, &uri).await
}
