//! A directory of a Git repository in the Phabricator style
//! (`DiffusionBrowseController::browseDirectory()`): the header with the
//! path, the commit and branch tags and the search form; the "Compare"
//! and "History" buttons; the browse table (`DiffusionBrowseTableView`),
//! whose last-modified cells a script fills; the recent open revisions
//! touching the path and the README. Files are [`super::file_page`]'s.
//!
//! Left to PHP (`421`), on top of what [`super::phabricator::check()`]
//! leaves it: tags whose message has headers or metadata, paths without a
//! listing
//! (deleted, empty, missing), more than a page of paths, branches with
//! lint messages, submodules, and READMEs which aren't remarkup or text
//! or which are too large.

use axum::http::HeaderMap;
use axum::response::Response;
use phab_app_diffusion::browse_query::BrowseQuery;
use phab_app_diffusion::query::Query;
use serde_json::{Map, Value, json};

use super::phabricator::{self, Last};
use super::{Context, Link, PAGE_SIZE, Stable};
use crate::diff_html::escape;
use crate::error::PageError;
use crate::phui::layout::Table;
use crate::phui::page::Chrome;
use crate::phui::views::{Button, Header, Icon, ObjectBox};
use crate::phui::{Attrs, Resources, TagView, div, javelin_tag, javelin_tag_lazy, phutil_tag};
use crate::revision_list::RevisionList;
use crate::state::WebState;
use crate::viewer::WebUser;

/// `DifferentialChangeType::FILE_DIRECTORY`.
const FILE_DIRECTORY: i64 = 4;
/// `DifferentialChangeType::FILE_SUBMODULE`.
const FILE_SUBMODULE: i64 = 8;

/// The "Details" of a directory at a tag (`buildPropertyView()`): the
/// tag's name, and its message (an annotated tag's) in Diffusion's
/// remarkup.
struct TagDetails {
    name: String,
    message: Option<String>,
}

/// `buildPropertyView()` of a tag: `diffusion.tagsquery` with its name and
/// messages. Messages whose remarkup has headers (the Diffusion engine
/// generates their table of contents) or views with metadata (numbered
/// when PHP marks the text up, before the page) go to PHP.
async fn tag_details<S: WebState>(
    state: &S,
    viewer: &WebUser,
    context: &Context,
    symbolic: &str,
) -> Result<TagDetails, PageError> {
    use phab_app_diffusion::tags_query::TagsQuery;
    let found = context
        .call(
            &Query(TagsQuery),
            json!({"names": [symbolic], "needMessages": true}),
        )
        .await?;
    // `mpull($tags, null, 'getName')`: the last tag of the name.
    let message = found
        .as_array()
        .into_iter()
        .flatten()
        .rfind(|tag| tag.get("name").and_then(Value::as_str) == Some(symbolic))
        .and_then(|tag| tag.get("message"))
        .and_then(Value::as_str)
        .filter(|message| !message.is_empty())
        .map(str::to_owned);
    let message = match message {
        None => None,
        Some(message) => {
            let html = crate::remarkup::render_phui(state, &viewer.user.viewer(), &[&message])
                .await?
                .remove(0);
            if html.contains(char::from(phab_remarkup::storage::META_MARK))
                || html.contains("<h1")
                || html.contains("<h2")
                || html.contains("<h3")
                || html.contains("<h4")
                || html.contains("<h5")
                || html.contains("<h6")
            {
                return Err(PageError::Fallback("tag messages with headers or metadata"));
            }
            Some(html)
        }
    };
    Ok(TagDetails {
        name: symbolic.to_owned(),
        message,
    })
}

impl TagDetails {
    /// `addPropertySection(pht('Details'), $details)`: the box of the
    /// property list, its "Tag Content" section after the properties.
    fn render(&self, resources: &mut Resources) -> String {
        let mut details = ObjectBox::new();
        details.header_text = Some("Details".to_owned());
        details.background = Some("phui-box-blue-property".to_owned());
        let name = escape(&self.name);
        let message = self.message.clone();
        details.children = Box::new(move |resources: &mut Resources| {
            let mut list = crate::phui::views::property_list(resources, &[("Tag", name)]);
            if let Some(message) = message {
                let icon = Icon::new("fa-tag bluegrey").render(resources);
                let section = format!(
                    "{}{}",
                    div(
                        "phui-property-list-section-header",
                        &format!(
                            "<span class=\"phui-property-list-section-header-icon\">{icon}Tag Content</span>"
                        ),
                    ),
                    div(
                        "phui-property-list-text-content",
                        &div("phabricator-remarkup", &message)
                    ),
                );
                // The section's header and text go inside the list's section.
                if let Some(at) = list.rfind("</div>") {
                    list.insert_str(at, &section);
                }
            }
            list
        });
        details.render(resources)
    }
}

/// `getIconColorForFileType()`.
pub(super) fn file_color(file_type: i64) -> &'static str {
    match file_type {
        1 | 2 | 4 | 5 | 7 | 8 => "bluetext",
        3 => "green",
        6 => "red",
        _ => "black",
    }
}

/// A README of the listing: its name and how it renders.
pub(super) struct Readme {
    name: String,
    /// The content's HTML and class (`ml`), remarkup with its marks still
    /// to number.
    html: String,
    remarkup: bool,
}

/// `renderDirectoryReadme()`: the preferred README of the listing, as
/// remarkup or text; others go to PHP.
pub(super) async fn readme<S: WebState>(
    state: &S,
    viewer: &WebUser,
    context: &Context,
    stable: &Stable,
    paths: &[Value],
) -> Result<Option<Readme>, PageError> {
    let mut best: Option<(i32, &str, &str)> = None;
    for path in paths {
        if !matches!(path.get("fileType").and_then(Value::as_i64), Some(1 | 7)) {
            continue;
        }
        let local = path.get("path").and_then(Value::as_str).unwrap_or_default();
        let full = path
            .get("fullPath")
            .and_then(Value::as_str)
            .unwrap_or_default();
        if let Some(priority) = super::browse::readme_priority(local) {
            // arsort() keeps the first of equal priorities.
            if best.is_none_or(|(known, _, _)| priority > known) {
                best = Some((priority, full, local));
            }
        }
    }
    let Some((_, full, local)) = best else {
        return Ok(None);
    };
    let data = super::browse::file_content(context, &stable.hash, full)
        .await?
        .ok_or(PageError::Fallback("READMEs PHP stores as files"))?;
    if data.is_empty() {
        return Ok(None);
    }
    let text = String::from_utf8(data).map_err(|_| PageError::Fallback("READMEs not in UTF-8"))?;
    let name = local.rsplit('/').next().unwrap_or(local).to_owned();
    // `getReadmeLanguage()`.
    let lower = name.to_lowercase();
    let extension = lower.rsplit('.').next().unwrap_or_default();
    let remarkup = lower == "readme" || matches!(extension, "remarkup" | "md");
    let html = if remarkup {
        let html = crate::remarkup::render_phui_readme(state, &viewer.user.viewer(), &text).await?;
        div("phabricator-remarkup", &html)
    } else if extension == "rainbow" {
        return Err(PageError::Fallback("READMEs PHP highlights"));
    } else {
        escape(&text).replace('\n', "<br />\n")
    };
    Ok(Some(Readme {
        name,
        html,
        remarkup,
    }))
}

/// `DiffusionBrowseTableView::render()`: the rows, then the behavior which
/// fills their last-modified cells.
#[expect(
    clippy::too_many_lines,
    reason = "PHP builds each row in one loop, whose order the metadata follows"
)]
pub(super) fn browse_table(
    resources: &mut Resources,
    context: &Context,
    stable: &Stable,
    paths: &[Value],
) -> String {
    resources.require("diffusion-css");
    let base = context.path.trim_matches('/');
    let base = if base.is_empty() || base == "0" {
        String::new()
    } else {
        format!("{base}/")
    };
    let mut need_pull = Map::new();
    let mut rows = Vec::new();
    for path in paths {
        let text = |key: &str| path.get(key).and_then(Value::as_str).unwrap_or_default();
        let file_type = path.get("fileType").and_then(Value::as_i64).unwrap_or(0);
        let full_path = format!("{base}{}", text("path"));
        let is_directory = file_type == FILE_DIRECTORY;
        let (name, link_path, slash) = if is_directory {
            (format!("{}/", text("path")), format!("{full_path}/"), "/")
        } else {
            (text("path").to_owned(), full_path.clone(), "")
        };
        // `linkBrowse()`.
        resources.require("diffusion-icons-css");
        resources.init_behavior("phabricator-tooltips");
        let href = context.uri(
            "browse",
            Link {
                path: Some(&link_path),
                ..Link::default()
            },
        );
        let icon = Icon::new(format!(
            "{} {}",
            super::browse::file_icon(file_type),
            file_color(file_type)
        ))
        .render(resources);
        let name = phutil_tag(
            "span",
            &Attrs::new().with("class", "diffusion-browse-name"),
            Some(&escape(&name)),
        );
        let mut link = javelin_tag(
            resources,
            "a",
            Attrs::new()
                .with("href", href)
                .with("class", "diffusion-link-icon"),
            Some(&format!("{icon}{name}")),
        );
        if is_directory {
            link = phutil_tag("strong", &Attrs::new(), Some(&link));
        }
        let ids: Vec<String> = (0..3).map(|_| resources.unique_id()).collect();
        need_pull.insert(
            format!("{full_path}{slash}"),
            json!({"lint": ids[0], "date": ids[1], "details": ids[2]}),
        );
        let span = |id: &str| phutil_tag("span", &Attrs::new().with("id", id), Some(""));
        // `linkHistory()`.
        let history = context.uri(
            "history",
            Link {
                path: Some(&link_path),
                ..Link::default()
            },
        );
        let history = javelin_tag_lazy(
            resources,
            "a",
            Attrs::new()
                .with("href", history)
                .with("class", "diffusion-link-icon")
                .with("sigil", "has-tooltip")
                .with("meta", json!({"tip": "History", "align": "E"})),
            |resources| Some(Icon::new("fa-history bluegrey").render(resources)),
        );
        rows.push(vec![
            Some(link),
            Some(span(&ids[0])),
            Some(span(&ids[2])),
            Some(span(&ids[1])),
            Some(history),
        ]);
    }
    if !need_pull.is_empty() {
        resources.init_behavior_with(
            "diffusion-pull-lastmodified",
            json!({
                "uri": context.uri(
                    "lastmodified",
                    Link {
                        commit: Some(&stable.hash),
                        ..Link::default()
                    },
                ),
                "map": need_pull,
            }),
        );
    }
    let table = Table {
        column_classes: vec!["", "", "wide commit-detail", "right", "right narrow"],
        visible: vec![true, false, true, true, true],
        device_visible: vec![true, false, false, false, false],
        rows,
        zebra: true,
        ..Table::default()
    }
    .render(resources);
    div("diffusion-browse-table", &table)
}

/// The paths of a `diffusion.browsequery` result the browse table lists,
/// or a fallback for the listings Rust doesn't draw like PHP.
pub(super) async fn listing<S: WebState>(
    state: &S,
    context: &Context,
    result: &Value,
) -> Result<Vec<Value>, PageError> {
    if !result
        .get("isValidResults")
        .is_some_and(phab_core::php::is_truthy)
    {
        return Err(PageError::Fallback("paths without a listing"));
    }
    let paths: Vec<Value> = result
        .get("paths")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    if paths.len() > usize::try_from(PAGE_SIZE).unwrap_or(usize::MAX) {
        return Err(PageError::Fallback("more than a page of paths"));
    }
    if paths.is_empty() {
        return Err(PageError::Fallback("an empty listing"));
    }
    // A numeric name would make the behavior's map a list.
    if paths.iter().any(|path| {
        path.get("fileType").and_then(Value::as_i64) == Some(FILE_SUBMODULE)
            || path
                .get("path")
                .and_then(Value::as_str)
                .is_some_and(|name| name.bytes().all(|byte| byte.is_ascii_digit()))
    }) {
        return Err(PageError::Fallback("submodules and numeric names"));
    }
    if super::browse::has_lint(state, context).await? {
        return Err(PageError::Fallback("a branch with lint messages"));
    }
    Ok(paths)
}

/// `DiffusionReadmeView`: the README in its box.
pub(super) fn readme_box(resources: &mut Resources, readme: Readme) -> String {
    resources.require("diffusion-readme-css");
    let mut html = readme.html;
    if readme.remarkup {
        crate::remarkup::number_marks(resources, &mut html);
    }
    let content = div("ml", &html);
    let mut readme_box = ObjectBox::new();
    readme_box.header = Some(Header {
        classes: vec!["diffusion-panel-header-view".to_owned()],
        ..Header::new(readme.name)
    });
    readme_box.background = Some("phui-box-blue-property".to_owned());
    readme_box.classes.push("diffusion-mobile-view".to_owned());
    readme_box.classes.push("diffusion-readme-view".to_owned());
    readme_box.children = Box::new(move |_: &mut Resources| content);
    readme_box.render(resources)
}

/// `buildActionButtons()` of a directory: "Compare", "Back to HEAD" (at a
/// symbolic commit) and "History".
fn action_buttons(context: &Context) -> Vec<Button> {
    let mut compare = Button {
        text: Some("Compare".to_owned()),
        icon: Some(Icon::new("fa-code-fork")),
        color: Some("grey"),
        ..Button::link(context.compare_uri(None, None))
    };
    compare.view.workflow = true;
    let mut buttons = vec![compare];
    if context
        .commit
        .as_deref()
        .is_some_and(phab_core::php::is_truthy_str)
    {
        buttons.push(Button {
            text: Some("Back to HEAD".to_owned()),
            icon: Some(Icon::new("fa-home")),
            color: Some("grey"),
            ..Button::link(context.uri(
                "browse",
                Link {
                    commit: Some(""),
                    ..Link::default()
                },
            ))
        });
    }
    let history = Button {
        text: Some("History".to_owned()),
        icon: Some(Icon::new("fa-history")),
        color: Some("grey"),
        ..Button::link(context.uri("history", Link::default()))
    };
    buttons.push(history);
    buttons
}

/// `PHUILeftRightView` of the action bar, with `right`'s buttons.
pub(super) fn action_bar(resources: &mut Resources, left: &str, right: &[Button]) -> String {
    resources.require("phui-left-right-css");
    let right: String = right
        .iter()
        .map(|button| button.render(resources))
        .collect();
    TagView {
        classes: vec!["diffusion-action-bar".to_owned()],
        ..TagView::default()
    }
    .render(
        resources,
        "div",
        Attrs::new().with("class", "phui-left-right-view"),
        Some(&div(
            "phui-lr-container",
            &format!(
                "{}{}",
                div("phui-left-view", left),
                div("phui-right-view", &right)
            ),
        )),
    )
}

/// `PHUIPagerView::readFromRequest()` of a directory: `?offset=`, alone
/// (the pager's links keep the request's other parameters, which Rust
/// doesn't write back). The offset, whether it was given, and whether
/// there are other parameters.
fn read_offset(query: Option<&str>) -> Result<(i64, bool, bool), PageError> {
    let mut offset = 0;
    let mut others = false;
    let mut offsets = 0;
    for (key, value) in form_urlencoded::parse(query.unwrap_or_default().as_bytes()) {
        if key == "offset" {
            offsets += 1;
            if !value.is_empty() {
                offset = Some(value.as_ref())
                    .filter(|value| {
                        value.len() <= 9 && value.bytes().all(|byte| byte.is_ascii_digit())
                    })
                    .and_then(|value| value.parse::<i64>().ok())
                    .ok_or(PageError::Fallback("an unusual offset"))?;
            }
        } else {
            others = true;
        }
    }
    if offsets > 1 || (offsets == 1 && others) {
        return Err(PageError::Fallback("query parameters"));
    }
    Ok((offset, offsets == 1, others))
}

/// `GET /source/<x>/browse/<branch>/[<path>/]` of a directory in the
/// Phabricator style.
#[expect(
    clippy::too_many_lines,
    reason = "the controller's steps, then the box, its pager and the revisions, in PHP's order"
)]
pub(super) async fn render<S: WebState>(
    state: &S,
    viewer: &WebUser,
    headers: &HeaderMap,
    context: Context,
    query: Option<&str>,
) -> Result<Response, PageError> {
    // A search (`grep`) first, then `diffusion.browsequery` tells files
    // from directories; their pages read different parameters.
    if form_urlencoded::parse(query.unwrap_or_default().as_bytes())
        .any(|(key, value)| key == "grep" && !value.is_empty())
    {
        return Err(PageError::Fallback("code searches (grep)"));
    }
    if let Some(reason) = crate::phui::page::unsupported_request(query) {
        return Err(PageError::Fallback(reason));
    }
    phabricator::check(&context, None)?;
    // `PHUIPagerView::readFromRequest()`: an offset PHP reads oddly is
    // left to it, for files too.
    let offset = form_urlencoded::parse(query.unwrap_or_default().as_bytes())
        .filter(|(key, _)| key == "offset")
        .last()
        .map(|(_, value)| value.into_owned());
    let offset = match offset.as_deref() {
        None | Some("") => 0,
        Some(value) => Some(value)
            .filter(|value| value.len() <= 9 && value.bytes().all(|byte| byte.is_ascii_digit()))
            .and_then(|value| value.parse::<i64>().ok())
            .ok_or(PageError::Fallback("an unusual offset"))?,
    };
    let stable = context.stable().await?;
    // `DiffusionBrowseController` lets the method's `CommandException`
    // through (a path Git can't read at the commit).
    let result = context
        .call_uncaught(
            &Query(BrowseQuery),
            json!({
                "path": context.path,
                "commit": stable.hash,
                "offset": offset,
                "limit": PAGE_SIZE + 1,
            }),
            phab_auth::Writes::Skipped,
        )
        .await?;
    let reason = result
        .get("reasonForEmptyResultSet")
        .and_then(Value::as_str);
    if reason == Some("is-file") {
        return super::file_page::render(state, viewer, headers, &context, (&stable, query)).await;
    }
    let (offset, offsets, others) = read_offset(query)?;
    let checked = if offsets { None } else { query };
    phabricator::check_browse(&context, checked)?;
    // `buildPropertyView()`: a tag's properties and message.
    let tag = match context.commit.as_deref() {
        Some(symbolic) if phab_core::php::is_truthy_str(symbolic) && stable.kind == "tag" => {
            Some(tag_details(state, viewer, &context, symbolic).await?)
        }
        _ => None,
    };
    // `sliceResults()`.
    let page_size = usize::try_from(PAGE_SIZE).unwrap_or(usize::MAX);
    let mut result = result;
    let has_more = result
        .get("paths")
        .and_then(Value::as_array)
        .is_some_and(|paths| paths.len() > page_size);
    if let Some(paths) = result.get_mut("paths").and_then(Value::as_array_mut) {
        paths.truncate(page_size);
    }
    if has_more && others {
        return Err(PageError::Fallback("pager links Rust can't write"));
    }
    let paths = listing(state, &context, &result).await?;
    let revisions = super::browse::open_revision_list(state, viewer, &context).await?;
    let revisions = if revisions.is_empty() {
        None
    } else {
        Some(RevisionList::load(state, viewer, revisions).await?)
    };
    let readme = readme(state, viewer, &context, &stable, &paths).await?;
    let chrome = phabricator::chrome(state, viewer, headers).await?;

    let mut resources = Resources::new(0);
    // `loadDiffusionContext()`, then `buildHeaderView()`'s search form.
    resources.require("diffusion-repository-css");
    let path = if context.path.is_empty() {
        "/"
    } else {
        context.path.as_str()
    };
    let grep = form_urlencoded::parse(query.unwrap_or("").as_bytes())
        .filter(|(key, _)| key == "grep")
        .last()
        .map(|(_, value)| value.into_owned());
    let search =
        super::home_page::search_form(&mut resources, viewer, &context, (path, grep.as_deref()));
    Chrome::will_render(&mut resources);

    // The two-column view renders its main column first (the tag's
    // "Details"), then its footer.
    let main = tag
        .as_ref()
        .map(|tag| tag.render(&mut resources))
        .unwrap_or_default();
    let mut footer = action_bar(&mut resources, "", &action_buttons(&context));
    let name = context
        .path
        .trim_end_matches('/')
        .rsplit('/')
        .next()
        .filter(|name| !name.is_empty() && *name != "0")
        .unwrap_or("/")
        .to_owned();
    let pager_path = context
        .current
        .split('?')
        .next()
        .unwrap_or_default()
        .to_owned();
    let mut browse_box = ObjectBox::new();
    browse_box.header = Some(Header {
        icon: Some("fa-folder-open".to_owned()),
        classes: vec!["diffusion-panel-header-view".to_owned()],
        ..Header::new(name.clone())
    });
    browse_box.background = Some("phui-box-blue-property".to_owned());
    browse_box.collapsed = true;
    browse_box.classes.push("diffusion-mobile-view".to_owned());
    browse_box.children = Box::new(|resources: &mut Resources| {
        let mut html = browse_table(resources, &context, &stable, &paths);
        html.push_str(&super::refs_page::pager_html(
            resources,
            &pager_path,
            offset,
            has_more,
        ));
        html
    });
    footer.push_str(&browse_box.render(&mut resources));
    if let Some(revisions) = &revisions {
        let mut open_box = ObjectBox::new();
        open_box.header = Some(Header::new("Recent Open Revisions"));
        open_box.background = Some("phui-box-blue-property".to_owned());
        open_box.classes.push("diffusion-mobile-view".to_owned());
        open_box.children =
            Box::new(|resources: &mut Resources| revisions.render(resources, &chrome));
        footer.push_str(&open_box.render(&mut resources));
    }
    if let Some(readme) = readme {
        footer.push_str(&readme_box(&mut resources, readme));
    }

    // The two-column view renders its header before its tabs.
    let mut header = phabricator::header(&context, "", "fa-folder-open");
    header.text_html = Some(phabricator::path_links(&context, "browse"));
    header.action_items.push(search);
    header
        .tags
        .insert(0, phabricator::commit_hash_tag(&context, &stable.hash));
    header.classes.push("diffusion-browse-header".to_owned());
    let header = header.render(&mut resources);
    let tabs = phabricator::tabs(&mut resources, &context, "code");
    let body = crate::phui::views::two_column_tabs_with_main(
        &mut resources,
        (&header, &tabs),
        &main,
        &footer,
    );
    let crumbs = phabricator::crumbs(&context, &Last::View("Browse"));
    phabricator::render(
        state,
        headers,
        &chrome,
        &mut resources,
        (&context, &name, crumbs, Vec::new()),
        &body,
    )
}
