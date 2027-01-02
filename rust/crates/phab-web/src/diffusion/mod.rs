//! Diffusion pages of Git repositories (W13), read-only: the repository
//! list (`/diffusion/`), the repository home (`/source/<short name>/`,
//! `/diffusion/<callsign or ID>/`), browse (directories and files, with
//! blame), history, branches, tags, the change of a path, comparisons,
//! the management panels, commits (`/rXYZ<hash>`, `/R<id>:<hash>`) and the
//! endpoints these pages' scripts load (`ajax`).
//!
//! The pages call the `diffusion.*` query methods as the viewer, as PHP's
//! controllers do through `callConduitWithDiffusionRequest()`, and fall
//! back to PHP for what they don't render (`421`): Mercurial and cluster
//! repositories, a working copy this host doesn't have, other views, very large, binary and image
//! files, commits with audits or inline comments, searches, form posts
//! and query strings other than the pager's.

mod ajax;
mod blame_answer;
pub(crate) use ajax::response as ajax_response;
mod browse;
mod browse_page;
mod change;
mod change_page;
mod commit;
mod commit_edit;
pub(crate) mod commit_list;
mod commit_page;
mod commits;
mod compare;
mod create;
mod default;
mod dialogs;
mod document;
mod edit;
mod file_page;
mod global;
pub(crate) mod graph;
mod history;
mod history_page;
mod home;
mod home_page;
pub(crate) mod hovercard;
mod identity;
mod identity_edit;
pub(crate) mod identity_search;
pub(crate) mod inline_edit;
pub(crate) mod list;
pub(crate) mod manage;
mod phabricator;
mod picture;
mod ref_table;
mod refs;
mod refs_page;
mod repository_form;
pub(crate) mod search;
mod services;
mod sync_log;
pub(crate) mod uri;
pub(crate) mod uris;

/// The resources `loadDiffusionContext()` requires, which the 404 pages
/// of its controllers link.
pub(crate) const CONTEXT_RESOURCES: &[&str] = &["diffusion-repository-css"];

use std::fmt::Write as _;
use std::sync::Arc;

use axum::body::Bytes;
use axum::extract::{Path, RawQuery, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode, Uri, header};
use axum::response::{IntoResponse, Response};
use phab_app_differential::repository::{self, Repository};
use phab_app_diffusion::drequest::DiffusionRequest;
use phab_app_diffusion::refs::BRANCH;
use phab_conduit::{Method, MethodError};
use serde_json::{Map, Value, json};

pub(crate) use commit::{parse_monogram as parse_commit_monogram, show as commit};
pub(crate) use commit_list::{list as commit_list, query as commit_query, user_commits};
pub(crate) use global::{external, lint};
pub(crate) use identity::{list as identity_list, query as identity_query, view as identity_view};
pub(crate) use list::{list, list_query};

use crate::error::PageError;
use crate::harbormaster::{Scope, method_error};
use crate::state::WebState;
use crate::style::Style;
use crate::viewer::WebUser;
use crate::{diff_html, harbormaster};
use uri::{Blob, Target};

/// `PhabricatorDiffusionApplication`.
const APPLICATION: &str = phab_app_diffusion::APPLICATION.class;

/// `PHUIPagerView`'s default page size.
const PAGE_SIZE: i64 = 100;

/// How the request named the repository.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Prefix {
    /// `/source/<short name>/`.
    Source,
    /// `/diffusion/<callsign or ID>/`.
    Diffusion,
    /// A commit monogram, which names the repository by callsign or ID.
    Commit,
    /// A request parameter (`repositoryPHID`), any identifier, without
    /// the canonical redirect (the Ajax endpoints of PHP's forms).
    Parameter,
}

/// A page of a repository: the viewer, the repository and the branch,
/// path and commit of the URI (`DiffusionRequest`).
pub(crate) struct Context {
    scope: Scope,
    repository: Repository,
    drequest: DiffusionRequest,
    branch: String,
    path: String,
    /// The symbolic commit of the URI, if any.
    commit: Option<String>,
    /// The `$line` of the URI, if any.
    line: Option<String>,
    /// The request's path and query, for the shell.
    current: String,
}

/// `getStableCommit()` with `getSymbolicType()`.
pub(crate) struct Stable {
    hash: String,
    kind: String,
}

impl Context {
    /// `loadDiffusionContext()`: the repository the viewer asked for, or
    /// why there is no page.
    async fn load<S: WebState>(
        state: &S,
        viewer: &WebUser,
        prefix: Prefix,
        identifier: &str,
        blob: Option<Blob>,
        uri: &Uri,
    ) -> Result<Self, Box<Response>> {
        Self::load_of(state, viewer, (prefix, identifier), blob, uri, false).await
    }

    /// [`Self::load()`] for the management and edit pages, which run no
    /// VCS command: Mercurial repositories too.
    async fn load_without_commands<S: WebState>(
        state: &S,
        viewer: &WebUser,
        (prefix, identifier): (Prefix, &str),
        uri: &Uri,
    ) -> Result<Self, Box<Response>> {
        Self::load_of(state, viewer, (prefix, identifier), None, uri, true).await
    }

    async fn load_of<S: WebState>(
        state: &S,
        viewer: &WebUser,
        (prefix, identifier): (Prefix, &str),
        blob: Option<Blob>,
        uri: &Uri,
        without_commands: bool,
    ) -> Result<Self, Box<Response>> {
        let repository = load_repository(state, viewer, prefix, identifier, uri).await?;
        let hg = without_commands && repository.vcs == "hg";
        if repository.vcs != "git" && !hg {
            return Err(Box::new(crate::fallback_response("Mercurial repositories")));
        }
        let blob = blob.unwrap_or_default();
        let scope = Scope::new(state, viewer);
        let mut params = Map::new();
        params.insert("repository".to_owned(), json!(repository.phid.as_str()));
        params.insert("branch".to_owned(), json!(blob.branch));
        params.insert("path".to_owned(), json!(blob.path));
        params.insert("commit".to_owned(), json!(blob.commit));
        let request = scope.request_with(params);
        let drequest = if without_commands {
            DiffusionRequest::from_query_without_commands(&request).await
        } else {
            DiffusionRequest::from_query(&request).await
        }
        .map_err(|error| Box::new(method_error(error).into_response()))?;
        let branch = drequest
            .branch()
            .map_err(|error| Box::new(method_error(error).into_response()))?;
        Ok(Self {
            scope,
            repository,
            drequest,
            branch,
            path: blob.path.unwrap_or_default(),
            commit: blob.commit,
            line: blob.line,
            current: uri
                .path_and_query()
                .map_or("/", |path| path.as_str())
                .to_owned(),
        })
    }

    /// `callConduitWithDiffusionRequest()`: `method` with `params`, and the
    /// repository and branch of the page where the method takes them.
    async fn call(&self, method: &dyn Method, params: Value) -> Result<Value, PageError> {
        self.call_as(method, params, phab_auth::Writes::Skipped)
            .await
    }

    /// [`Self::call()`] for the methods which write on a read pathway
    /// (`diffusion.rawdiffquery` stores its file, unguarded).
    async fn call_as(
        &self,
        method: &dyn Method,
        params: Value,
        writes: phab_auth::Writes,
    ) -> Result<Value, PageError> {
        self.execute(method, params, writes)
            .await?
            .map_err(|error| self.page_error(error, false))
    }

    /// [`Self::call_as()`] in a controller which catches none of the
    /// method's exceptions: a Git command's `CommandException` is PHP's
    /// unhandled exception page.
    async fn call_uncaught(
        &self,
        method: &dyn Method,
        params: Value,
        writes: phab_auth::Writes,
    ) -> Result<Value, PageError> {
        self.execute(method, params, writes)
            .await?
            .map_err(|error| self.page_error(error, true))
    }

    /// What the pages do with a method's `error`: a working copy neither
    /// host has and the Git commands which fail (PHP's exception pages)
    /// are PHP's, unless `uncaught` names a controller which lets
    /// `CommandException` through.
    fn page_error(&self, error: MethodError, uncaught: bool) -> PageError {
        match error {
            MethodError::Conduit {
                info: Some(info), ..
            } if self.drequest.copy.missing_on_both_hosts()
                && info == self.drequest.copy.missing_message() =>
            {
                PageError::Fallback(phab_app_diffusion::git::NOT_ON_THIS_HOST)
            }
            MethodError::Conduit {
                code,
                info: Some(info),
            } if code == "ERR-CONDUIT-CORE" && info.starts_with("Command failed with error #") => {
                if uncaught {
                    // `DiffusionController::handleRequest()` required the
                    // repository's CSS before the controller raised it.
                    let mut controller = crate::error_pages::Controller::new(
                        &dialogs::DIFFUSION_DIALOG,
                        "/diffusion/",
                    );
                    controller.required = CONTEXT_RESOURCES;
                    crate::error_pages::Unhandled::raised("CommandException", &info, controller)
                } else {
                    PageError::Fallback("a Git command which fails")
                }
            }
            other => method_error(other),
        }
    }

    /// `method` with `params` and the page's repository and branch.
    async fn execute(
        &self,
        method: &dyn Method,
        params: Value,
        writes: phab_auth::Writes,
    ) -> Result<Result<Value, MethodError>, PageError> {
        let Value::Object(mut params) = params else {
            return Err(harbormaster::internal(std::io::Error::other(
                "parameters which are not a map",
            )));
        };
        let takes = method.params();
        if takes.contains(&"repository") {
            params
                .entry("repository")
                .or_insert_with(|| json!(self.repository.phid.as_str()));
        }
        if takes.contains(&"branch") {
            params.entry("branch").or_insert_with(|| json!(self.branch));
        }
        let mut request = self.scope.request_with(params);
        request.writes = writes;
        Ok(method.execute(&request).await)
    }

    /// `DiffusionCommitController::buildRawDiffResponse()`: the raw diff
    /// of `commit` stored by `diffusion.rawdiffquery` (a temporary file
    /// attached to the repository), and a redirect to it. Left to PHP
    /// before anything is written: viewers who can't see Files (PHP
    /// stores the file, then fails to load it) and what the method leaves
    /// to PHP or refuses (PHP's exception page).
    async fn raw_diff<S: WebState>(
        &self,
        state: &S,
        viewer: &WebUser,
        headers: &HeaderMap,
        commit: &str,
    ) -> Result<Response, PageError> {
        let files = crate::viewer::can_view_applications(
            state,
            &viewer.user.viewer(),
            &["PhabricatorFilesApplication"],
        )
        .await?;
        if files.first() != Some(&true) {
            return Err(PageError::Fallback(
                "raw diffs for viewers who can't see Files",
            ));
        }
        if state.config().is_read_only() {
            return Err(PageError::Fallback("writes on a read-only install"));
        }
        let method = phab_app_diffusion::query::Query(
            phab_app_diffusion::raw_diff_query::RawDiffQuery::new(
                state.mime_command().map(Arc::new),
            ),
        );
        let answer = self
            .call_uncaught(
                &method,
                json!({"commit": commit, "path": null}),
                phab_auth::Writes::Allowed,
            )
            .await
            .map_err(|error| match error {
                error @ (PageError::Fallback(_) | PageError::Unhandled(_)) => error,
                _ => PageError::Fallback("raw diffs the method refuses"),
            })?;
        let Some(phid) = answer.get("filePHID").and_then(Value::as_str) else {
            return Err(PageError::Fallback("raw diffs too large or too slow"));
        };
        let request = self.scope.request();
        let candidates =
            phab_app_files::load_by_phids(state.database(), &[phab_core::Phid::new(phid)]).await?;
        let file = phab_app_files::search::visible_files_with(
            &request,
            candidates,
            &phab_app_files::search::OtherObjects::default(),
        )
        .await
        .map_err(method_error)?
        .pop()
        .ok_or_else(|| {
            harbormaster::internal(std::io::Error::other(format!(
                "Failed to load file (\"{phid}\") returned by \"diffusion.rawdiffquery\"."
            )))
        })?;
        Ok(crate::raw_diff::redirect_to_file(state, headers, &file))
    }

    /// `getStableCommit()`, and how the symbolic commit resolved
    /// (`getSymbolicType()`): `commit`, `branch` or `tag`.
    async fn stable(&self) -> Result<Stable, PageError> {
        if let Some(commit) = &self.commit
            && commit.len() == 40
            && commit
                .bytes()
                .all(|byte| matches!(byte, b'a'..=b'f' | b'0'..=b'9'))
        {
            return Ok(Stable {
                hash: commit.clone(),
                kind: "commit".to_owned(),
            });
        }
        let candidates = self.ref_candidates().await?;
        // chooseBestRefMatch(): the first open one.
        let best = candidates
            .first()
            .ok_or(PageError::Fallback("a ref which doesn't exist"))?;
        Ok(Stable {
            hash: best
                .get("identifier")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned(),
            kind: best
                .get("type")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned(),
        })
    }

    /// `queryStableCommit()` then `chooseBestRefMatch()`'s candidates: the
    /// matches of the symbolic commit, or else of the branch, without the
    /// closed branches (unless every match is one).
    async fn ref_candidates(&self) -> Result<Vec<Value>, PageError> {
        self.ref_candidates_of(true).await
    }

    /// [`Self::ref_candidates()`]; without `guarded`, the refs of a working
    /// copy neither host has are resolved as PHP does (from the caches
    /// alone) rather than left to PHP.
    async fn ref_candidates_of(&self, guarded: bool) -> Result<Vec<Value>, PageError> {
        let (reference, types) = match self.commit.as_deref().filter(|commit| !commit.is_empty()) {
            Some(commit) => (commit.to_owned(), Vec::new()),
            None => (self.branch.clone(), vec![BRANCH.to_owned()]),
        };
        let mut resolved = if guarded {
            self.resolve_refs(std::slice::from_ref(&reference), &types)
                .await?
        } else {
            self.drequest
                .resolve_refs(
                    &self.scope.request(),
                    std::slice::from_ref(&reference),
                    &types,
                )
                .await
                .map_err(method_error)?
        };
        let matches: Vec<Value> = resolved
            .shift_remove(&phab_app_diffusion::php::Key::from_text(&reference))
            .unwrap_or_default()
            .iter()
            .map(|(_, info)| info.clone())
            .collect();
        let open: Vec<Value> = matches
            .iter()
            .filter(|info| {
                !(info.get("type").and_then(Value::as_str) == Some(BRANCH)
                    && info.get("closed").is_some_and(phab_core::php::is_truthy))
            })
            .cloned()
            .collect();
        Ok(if open.is_empty() { matches } else { open })
    }

    /// `DiffusionRequest::resolveRefs()` for the pages. A working copy
    /// neither host has resolves nothing in PHP (`hasLocalWorkingCopy()`),
    /// and its controllers then raise their own exceptions: left to PHP.
    pub(crate) async fn resolve_refs(
        &self,
        references: &[String],
        types: &[String],
    ) -> Result<phab_app_diffusion::refs::Resolved, PageError> {
        if !self.drequest.copy.has_local().map_err(method_error)? {
            return Err(PageError::Fallback(
                phab_app_diffusion::git::NOT_ON_THIS_HOST,
            ));
        }
        self.drequest
            .resolve_refs(&self.scope.request(), references, types)
            .await
            .map_err(method_error)
    }

    /// `getRefAlternatives()`: the candidates of the page's ref when there
    /// are several (none for a full hash, or a ref which doesn't exist).
    async fn ref_alternatives(&self) -> Result<Vec<Value>, PageError> {
        if let Some(commit) = &self.commit
            && commit.len() == 40
            && commit
                .bytes()
                .all(|byte| matches!(byte, b'a'..=b'f' | b'0'..=b'9'))
        {
            return Ok(Vec::new());
        }
        // PHP's `getRefAlternatives()` swallows the
        // `DiffusionRefNotFoundException` of a ref which resolves to
        // nothing, as every ref not cached does in a working copy neither
        // host has.
        let candidates = self.ref_candidates_of(false).await?;
        Ok(if candidates.len() > 1 {
            candidates
        } else {
            Vec::new()
        })
    }

    /// `getCommit()`: the symbolic commit, or the stable one.
    async fn commit(&self) -> Result<String, PageError> {
        // `getCommit()`: a falsy symbolic commit ("" or "0") falls back to
        // the stable commit.
        match &self.commit {
            Some(commit) if phab_core::php::is_truthy_str(commit) => Ok(commit.clone()),
            _ => Ok(self.stable().await?.hash),
        }
    }

    /// `DiffusionRequest::generateURI()`: `target` with the page's path,
    /// branch and symbolic commit where it has none.
    fn uri(&self, action: &str, target: Link<'_>) -> String {
        uri::generate(
            &self.repository,
            action,
            Target {
                path: target.path.unwrap_or(&self.path),
                branch: target.branch.unwrap_or(&self.branch),
                commit: target
                    .commit
                    .unwrap_or_else(|| self.commit.as_deref().unwrap_or("")),
                line: target.line.unwrap_or(""),
            },
        )
    }

    /// `generateURI()` of the `compare` action: `head`, or else the page's
    /// symbolic commit (as `commit`) or branch (as `head`), and `against`.
    fn compare_uri(&self, head: Option<&str>, against: Option<&str>) -> String {
        let mut query = form_urlencoded::Serializer::new(String::new());
        match (head, self.commit.as_deref()) {
            (Some(head), _) if !head.is_empty() => {
                query.append_pair("head", head);
            }
            (_, Some(commit)) if !commit.is_empty() => {
                query.append_pair("commit", commit);
            }
            _ if !self.branch.is_empty() => {
                query.append_pair("head", &self.branch);
            }
            _ => {}
        }
        if let Some(against) = against.filter(|against| !against.is_empty()) {
            query.append_pair("against", against);
        }
        let query = query.finish();
        let base = self.uri("compare", Link::default());
        if query.is_empty() {
            base
        } else {
            format!("{base}?{query}")
        }
    }

    /// The default branch (`getDefaultBranch()`).
    fn default_branch(&self) -> String {
        self.repository.default_branch().unwrap_or_default()
    }

    /// `renderBranchTag()`.
    fn branch_tag(&self) -> Tag {
        Tag {
            text: truncate(&self.branch, 24),
            href: None,
            icon: None,
            outline: true,
        }
    }

    /// `renderCommitHashTag()`.
    fn commit_tag(&self, stable: &Stable) -> Tag {
        Tag {
            text: local_name(&self.repository, &stable.hash),
            href: Some(self.repository.commit_uri(&stable.hash)),
            icon: None,
            outline: false,
        }
    }

    /// `renderSymbolicCommit()`.
    fn symbolic_tag(&self) -> Option<Tag> {
        self.commit.as_ref().map(|commit| Tag {
            text: truncate(commit, 24),
            href: None,
            icon: Some("fa-tag"),
            outline: false,
        })
    }

    /// `buildTabsView()`.
    fn tabs(&self, selected: &str) -> Vec<Tab> {
        [
            ("code", "Code", "fa-code", "browse"),
            ("branch", "Branches", "fa-code-fork", "branches"),
            ("tags", "Tags", "fa-tags", "tags"),
            ("history", "History", "fa-history", "history"),
        ]
        .into_iter()
        .map(|(key, name, icon, action)| Tab {
            name,
            icon,
            href: self.uri(action, Link::default()),
            selected: key == selected,
        })
        .collect()
    }

    /// `renderPathLinks()`: the repository and each directory of the path,
    /// linked to `action`.
    fn path_links_html(&self, action: &str) -> String {
        let divider = "<span class=\"path-divider\">/</span>";
        let name = diff_html::escape(&self.repository.display_name());
        let parts: Vec<&str> = self
            .path
            .trim_matches('/')
            .split('/')
            .filter(|part| !part.is_empty() && *part != "0")
            .collect();
        if parts.is_empty() {
            return format!("{name}{divider}");
        }
        let root = self.uri(
            action,
            Link {
                path: Some(""),
                ..Link::default()
            },
        );
        let mut html = format!(
            "<a href=\"{}\">{name}</a>{divider}",
            diff_html::escape(&root)
        );
        let mut accumulated = String::new();
        for (index, part) in parts.iter().enumerate() {
            accumulated = format!("{accumulated}/{part}");
            if index + 1 == parts.len() {
                html.push_str(&diff_html::escape(part));
            } else {
                let href = self.uri(
                    action,
                    Link {
                        path: Some(&format!("{accumulated}/")),
                        ..Link::default()
                    },
                );
                let _ = write!(
                    html,
                    "<a href=\"{}\">{}</a>{divider}",
                    diff_html::escape(&href),
                    diff_html::escape(part)
                );
            }
        }
        html
    }

    /// The page's title: its parts and the repository's display name.
    fn title(&self, first: &str) -> String {
        format!("{first} · {}", self.repository.display_name())
    }

    fn shell<S: WebState>(&self, state: &S, viewer: &WebUser, title: &str) -> crate::Shell {
        crate::Shell::for_user(state.config(), viewer, title, &self.current)
    }
}

/// The policy exception of a repository the viewer can't see, which
/// `DiffusionRequest::newFromDictionary()` raises after
/// `loadDiffusionContext()` required the repository's styles, or for its
/// space.
/// The first half of `loadDiffusionContext()`: the repository the viewer
/// asked for (`DiffusionRequest::newFromDictionary()`), its 404 or policy
/// exception, and the redirect to its canonical path
/// (`getCanonicalPath()`).
async fn load_repository<S: WebState>(
    state: &S,
    viewer: &WebUser,
    prefix: Prefix,
    identifier: &str,
    uri: &Uri,
) -> Result<Repository, Box<Response>> {
    viewer
        .require_application(state, APPLICATION)
        .await
        .map_err(|error| Box::new(error.into_response()))?;
    let identifier = match prefix {
        Prefix::Source => identifier.strip_suffix(".git").unwrap_or(identifier),
        Prefix::Parameter => identifier,
        Prefix::Diffusion | Prefix::Commit => {
            let callsign =
                !identifier.is_empty() && identifier.bytes().all(|byte| byte.is_ascii_uppercase());
            let id = identifier.starts_with(|first: char| ('1'..='9').contains(&first))
                && identifier.bytes().all(|byte| byte.is_ascii_digit());
            if !callsign && !id {
                return Err(Box::new(crate::fallback_response(
                    "a Diffusion page not ported",
                )));
            }
            identifier
        }
    };
    let database = state.database();
    let found = repository::load_by_identifiers(database, &[identifier.to_owned()])
        .await
        .map_err(|error| Box::new(PageError::from(error).into_response()))?;
    let Some(found) = found.into_values().next() else {
        // `loadDiffusionContext()` required the repository's styles.
        return Err(Box::new(crate::error_pages::not_found_requiring(
            CONTEXT_RESOURCES,
        )));
    };
    let visible = repository::visible(
        database,
        state.config(),
        &viewer.user.viewer(),
        vec![found.clone()],
        state.now(),
    )
    .await
    .map_err(|error| Box::new(harbormaster::internal(error).into_response()))?
    .pop();
    // `DiffusionRequest::newFromDictionary()` raises the policy
    // exception, after `loadDiffusionContext()` required the styles.
    let Some(repository) = visible else {
        return Err(Box::new(
            view_rejection(state, &viewer.user.viewer(), &found)
                .await
                .into_response(),
        ));
    };

    // getCanonicalPath(): the repository's own prefix, then what follows
    // the identifier without its leading slashes (`getPathURI()`).
    if matches!(prefix, Prefix::Source | Prefix::Diffusion) {
        let segment = match prefix {
            Prefix::Source => "source",
            _ => "diffusion",
        };
        let raw = uri.path();
        if let Some(rest) = raw.strip_prefix(&format!("/{segment}/")) {
            let suffix = rest.find('/').map_or("", |slash| &rest[slash..]);
            let canonical = format!("{}{}", repository.uri(), suffix.trim_start_matches('/'));
            if canonical != raw {
                return Err(Box::new(redirect(state.config(), &canonical)));
            }
        }
    }
    Ok(repository)
}

/// The policy exception of a repository the viewer sees but can't edit
/// (`rejectObject()` for `CAN_EDIT`), as `controller` raises it: titled
/// after its handle's name, its monogram; repositories have no special
/// rules, and the viewer, who sees the repository, sees its space.
pub(crate) async fn edit_rejection<S: WebState>(
    state: &S,
    viewer: &WebUser,
    repository: &Repository,
    controller: crate::error_pages::Controller,
) -> PageError {
    let edit_policy = repository
        .subject()
        .policies
        .get(&phab_policy::Capability::EDIT)
        .cloned()
        .unwrap_or_default();
    crate::error_pages::edit_rejection(
        state,
        viewer,
        (&repository.monogram(), &edit_policy),
        &[],
        controller,
    )
    .await
}

async fn view_rejection<S: WebState>(
    state: &S,
    viewer: &phab_policy::Viewer,
    repository: &Repository,
) -> PageError {
    let subject = repository.subject();
    let view_policy = subject
        .policies
        .get(&phab_policy::Capability::VIEW)
        .filter(|policy| !policy.is_empty())
        .map_or("users", String::as_str);
    let space = subject.space.clone().flatten();
    crate::error_pages::view_rejection_in_space(
        state,
        viewer,
        space.as_ref(),
        ("Repository", view_policy),
        &[],
        crate::error_pages::Controller::new(&dialogs::DIFFUSION_DIALOG, "/diffusion/")
            .requiring(&["diffusion-repository-css"]),
    )
    .await
}

/// What a generated URI changes from the page's (`null` keeps it).
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct Link<'a> {
    path: Option<&'a str>,
    branch: Option<&'a str>,
    commit: Option<&'a str>,
    line: Option<&'a str>,
}

/// A `PHUITagView` of a header.
pub(crate) struct Tag {
    pub(crate) text: String,
    pub(crate) href: Option<String>,
    pub(crate) icon: Option<&'static str>,
    /// `TYPE_OUTLINE`, for branches.
    pub(crate) outline: bool,
}

/// A tab of `buildTabsView()`.
pub(crate) struct Tab {
    pub(crate) name: &'static str,
    pub(crate) icon: &'static str,
    pub(crate) href: String,
    pub(crate) selected: bool,
}

/// The pager of a list (`PHUIPagerView`): the links to the pages around
/// the page.
#[derive(Default)]
pub(crate) struct Pager {
    pub(crate) previous: Option<String>,
    pub(crate) next: Option<String>,
}

impl Pager {
    /// The links of a page at `offset` which found `found` results for a
    /// limit of one more than the page size; the results are cut to the
    /// page (`sliceResults()`).
    fn slice<T>(offset: i64, base: &str, results: &mut Vec<T>) -> Self {
        let size = usize::try_from(PAGE_SIZE).unwrap_or(usize::MAX);
        let more = results.len() > size;
        results.truncate(size);
        let link = |offset: i64| {
            if offset == 0 {
                base.to_owned()
            } else {
                let separator = if base.contains('?') { '&' } else { '?' };
                format!("{base}{separator}offset={offset}")
            }
        };
        Self {
            previous: (offset > 0).then(|| link((offset - PAGE_SIZE).max(0))),
            next: more.then(|| link(offset + PAGE_SIZE)),
        }
    }
}

/// `formatCommitName($hash, $local = true)`: the hash cut to 12
/// characters.
fn local_name(repository: &Repository, hash: &str) -> String {
    if repository.vcs == "git" || repository.vcs == "hg" {
        hash.get(..12).unwrap_or(hash).to_owned()
    } else {
        hash.to_owned()
    }
}

/// `PhutilUTF8StringTruncator` to `glyphs` characters, with an ellipsis.
fn truncate(text: &str, glyphs: usize) -> String {
    if text.chars().count() <= glyphs {
        return text.to_owned();
    }
    let mut cut: String = text.chars().take(glyphs - 1).collect();
    cut.push('…');
    cut
}

/// A `302` to `location`: local paths made absolute with the base URI, as
/// `AphrontRedirectResponse` does.
pub(crate) fn redirect(config: &phab_core::Config, location: &str) -> Response {
    let location = if location.starts_with('/') {
        config.uri(location).unwrap_or_else(|_| location.to_owned())
    } else {
        location.to_owned()
    };
    let mut response = StatusCode::FOUND.into_response();
    if let Ok(location) = HeaderValue::from_str(&location) {
        response.headers_mut().insert(header::LOCATION, location);
    }
    response
}

/// The pager offset of a query string, the only parameter the pages read;
/// any other one is something PHP does (searches, views, blame...).
fn offset(query: Option<&str>) -> Result<i64, PageError> {
    let mut offset = 0;
    for (key, value) in form_urlencoded::parse(query.unwrap_or_default().as_bytes()) {
        match key.as_ref() {
            "offset" if value.is_empty() => {}
            "offset" if value.bytes().all(|byte| byte.is_ascii_digit()) => {
                offset = value
                    .parse()
                    .map_err(|_| PageError::Fallback("an unusual offset"))?;
            }
            _ => return Err(PageError::Fallback("a query string the pages don't read")),
        }
    }
    Ok(offset)
}

/// Whether the commit page is asked for its raw diff (`?diff=`, truthy
/// for `getStr()`: the last value, neither empty nor `0`); PHP reads it
/// before anything else, so the other parameters don't matter.
fn raw_diff_requested(query: Option<&str>) -> Result<bool, PageError> {
    let mut requested = false;
    for (key, value) in form_urlencoded::parse(query.unwrap_or_default().as_bytes()) {
        if key == "diff" {
            requested = phab_core::php::is_truthy_str(&value);
        } else if key.starts_with("diff[") {
            return Err(PageError::Fallback("a query string the pages don't read"));
        }
    }
    Ok(requested)
}

/// The parameters of an endpoint loaded by scripts: `JX.Request` and
/// Rust's pages add `__ajax__` (and PHP's `__metablock__`), which change
/// nothing of the answer.
fn ajax_params(query: Option<&str>) -> Vec<(String, String)> {
    let mut params = Vec::new();
    for (key, value) in form_urlencoded::parse(query.unwrap_or_default().as_bytes()) {
        match key.as_ref() {
            "__ajax__" | "__metablock__" | "__wflow__" => {}
            _ => params.push((key.into_owned(), value.into_owned())),
        }
    }
    params
}

/// A request to a repository URI.
struct RepositoryRequest {
    uri: Uri,
    /// The style of the pages.
    style: Style,
    headers: HeaderMap,
    query: Option<String>,
    /// The body of a `POST`.
    body: Option<Bytes>,
}

/// The `paths` and CSRF token of a `lastmodified/` request, from its
/// query string and body; the token of the `X-Phabricator-Csrf` header
/// when the body has none (`validateCSRF()`, [`crate::workflow::csrf_token_of()`]),
/// as `JX.Workflow` sends it.
fn lastmodified_params(request: &RepositoryRequest) -> (Option<String>, String) {
    let mut paths = None;
    let mut token = None;
    let body = request.body.as_deref().unwrap_or_default();
    for pairs in [
        form_urlencoded::parse(request.query.as_deref().unwrap_or_default().as_bytes()),
        form_urlencoded::parse(body),
    ] {
        for (key, value) in pairs {
            match key.as_ref() {
                "paths" => paths = Some(value.into_owned()),
                "__csrf__" => token = Some(value.into_owned()),
                _ => {}
            }
        }
    }
    let token = crate::workflow::csrf_token_of(token.as_deref(), &request.headers).to_owned();
    (paths, token)
}

/// Whether `<action>/<blob>` of a repository URI is a route of a
/// controller PHP shows only to users (`shouldAllowPublic()` false), as
/// `PhabricatorDiffusionApplication::getRoutes()` matches it (a leaf
/// route consumes the whole path): `pathtree/<blob>`
/// (`DiffusionPathTreeController`), `uri/view/<id>/`, `uri/disable/<id>/`
/// and `uri/<edit route>` (the URI controllers), `edit/activate/`,
/// `edit/delete/`, `edit/update/` and `edit/publish/`. Other paths are
/// `DiffusionRepositoryDefaultController`'s, which is public.
fn users_only_route(action: &str, blob: &str) -> bool {
    match action {
        "pathtree" => true,
        "uri" => {
            if let Some(rest) = blob
                .strip_prefix("view/")
                .or_else(|| blob.strip_prefix("disable/"))
            {
                return rest.strip_suffix('/').is_some_and(|id| {
                    !id.is_empty() && id.bytes().all(|byte| byte.is_ascii_digit())
                });
            }
            blob.strip_prefix("edit/").is_some_and(is_edit_route)
        }
        "edit" => matches!(blob, "activate/" | "delete/" | "update/" | "publish/"),
        _ => false,
    }
}

/// The edit forms PHP shows only to users (`shouldAllowPublic()` false)
/// at a route with an ID (`[0-9]\d*`: commit and identity edits, the
/// repository picture): a logged-out visitor gets the login page
/// `willBeginExecution()` delegates to; at another ID PHP's routes don't
/// match (its 404), which PHP answers.
pub(crate) fn require_login_at(viewer: &WebUser, id: &str) -> Result<(), PageError> {
    if viewer.is_anonymous() {
        if !id.is_empty() && id.bytes().all(|byte| byte.is_ascii_digit()) {
            viewer.require_login()?;
        }
        viewer.require_logged_in()?;
    }
    Ok(())
}

/// The editor's actions of `getEditRoutePattern()` (`editAction`).
pub(crate) const EDIT_ACTIONS: [&str; 5] =
    ["parameters", "nodefault", "nocreate", "nomanage", "comment"];

/// Diffusion's pages PHP shows only to users (`shouldAllowPublic()`
/// false), which Rust doesn't draw: symbol pages (`DiffusionSymbolController`;
/// the sync logs are [`sync_log`]'s). A logged-out visitor gets the
/// login page `willBeginExecution()` delegates to before anything else;
/// users get PHP's page.
async fn users_only(
    crate::viewer::PublicViewer(viewer): crate::viewer::PublicViewer,
) -> Result<axum::response::Response, PageError> {
    viewer.require_login()?;
    Err(PageError::Fallback("Diffusion pages Rust doesn't draw"))
}

/// Repository creation (`DiffusionRepositoryEditController` without an
/// ID: `edit/`, its `?vcs=` pages, forms and actions): after the login
/// page of visitors, `requireApplicationCapability()` of "Can Create
/// Repositories" before anything else, whose policy exception Rust draws
/// for the users who lack it (a `GET`: posts stay PHP's); users who may
/// create repositories get [`create`]'s pages at `edit/` and
/// `edit/form/default/` (the actions and other forms are PHP's).
pub(crate) async fn creation<S: WebState>(
    State(state): State<Arc<S>>,
    crate::viewer::PublicViewer(viewer): crate::viewer::PublicViewer,
    (style, uri, headers): (crate::style::Style, axum::http::Uri, axum::http::HeaderMap),
    body: axum::body::Bytes,
) -> Result<axum::response::Response, PageError> {
    creation_rejection(&*state, &viewer, &body).await?;
    let path = uri.path();
    if style != crate::style::Style::Phabricator {
        return Err(PageError::Fallback("Diffusion pages Rust doesn't draw"));
    }
    if path != "/diffusion/edit/" && path != "/diffusion/edit/form/default/" {
        return Err(PageError::Fallback("Diffusion pages Rust doesn't draw"));
    }
    create::render(&*state, &viewer, &headers, path, uri.query()).await
}

/// What [`creation()`] answers before the form: the login page of
/// visitors, posts left to PHP, then the capability's policy exception.
pub(crate) async fn creation_rejection<S: WebState>(
    state: &S,
    viewer: &WebUser,
    body: &[u8],
) -> Result<(), PageError> {
    viewer.require_login()?;
    if !body.is_empty() {
        return Err(PageError::Fallback("Diffusion pages Rust doesn't draw"));
    }
    viewer.require_application(state, APPLICATION).await?;
    let capability = ("diffusion.create", phab_policy::POLICY_ADMIN);
    if !crate::favorites::has_application_capability(
        state,
        &viewer.user.viewer(),
        APPLICATION,
        capability,
    )
    .await?
    {
        return Err(crate::error_pages::application_rejection(
            state,
            viewer,
            (APPLICATION, "Diffusion"),
            capability,
            (
                "Can Create Repositories",
                "You do not have permission to create new repositories.",
            ),
            crate::error_pages::Controller::new(&dialogs::DIFFUSION_DIALOG, "/diffusion/"),
        )
        .await);
    }
    Ok(())
}

/// `/diffusion/identity/edit/<id>/<action>`: the identity forms of
/// `getEditRoutePattern()` (`form/<key>/`) give a logged-out visitor the
/// login page (`DiffusionIdentityEditController` is for users); a user's
/// `GET` of the builtin form (`form/default/`) is the creation form
/// ([`identity_edit::create()`], posting to its own path); the rest is
/// PHP's.
async fn identity_edit_actions<S: WebState>(
    state: State<Arc<S>>,
    crate::viewer::PublicViewer(viewer): crate::viewer::PublicViewer,
    axum::extract::Path((id, action)): axum::extract::Path<(String, String)>,
    (method, uri, headers): (axum::http::Method, Uri, HeaderMap),
    body: Bytes,
) -> Result<axum::response::Response, PageError> {
    let form = id == "form"
        && action
            .strip_suffix('/')
            .is_some_and(|key| !key.is_empty() && !key.contains('/'));
    if form {
        viewer.require_login()?;
        if action == "default/" && method == axum::http::Method::GET && body.is_empty() {
            return identity_edit::create(state, viewer, method, uri, headers, body).await;
        }
    }
    Err(PageError::Fallback("identity edit actions"))
}

/// Whether PHP's routes take `identifier` for a repository's routes:
/// `/diffusion/` takes a callsign (`[A-Z]+`) or an ID (`[1-9]\d*`),
/// `/source/` any short name.
fn routed_identifier(prefix: Prefix, identifier: &str) -> bool {
    match prefix {
        Prefix::Source => !identifier.is_empty(),
        Prefix::Diffusion => {
            (!identifier.is_empty() && identifier.bytes().all(|byte| byte.is_ascii_uppercase()))
                || (identifier.starts_with(|first: char| ('1'..='9').contains(&first))
                    && identifier.bytes().all(|byte| byte.is_ascii_digit()))
        }
        Prefix::Commit | Prefix::Parameter => false,
    }
}

/// Whether `path` is all of `getEditRoutePattern()` after its base:
/// `(?:(?P<id>[0-9]\d*)/)?(?:(?:parameters|nodefault|nocreate|nomanage|comment)/|(?:form/[^/]+/)?(?:page/[^/]+/)?)?`.
fn is_edit_route(path: &str) -> bool {
    let mut segments: Vec<&str> = match path.strip_suffix('/') {
        None if path.is_empty() => return true,
        None => return false,
        Some(path) => path.split('/').collect(),
    };
    if segments
        .first()
        .is_some_and(|id| !id.is_empty() && id.bytes().all(|byte| byte.is_ascii_digit()))
    {
        segments.remove(0);
    }
    match segments.as_slice() {
        [] | ["parameters" | "nodefault" | "nocreate" | "nomanage" | "comment"] => true,
        ["form" | "page", key] => !key.is_empty(),
        ["form", form, "page", page] => !form.is_empty() && !page.is_empty(),
        _ => false,
    }
}

/// The page of a repository URI: its action, and the blob after it.
#[allow(clippy::too_many_lines)]
async fn dispatch<S: WebState>(
    state: Arc<S>,
    viewer: WebUser,
    prefix: Prefix,
    identifier: &str,
    rest: &str,
    request: RepositoryRequest,
) -> Result<Response, PageError> {
    if default::is_catch_all(Some(rest)) {
        viewer.require_logged_in()?;
        return default::redirect_to_repository(state, viewer, prefix, identifier, &request).await;
    }
    let uri = &request.uri;
    let query = request.query.as_deref();
    // PHP's routes end each action with a slash.
    let Some((action, blob)) = rest.split_once('/').or(rest.is_empty().then_some(("", ""))) else {
        return Err(PageError::Fallback("a Diffusion page not ported"));
    };
    let action = match action {
        "" | "repository" if rest.is_empty() || action == "repository" => "repository",
        "browse" | "history" | "branches" | "tags" | "commit" | "blame" | "lastmodified"
        | "change" | "compare" | "pathtree" | "manage" | "clone" | "refs" | "lint" | "document"
        | "diff" | "uri" | "edit" => action,
        _ => return Err(PageError::Fallback("a Diffusion page not ported")),
    };
    // A logged-out visitor posts only the Ajax requests of the file and
    // directory pages; PHP answers their other posts.
    if viewer.is_anonymous()
        && request.body.is_some()
        && !matches!(action, "blame" | "document" | "lastmodified")
    {
        viewer.require_logged_in()?;
    }
    // The controllers PHP shows only to users (`shouldAllowPublic()`
    // false): a logged-out visitor's `GET` gets the login page
    // `willBeginExecution()` delegates to, before the repository loads.
    if viewer.is_anonymous()
        && request.body.is_none()
        && routed_identifier(prefix, identifier)
        && users_only_route(action, blob)
    {
        viewer.require_login()?;
    }
    // The "Manage" pages (`DiffusionRepositoryManagePanelsController`,
    // `manage/` and `manage/<panel>/`) are for users: a logged-out visitor
    // gets the login page `willBeginExecution()` delegates to.
    if viewer.is_anonymous()
        && action == "manage"
        && (blob.is_empty()
            || blob
                .strip_suffix('/')
                .is_some_and(|panel| !panel.is_empty() && !panel.contains('/')))
    {
        viewer.require_login()?;
    }
    // A logged-out visitor of a public install: the repository home,
    // browse, history, branches, tags, commit (and its branches and tags),
    // change, clone, compare, refs, lint and diff pages Rust draws in the
    // Phabricator style, and the blame, documents and last modified
    // columns the file and directory pages load, whose controllers are
    // public; the other pages are PHP's for them.
    if viewer.is_anonymous()
        && (request.style != Style::Phabricator
            || !matches!(
                action,
                "repository"
                    | "browse"
                    | "history"
                    | "branches"
                    | "tags"
                    | "commit"
                    | "change"
                    | "blame"
                    | "document"
                    | "lastmodified"
                    | "clone"
                    | "compare"
                    | "refs"
                    | "lint"
                    | "diff"
            ))
    {
        viewer.require_logged_in()?;
    }
    if request.body.is_some()
        && !matches!(
            action,
            "lastmodified" | "document" | "diff" | "uri" | "edit" | "blame"
        )
    {
        return Err(PageError::Fallback("a form post"));
    }
    let load = |blob: Option<Blob>| {
        let state = Arc::clone(&state);
        let viewer = viewer.clone();
        let uri = uri.clone();
        async move { Context::load(&*state, &viewer, prefix, identifier, blob, &uri).await }
    };
    if action == "commit" {
        // `commit/<hash>/` is the commit page, `commit/<hash>/branches/`
        // and `/tags/` fragments of it.
        let (hash, fragment) = match blob.trim_end_matches('/').split_once('/') {
            Some((hash, fragment)) if blob.ends_with('/') => (hash, Some(fragment)),
            Some(_) => return Err(PageError::Fallback("a Diffusion page not ported")),
            None => (blob.trim_end_matches('/'), None),
        };
        if hash.is_empty()
            || !hash
                .bytes()
                .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit())
        {
            return Err(PageError::Fallback("a Diffusion page not ported"));
        }
        if let Some(fragment) = fragment {
            if !matches!(fragment, "branches" | "tags") {
                return Err(PageError::Fallback("a Diffusion page not ported"));
            }
            if !ajax_params(query).is_empty() {
                return Err(PageError::Fallback("a query string the pages don't read"));
            }
            let blob = Blob {
                commit: Some(hash.to_owned()),
                ..Blob::default()
            };
            let context = match load(Some(blob)).await {
                Ok(context) => context,
                Err(response) => return Ok(*response),
            };
            return if fragment == "branches" {
                crate::error_pages::raised_on_public_page(
                    ajax::commit_branches(&context).await,
                    request.body.is_some(),
                )
            } else {
                ajax::commit_tags(&context).await
            };
        }
        let raw_diff = raw_diff_requested(query)?;
        if !raw_diff {
            offset(query)?;
        }
        let context = match load(None).await {
            Ok(context) => context,
            Err(response) => return Ok(*response),
        };
        if prefix != Prefix::Source && raw_diff {
            return crate::error_pages::raised_on_public_page(
                context
                    .raw_diff(&*state, &viewer, &request.headers, hash)
                    .await,
                request.body.is_some(),
            );
        }
        if prefix == Prefix::Source {
            return Ok(redirect(
                state.config(),
                &context.repository.commit_uri(hash),
            ));
        }
        if request.style == Style::Phabricator {
            return Box::pin(commit_page::render(
                &*state,
                &viewer,
                &request.headers,
                context,
                (hash, query, uri.path()),
            ))
            .await;
        }
        return commit::page(&*state, &viewer, context, hash.to_owned()).await;
    }
    if action == "manage" {
        let panel = match blob.split_once('/') {
            None if blob.is_empty() => None,
            Some((panel, "")) if !panel.is_empty() => Some(panel.to_owned()),
            _ => return Err(PageError::Fallback("a Diffusion page not ported")),
        };
        if query.is_some_and(|query| !query.is_empty()) {
            return Err(PageError::Fallback("a query string the pages don't read"));
        }
        let loaded =
            Context::load_without_commands(&*state, &viewer, (prefix, identifier), uri).await;
        let context = match loaded {
            Ok(context) => context,
            Err(response) => return Ok(*response),
        };
        if request.style == Style::Phabricator {
            return manage::phabricator(
                &*state,
                &viewer,
                &request.headers,
                context,
                panel.as_deref(),
            )
            .await;
        }
        return manage::page(&*state, &viewer, context, panel.as_deref()).await;
    }
    if action == "uri" || action == "edit" {
        // `uri/{view|disable}/<id>/` and `edit/<action>/`.
        let segments: Vec<&str> = blob.strip_suffix('/').unwrap_or("-/").split('/').collect();
        let id = match segments.as_slice() {
            [_, id] if !id.is_empty() && id.bytes().all(|byte| byte.is_ascii_digit()) => Some(
                id.parse::<i64>()
                    .map_err(|_| PageError::Fallback("an unusual URI ID"))?,
            ),
            _ => None,
        };
        let known = match (action, segments.as_slice(), id) {
            ("uri", ["view" | "disable" | "edit", _], Some(_)) | ("uri", ["edit"], None) => true,
            ("edit", [page], None) => matches!(*page, "activate" | "update" | "publish" | "delete"),
            _ => false,
        };
        if !known {
            return Err(PageError::Fallback("a Diffusion page not ported"));
        }
        let page = segments[0];
        if query.is_some_and(|query| !query.is_empty()) {
            return Err(PageError::Fallback("a query string the pages don't read"));
        }
        if page == "view" && request.body.is_some() {
            return Err(PageError::Fallback("a form post"));
        }
        let loaded =
            Context::load_without_commands(&*state, &viewer, (prefix, identifier), uri).await;
        let context = match loaded {
            Ok(context) => context,
            Err(response) => return Ok(*response),
        };
        let post = edit::Post {
            uri: request.uri.clone(),
            headers: request.headers.clone(),
            body: request.body.clone(),
        };
        return match (page, id) {
            ("view", Some(id)) => {
                let phabricator = (request.style == Style::Phabricator).then_some(&request.headers);
                uris::view(&*state, &viewer, context, id, phabricator).await
            }
            ("disable", Some(id)) => edit::disable_uri(&*state, &viewer, context, (id, post)).await,
            ("edit", Some(id)) => edit::edit_uri(&*state, &viewer, context, (id, post)).await,
            ("edit", None) if action == "uri" => {
                edit::create_uri(&*state, &viewer, context, post).await
            }
            _ => edit::repository(&*state, &viewer, context, (page, post)).await,
        };
    }
    if matches!(action, "clone" | "diff") && !blob.is_empty() {
        return Err(PageError::Fallback("a Diffusion page not ported"));
    }
    let parameters =
        crate::datasource::parameters(query, request.body.as_deref().unwrap_or_default());
    // `diff/` reads its blob from `ref`.
    let blob = match action {
        "diff" => parameters.get("ref").map_or("", String::as_str),
        _ => blob,
    };
    let blob = if blob.is_empty() {
        None
    } else {
        Some(uri::parse_blob(blob).ok_or(PageError::Fallback("a path PHP refuses"))?)
    };
    match action {
        "document" | "diff" => {
            let context = match load(blob).await {
                Ok(context) => context,
                Err(response) => return Ok(*response),
            };
            return if action == "document" {
                document::document(&*state, &viewer, &context, (&parameters, &request.headers))
                    .await
            } else {
                document::diff(state.config(), &context, &parameters)
            };
        }
        "lint" => {
            let context = match load(blob).await {
                Ok(context) => context,
                Err(response) => return Ok(*response),
            };
            if request.style == Style::Phabricator {
                return crate::error_pages::raised_on_public_page(
                    global::phabricator_repository_lint(&*state, &context, query).await,
                    request.body.is_some(),
                );
            }
            return global::repository_lint(&*state, &viewer, context, query).await;
        }
        "lastmodified" => {
            let (paths, token) = lastmodified_params(&request);
            // `DiffusionLastModifiedController` checks no token; a logged-out
            // visitor's answer is the public repository's, whatever the
            // session (`wip/logged-out-8`: without one, a crawler's post
            // gets PHP's anonymous session cookie). Users' invalid tokens
            // stay PHP's.
            if request.body.is_some()
                && !viewer.is_anonymous()
                && !viewer.is_valid_csrf_token(&token, state.now())?
            {
                return Err(PageError::Fallback("a request with an invalid CSRF token"));
            }
            // PHP loads the repository before it reads `paths`: a missing or
            // hidden one is its 404 or policy error whatever the paths are.
            let context = match load(blob).await {
                Ok(context) => context,
                Err(response) => return Ok(*response),
            };
            let paths = ajax::parse_paths(paths.as_deref())?;
            return ajax::last_modified(&*state, &context, &paths).await;
        }
        "blame" | "pathtree" => {
            if !ajax_params(query).is_empty() {
                return Err(PageError::Fallback("a query string the pages don't read"));
            }
            // `JX.Request` posts the blame of PHP's file pages.
            if let Some(body) = &request.body
                && (action != "blame"
                    || request.style != Style::Phabricator
                    || !ajax_params(std::str::from_utf8(body).ok()).is_empty())
            {
                return Err(PageError::Fallback("a form post"));
            }
            let context = match load(blob).await {
                Ok(context) => context,
                Err(response) => return Ok(*response),
            };
            return match action {
                "blame" if request.style == Style::Phabricator => {
                    blame_answer::render(
                        &*state,
                        &viewer,
                        &context,
                        (&request.headers, parameters.get("__metablock__")),
                    )
                    .await
                }
                "blame" => ajax::blame(&*state, &viewer, &context).await,
                _ => ajax::path_tree(&context).await,
            };
        }
        "compare" => {
            let context = match load(blob).await {
                Ok(context) => context,
                Err(response) => return Ok(*response),
            };
            if request.style == Style::Phabricator {
                return dialogs::compare(&*state, &viewer, &request.headers, context, query).await;
            }
            return compare::page(&*state, &viewer, context, query).await;
        }
        "browse" if request.style == Style::Phabricator => {
            let context = match load(blob).await {
                Ok(context) => context,
                Err(response) => return Ok(*response),
            };
            return crate::error_pages::raised_on_public_page(
                browse_page::render(&*state, &viewer, &request.headers, context, query).await,
                request.body.is_some(),
            );
        }
        "change" if request.style == Style::Phabricator => {
            let context = match load(blob).await {
                Ok(context) => context,
                Err(response) => return Ok(*response),
            };
            return change_page::render(&*state, &viewer, &request.headers, context, query).await;
        }
        "browse" => {
            let (offset, blame) = browse::params(query)?;
            let context = match load(blob).await {
                Ok(context) => context,
                Err(response) => return Ok(*response),
            };
            return browse::page(&*state, &viewer, context, offset, blame).await;
        }
        _ => {}
    }
    let offset = offset(query)?;
    let context = match load(blob).await {
        Ok(context) => context,
        Err(response) => return Ok(*response),
    };
    match action {
        "repository" if request.style == Style::Phabricator => {
            home_page::render(&*state, &viewer, &request.headers, context, query).await
        }
        "repository" => home::page(&*state, &viewer, context, offset).await,
        "clone" if request.style == Style::Phabricator => {
            dialogs::clone(&*state, &viewer, &request.headers, context, query).await
        }
        "clone" => uris::clone(&*state, &viewer, context).await,
        "refs" => {
            let phabricator = (request.style == Style::Phabricator).then_some(&request.headers);
            ref_table::page(&*state, &viewer, context, (phabricator, query)).await
        }
        "history" if request.style == Style::Phabricator => {
            history_page::render(&*state, &viewer, &request.headers, context, query).await
        }
        "history" => history::page(&*state, &viewer, context, offset).await,
        "branches" if request.style == Style::Phabricator => {
            refs_page::branches(&*state, &viewer, &request.headers, context, query).await
        }
        "tags" if request.style == Style::Phabricator => {
            refs_page::tags(&*state, &viewer, &request.headers, context, query).await
        }
        "branches" => refs::branches(&*state, &viewer, context, offset).await,
        "change" => change::page(&*state, &viewer, context, offset).await,
        _ => refs::tags(&*state, &viewer, context, offset).await,
    }
}

/// The routes of the services of PHP's forms.
pub(crate) fn routes<S: WebState>() -> axum::Router<Arc<S>> {
    use axum::routing;
    axum::Router::new()
        .route(
            "/diffusion/services/path/complete/",
            routing::get(services::complete::<S>).post(services::complete::<S>),
        )
        .route(
            "/diffusion/services/path/validate/",
            routing::get(services::validate::<S>).post(services::validate::<S>),
        )
        .route(
            "/diffusion/commit/edit/{id}/",
            routing::get(commit_edit::edit::<S>).post(commit_edit::edit::<S>),
        )
        .route(
            "/diffusion/commit/edit/{id}/comment/",
            routing::any(commit_edit::comment::<S>),
        )
        .route(
            "/diffusion/commit/edit/{id}/{*action}",
            routing::any(|| async { crate::fallback_response("commit edit actions") }),
        )
        .route(
            "/diffusion/commit/edit/",
            routing::any(|| async { crate::fallback_response("commit edit actions") }),
        )
        .route(
            "/diffusion/identity/edit/{id}/",
            routing::get(identity_edit::edit::<S>).post(identity_edit::edit::<S>),
        )
        .route(
            "/diffusion/identity/edit/{id}/{*action}",
            routing::any(identity_edit_actions::<S>),
        )
        .route(
            "/diffusion/identity/edit/",
            routing::get(identity_edit::create::<S>).post(identity_edit::create::<S>),
        )
        .route("/diffusion/edit/", routing::any(creation::<S>))
        .route("/diffusion/edit/form/{key}/", routing::any(creation::<S>))
        .route("/diffusion/synclog/", routing::any(sync_log::list))
        .route(
            "/diffusion/synclog/query/{key}/",
            routing::any(sync_log::query),
        )
        .route("/diffusion/symbol/{name}/", routing::any(users_only))
        .route(
            "/diffusion/edit/{id}/",
            routing::get(repository_form::edit_default::<S>)
                .post(repository_form::edit_default::<S>),
        )
        .route(
            "/diffusion/edit/{id}/page/{page}/",
            routing::get(repository_form::edit_page::<S>).post(repository_form::edit_page::<S>),
        )
        .route(
            "/diffusion/inline/edit/{phid}/",
            routing::any(inline_edit::edit::<S>),
        )
        .route(
            "/diffusion/picture/{id}/",
            routing::get(picture::picture::<S>).post(picture::picture::<S>),
        )
}

/// The routes of repository URIs: `/source/<short name>` and
/// `/diffusion/<callsign or ID>`, without the slash (the catch-all), the
/// repository home and the rest.
pub(crate) fn repository_routes<S: WebState>() -> axum::Router<Arc<S>> {
    use axum::routing;
    axum::Router::new()
        .route(
            "/source/{short}",
            routing::get(source_bare::<S>).post(source_bare::<S>),
        )
        .route(
            "/source/{short}/",
            routing::get(source_root::<S>).post(root_post),
        )
        .route(
            "/source/{short}/{*rest}",
            routing::get(source::<S>).post(source_post::<S>),
        )
        .route(
            "/diffusion/{identifier}",
            routing::get(diffusion_bare::<S>).post(diffusion_bare::<S>),
        )
        .route(
            "/diffusion/{identifier}/",
            routing::get(diffusion_root::<S>).post(root_post),
        )
        .route(
            "/diffusion/{identifier}/{*rest}",
            routing::get(diffusion::<S>).post(diffusion_post::<S>),
        )
}

/// `GET /source/{short}/`.
pub(crate) async fn source_root<S: WebState>(
    State(state): State<Arc<S>>,
    crate::viewer::PublicViewer(viewer): crate::viewer::PublicViewer,
    style: Style,
    Path(short): Path<String>,
    uri: Uri,
    headers: HeaderMap,
    RawQuery(query): RawQuery,
) -> Result<Response, PageError> {
    dispatch(
        state,
        viewer,
        Prefix::Source,
        &short,
        "",
        RepositoryRequest {
            uri,
            style,
            headers,
            query,
            body: None,
        },
    )
    .await
}

/// `GET /source/{short}/{rest}`.
pub(crate) async fn source<S: WebState>(
    State(state): State<Arc<S>>,
    crate::viewer::PublicViewer(viewer): crate::viewer::PublicViewer,
    style: Style,
    Path((short, rest)): Path<(String, String)>,
    uri: Uri,
    headers: HeaderMap,
    RawQuery(query): RawQuery,
) -> Result<Response, PageError> {
    dispatch(
        state,
        viewer,
        Prefix::Source,
        &short,
        &rest,
        RepositoryRequest {
            uri,
            style,
            headers,
            query,
            body: None,
        },
    )
    .await
}

/// `GET /diffusion/{identifier}/`.
pub(crate) async fn diffusion_root<S: WebState>(
    State(state): State<Arc<S>>,
    crate::viewer::PublicViewer(viewer): crate::viewer::PublicViewer,
    style: Style,
    Path(identifier): Path<String>,
    uri: Uri,
    headers: HeaderMap,
    RawQuery(query): RawQuery,
) -> Result<Response, PageError> {
    dispatch(
        state,
        viewer,
        Prefix::Diffusion,
        &identifier,
        "",
        RepositoryRequest {
            uri,
            style,
            headers,
            query,
            body: None,
        },
    )
    .await
}

/// `GET /diffusion/{identifier}/{rest}`.
pub(crate) async fn diffusion<S: WebState>(
    State(state): State<Arc<S>>,
    crate::viewer::PublicViewer(viewer): crate::viewer::PublicViewer,
    style: Style,
    Path((identifier, rest)): Path<(String, String)>,
    uri: Uri,
    headers: HeaderMap,
    RawQuery(query): RawQuery,
) -> Result<Response, PageError> {
    dispatch(
        state,
        viewer,
        Prefix::Diffusion,
        &identifier,
        &rest,
        RepositoryRequest {
            uri,
            style,
            headers,
            query,
            body: None,
        },
    )
    .await
}

/// `POST /source/{short}/{rest}`: the posts of `lastmodified/`,
/// `document/`, `diff/`, `uri/`, `edit/` and `blame/`; a logged-out
/// visitor's only for `blame/` and `document/`.
pub(crate) async fn source_post<S: WebState>(
    State(state): State<Arc<S>>,
    crate::viewer::PublicPostViewer(viewer): crate::viewer::PublicPostViewer,
    Path((short, rest)): Path<(String, String)>,
    uri: Uri,
    headers: HeaderMap,
    RawQuery(query): RawQuery,
    body: Bytes,
) -> Result<Response, PageError> {
    dispatch(
        state,
        viewer,
        Prefix::Source,
        &short,
        &rest,
        RepositoryRequest {
            uri,
            style: Style::from_headers(&headers),
            headers,
            query,
            body: Some(body),
        },
    )
    .await
}

/// `POST /diffusion/{identifier}/{rest}`: as [`source_post()`].
pub(crate) async fn diffusion_post<S: WebState>(
    State(state): State<Arc<S>>,
    crate::viewer::PublicPostViewer(viewer): crate::viewer::PublicPostViewer,
    Path((identifier, rest)): Path<(String, String)>,
    uri: Uri,
    headers: HeaderMap,
    RawQuery(query): RawQuery,
    body: Bytes,
) -> Result<Response, PageError> {
    dispatch(
        state,
        viewer,
        Prefix::Diffusion,
        &identifier,
        &rest,
        RepositoryRequest {
            uri,
            style: Style::from_headers(&headers),
            headers,
            query,
            body: Some(body),
        },
    )
    .await
}

/// `/source/{short}` and `/diffusion/{identifier}`, without the slash
/// after the identifier: `DiffusionRepositoryDefaultController`.
async fn bare<S: WebState>(
    state: Arc<S>,
    viewer: WebUser,
    prefix: Prefix,
    identifier: &str,
    request: RepositoryRequest,
) -> Result<Response, PageError> {
    default::redirect_to_repository(state, viewer, prefix, identifier, &request).await
}

/// `GET` and `POST /source/{short}`.
pub(crate) async fn source_bare<S: WebState>(
    State(state): State<Arc<S>>,
    viewer: WebUser,
    Path(short): Path<String>,
    uri: Uri,
    headers: HeaderMap,
    RawQuery(query): RawQuery,
    method: axum::http::Method,
) -> Result<Response, PageError> {
    let request = bare_request(uri, headers, query, &method);
    bare(state, viewer, Prefix::Source, &short, request).await
}

/// `GET` and `POST /diffusion/{identifier}`.
pub(crate) async fn diffusion_bare<S: WebState>(
    State(state): State<Arc<S>>,
    viewer: WebUser,
    Path(identifier): Path<String>,
    uri: Uri,
    headers: HeaderMap,
    RawQuery(query): RawQuery,
    method: axum::http::Method,
) -> Result<Response, PageError> {
    let request = bare_request(uri, headers, query, &method);
    bare(state, viewer, Prefix::Diffusion, &identifier, request).await
}

/// `POST /source/{short}/` and `/diffusion/{identifier}/`: PHP's
/// repository page, which Rust doesn't answer.
pub(crate) async fn root_post() -> Response {
    crate::fallback_response("a form post")
}

fn bare_request(
    uri: Uri,
    headers: HeaderMap,
    query: Option<String>,
    method: &axum::http::Method,
) -> RepositoryRequest {
    RepositoryRequest {
        uri,
        style: Style::from_headers(&headers),
        headers,
        query,
        // Only whether it is a post matters.
        body: (method == axum::http::Method::POST).then(Bytes::new),
    }
}

#[cfg(test)]
mod route_tests {
    use super::*;

    #[test]
    fn users_only_routes_as_php_matches_them() {
        for (action, blob) in [
            ("pathtree", ""),
            ("pathtree", "master/dir/"),
            ("uri", "view/1/"),
            ("uri", "disable/0/"),
            ("uri", "edit/"),
            ("uri", "edit/12/"),
            ("uri", "edit/nocreate/"),
            ("uri", "edit/12/page/basics/"),
            ("uri", "edit/form/default/page/basics/"),
            ("edit", "activate/"),
            ("edit", "update/"),
        ] {
            assert!(users_only_route(action, blob), "{action}/{blob}");
        }
        for (action, blob) in [
            ("uri", "view/"),
            ("uri", "view/x/"),
            ("uri", "view/1"),
            ("uri", "edit/12"),
            ("uri", "edit/page/"),
            ("uri", "edit/12/form/a/b/"),
            ("uri", "edit/12/nocreate/page/x/"),
            ("edit", "activate/x/"),
            ("edit", ""),
            ("browse", "master/"),
            ("clone", ""),
        ] {
            assert!(!users_only_route(action, blob), "{action}/{blob}");
        }
        assert!(routed_identifier(Prefix::Diffusion, "VCT"));
        assert!(routed_identifier(Prefix::Diffusion, "12"));
        assert!(!routed_identifier(Prefix::Diffusion, "012"));
        assert!(!routed_identifier(Prefix::Diffusion, "vct"));
        assert!(routed_identifier(Prefix::Source, "vct"));
    }
}
