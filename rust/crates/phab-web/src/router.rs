//! The web routes.

use std::sync::Arc;

use axum::extract::DefaultBodyLimit;
use axum::{Router, routing};

/// Bodies of the upload routes: PHP's `post_max_size` (32M), for the
/// 4 MiB chunks of drag and drop uploads; other routes keep axum's 2 MiB.
const MAX_UPLOAD_BYTES: usize = 32 * 1024 * 1024;

use crate::state::WebState;
use crate::{
    actions, assets, changeset_view, comment_edit, dashboards, datasource, diff_create, diff_page,
    diffusion, edit_engines, feed, files, flags, harbormaster, herald, hovercard, inline_edit,
    login, mute, notification_panel, notifications, opt_in, people, people_admin, people_create,
    people_lists, people_logs, policy_edit, preview, profile_menu, project_edit, project_manage,
    project_members, projects, queue, relationships, review_helper, revision, revision_edit,
    revision_pages, saved_queries, settings, style, subscriptions, timeline_ajax, transactions,
    typeahead, web_edit,
};

/// The login, registration and account linking pages (W7).
fn login_routes<S: WebState>() -> Router<Arc<S>> {
    Router::new()
        .route("/auth/start/", routing::any(login::start::<S>))
        .route("/login/", routing::any(login::start::<S>))
        .route("/auth/loggedout/", routing::any(login::logged_out::<S>))
        .route(
            "/auth/login/{pkey}/",
            routing::any(login::provider_login::<S>),
        )
        .route(
            "/auth/login/{pkey}/{extra}/",
            routing::any(|| async { crate::fallback_response("a login URI with extra data") }),
        )
        .route("/auth/validate/", routing::any(login::validate::<S>))
        .route("/auth/finish/", routing::any(login::finish::<S>))
        .route("/auth/link/{id}/", routing::any(login::link::<S>))
        .route("/auth/refresh/{id}/", routing::any(login::refresh::<S>))
        .route("/auth/register/{akey}/", routing::any(login::register::<S>))
        .route(
            "/auth/register/",
            routing::any(|| async {
                crate::fallback_response("a registration without an account key")
            }),
        )
        .route(
            "/auth/confirmlink/{akey}/",
            routing::any(login::confirm_link::<S>),
        )
        .route("/logout/", routing::any(login::logout::<S>))
        .route(
            "/login/once/{type}/{id}/{key}/",
            routing::any(login::once::<S>),
        )
        .route(
            "/login/once/{type}/{id}/{key}/{email}/",
            routing::any(login::once_with_email::<S>),
        )
        .route(
            "/emailverify/{code}/",
            routing::any(login::email_verify::<S>),
        )
}

/// Profiles, projects, the feed and notifications.
fn people_and_activity<S: WebState>() -> Router<Arc<S>> {
    Router::new()
        .route("/p/{username}/", routing::get(people::show::<S>))
        .route(
            "/people/revisions/{id}/",
            routing::get(people::revisions::<S>),
        )
        .route(
            "/people/commits/{id}/",
            routing::get(diffusion::user_commits::<S>),
        )
        .route(
            "/people/logs/",
            crate::system::read_only(people_logs::list::<S>),
        )
        .route(
            "/people/logs/query/{key}/",
            crate::system::read_only(people_logs::query::<S>),
        )
        .route(
            "/people/logs/{id}/",
            crate::system::read_only(people_logs::view::<S>),
        )
        .route(
            "/people/invite/",
            routing::get(people_logs::invite_list::<S>).post(people_logs::invites::<S>),
        )
        .route(
            "/people/invite/query/{key}/",
            routing::get(people_logs::invite_list::<S>).post(people_logs::invites::<S>),
        )
        .route(
            "/people/invite/send/",
            routing::get(people_logs::invites::<S>).post(people_logs::invites::<S>),
        )
        .route(
            "/people/",
            routing::get(people_lists::list::<S>).post(people_lists::post::<S>),
        )
        .route(
            "/people/query/{key}/",
            routing::get(people_lists::query::<S>).post(people_lists::post::<S>),
        )
        .route(
            "/people/manage/{id}/",
            routing::get(people_lists::manage::<S>),
        )
        .route("/tag/{slug}/", routing::get(projects::by_slug::<S>))
        .route("/project/", routing::get(projects::list::<S>))
        .route("/project/query/{key}/", routing::get(projects::query::<S>))
        .route("/project/view/{id}/", routing::get(projects::by_id::<S>))
        .route("/project/profile/{id}/", routing::get(projects::by_id::<S>))
        .route(
            "/project/members/{id}/",
            routing::get(projects::members::<S>),
        )
        .route(
            "/project/manage/{id}/",
            routing::get(project_manage::manage::<S>),
        )
        .route(
            "/project/filter/{filter}/",
            routing::get(projects::filter::<S>),
        )
        .route(
            "/project/subprojects/{id}/",
            routing::get(projects::subprojects::<S>),
        )
        .route(
            "/favorites/",
            routing::get(profile_menu::favorites_home::<S>),
        )
        .route("/feed/", routing::get(feed::show::<S>))
        .route("/feed/query/{key}/", routing::get(feed::query::<S>))
        .route(
            "/feed/transactions/query/{key}/",
            routing::any(feed::transactions::<S>),
        )
        .route("/feed/{key}/", routing::get(feed::detail::<S>))
        .route("/notification/", routing::get(notifications::show::<S>))
        .route(
            "/notification/query/{key}/",
            routing::get(notifications::query::<S>),
        )
}

/// Dashboards, portals and their panels.
fn dashboards<S: WebState>() -> Router<Arc<S>> {
    Router::new()
        .route(
            "/dashboard/view/{id}/",
            routing::get(dashboards::dashboard_route::<S>),
        )
        .route(
            "/portal/view/{id}/",
            crate::system::read_only(profile_menu::portal_page::<S>),
        )
        .route(
            "/portal/view/{id}/view/{item}/",
            crate::system::read_only(profile_menu::portal_item::<S>),
        )
        .route("/portal/", routing::get(dashboards::portal_list::<S>))
        .route(
            "/portal/query/{key}/",
            routing::get(dashboards::portal_query::<S>),
        )
        .route(
            "/dashboard/console/",
            routing::get(dashboards::console::<S>),
        )
        .route("/dashboard/", routing::get(dashboards::dashboard_list::<S>))
        .route(
            "/dashboard/query/{key}/",
            routing::get(dashboards::dashboard_query::<S>),
        )
        .route(
            "/dashboard/panel/",
            routing::get(dashboards::panel_list::<S>),
        )
        .route(
            "/dashboard/panel/query/{key}/",
            routing::get(dashboards::panel_query::<S>),
        )
}

/// The profile menus of portals, projects, the home page and favorites
/// (`PhabricatorProfileMenuEngine`).
fn profile_menus<S: WebState>() -> Router<Arc<S>> {
    Router::new()
        .route(
            "/portal/view/{id}/configure/",
            crate::system::read_only(profile_menu::configure_portal::<S>),
        )
        .route(
            "/portal/view/{id}/configure/{mode}/",
            crate::system::read_only(profile_menu::configure_portal_mode::<S>),
        )
        .route(
            "/project/{id}/item/view/{item}/",
            crate::system::read_only(profile_menu::project_item::<S>),
        )
        .route(
            "/project/{id}/item/configure/",
            crate::system::read_only(profile_menu::configure_project::<S>),
        )
        .route(
            "/project/{id}/item/configure/{mode}/",
            crate::system::read_only(profile_menu::configure_project_mode::<S>),
        )
        .route(
            "/home/menu/view/{item}/",
            crate::system::read_only(profile_menu::home_item::<S>),
        )
        .route(
            "/home/menu/configure/",
            crate::system::read_only(profile_menu::configure_home::<S>),
        )
        .route(
            "/home/menu/configure/{mode}/",
            crate::system::read_only(profile_menu::configure_home_mode::<S>),
        )
        .route(
            "/favorites/menu/view/{item}/",
            crate::system::read_only(profile_menu::favorites_item::<S>),
        )
        .route(
            "/favorites/menu/configure/",
            crate::system::read_only(profile_menu::configure_favorites::<S>),
        )
        .route(
            "/favorites/menu/configure/{mode}/",
            crate::system::read_only(profile_menu::configure_favorites_mode::<S>),
        )
}

/// The writes of the profile menus: hiding, pinning and reordering items.
fn profile_menu_writes<S: WebState>() -> Router<Arc<S>> {
    Router::new()
        .route(
            "/portal/view/{id}/hide/{item}/",
            routing::get(profile_menu::hide_portal::<S>).post(profile_menu::hide_portal::<S>),
        )
        .route(
            "/portal/view/{id}/default/{item}/",
            routing::get(profile_menu::default_portal::<S>).post(profile_menu::default_portal::<S>),
        )
        .route(
            "/portal/view/{id}/reorder/{mode}/",
            routing::get(profile_menu::reorder_portal::<S>).post(profile_menu::reorder_portal::<S>),
        )
        .route(
            "/project/{id}/item/hide/{item}/",
            routing::get(profile_menu::hide_project::<S>).post(profile_menu::hide_project::<S>),
        )
        .route(
            "/project/{id}/item/default/{item}/",
            routing::get(profile_menu::default_project::<S>)
                .post(profile_menu::default_project::<S>),
        )
        .route(
            "/project/{id}/item/reorder/{mode}/",
            routing::get(profile_menu::reorder_project::<S>)
                .post(profile_menu::reorder_project::<S>),
        )
        .route(
            "/home/menu/hide/{item}/",
            routing::get(profile_menu::hide_home::<S>).post(profile_menu::hide_home::<S>),
        )
        .route(
            "/home/menu/default/{item}/",
            routing::get(profile_menu::default_home::<S>).post(profile_menu::default_home::<S>),
        )
        .route(
            "/home/menu/reorder/{mode}/",
            routing::get(profile_menu::reorder_home::<S>).post(profile_menu::reorder_home::<S>),
        )
        .route(
            "/favorites/menu/hide/{item}/",
            routing::get(profile_menu::hide_favorites::<S>).post(profile_menu::hide_favorites::<S>),
        )
        .route(
            "/favorites/menu/default/{item}/",
            routing::get(profile_menu::default_favorites::<S>)
                .post(profile_menu::default_favorites::<S>),
        )
        .route(
            "/favorites/menu/reorder/{mode}/",
            routing::get(profile_menu::reorder_favorites::<S>)
                .post(profile_menu::reorder_favorites::<S>),
        )
        .merge(profile_menu_forms::<S>())
}

/// The item forms of the profile menus: new items, builtin items saved
/// for the first time and stored items.
fn profile_menu_forms<S: WebState>() -> Router<Arc<S>> {
    Router::new()
        .route(
            "/portal/view/{id}/new/{mode}/{key}/",
            routing::get(profile_menu::new_portal::<S>).post(profile_menu::new_portal::<S>),
        )
        .route(
            "/portal/view/{id}/builtin/{item}/",
            routing::get(profile_menu::builtin_portal::<S>).post(profile_menu::builtin_portal::<S>),
        )
        .route(
            "/portal/view/{id}/edit/{item}/",
            routing::get(profile_menu::edit_portal::<S>).post(profile_menu::edit_portal::<S>),
        )
        .route(
            "/project/{id}/item/new/{mode}/{key}/",
            routing::get(profile_menu::new_project::<S>).post(profile_menu::new_project::<S>),
        )
        .route(
            "/project/{id}/item/builtin/{item}/",
            routing::get(profile_menu::builtin_project::<S>)
                .post(profile_menu::builtin_project::<S>),
        )
        .route(
            "/project/{id}/item/edit/{item}/",
            routing::get(profile_menu::edit_project::<S>).post(profile_menu::edit_project::<S>),
        )
        .route(
            "/home/menu/new/{mode}/{key}/",
            routing::get(profile_menu::new_home::<S>).post(profile_menu::new_home::<S>),
        )
        .route(
            "/home/menu/builtin/{item}/",
            routing::get(profile_menu::builtin_home::<S>).post(profile_menu::builtin_home::<S>),
        )
        .route(
            "/home/menu/edit/{item}/",
            routing::get(profile_menu::edit_home::<S>).post(profile_menu::edit_home::<S>),
        )
        .route(
            "/favorites/menu/new/{mode}/{key}/",
            routing::get(profile_menu::new_favorites::<S>).post(profile_menu::new_favorites::<S>),
        )
        .route(
            "/favorites/menu/builtin/{item}/",
            routing::get(profile_menu::builtin_favorites::<S>)
                .post(profile_menu::builtin_favorites::<S>),
        )
        .route(
            "/favorites/menu/edit/{item}/",
            routing::get(profile_menu::edit_favorites::<S>).post(profile_menu::edit_favorites::<S>),
        )
}

/// Harbormaster: lists, builds, plans, steps and logs.
/// The edit forms of build plans and steps.
fn harbormaster_edit_routes<S: WebState>() -> Router<Arc<S>> {
    Router::new()
        .route(
            "/harbormaster/plan/edit/{id}/",
            routing::get(harbormaster::plan_edit::<S>).post(harbormaster::plan_edit::<S>),
        )
        .route(
            "/harbormaster/plan/edit/",
            routing::get(harbormaster::plan_create::<S>).post(harbormaster::plan_create::<S>),
        )
        .route(
            "/harbormaster/plan/edit/form/{key}/",
            routing::get(harbormaster::plan_create_form::<S>)
                .post(harbormaster::plan_create_form::<S>),
        )
        .route(
            "/harbormaster/plan/edit/{id}/{action}/",
            routing::any(|| async { crate::fallback_response("an edit action") }),
        )
        .route(
            "/harbormaster/step/add/",
            routing::any(harbormaster::step_without_id::<S>),
        )
        .route(
            "/harbormaster/step/edit/",
            routing::any(harbormaster::step_without_id::<S>),
        )
        .route(
            "/harbormaster/step/delete/",
            routing::any(harbormaster::step_without_id::<S>),
        )
        .route(
            "/harbormaster/step/add/{id}/",
            routing::get(harbormaster::step_add::<S>).post(harbormaster::step_add::<S>),
        )
        .route(
            "/harbormaster/step/new/{plan}/{class}/",
            routing::get(harbormaster::step_create::<S>).post(harbormaster::step_create::<S>),
        )
        .route(
            "/harbormaster/step/edit/{id}/",
            routing::get(harbormaster::step_edit::<S>).post(harbormaster::step_edit::<S>),
        )
        .route(
            "/harbormaster/log/view/{id}/{lines}",
            routing::get(harbormaster::log_lines::<S>),
        )
}

/// The query pages of engines without pages, which PHP has no route for:
/// Harbormaster's artifacts, logs, steps and targets, and
/// (`wip/search-tail-7`) Differential's diffs (`DifferentialDiffSearchEngine`
/// only serves `differential.diff.search`).
fn harbormaster_engines_without_pages<S: WebState>() -> Router<Arc<S>> {
    ["artifact", "log", "step", "target"]
        .into_iter()
        .map(|engine| format!("/harbormaster/{engine}/query/{{key}}/"))
        .chain(std::iter::once(
            "/differential/diff/query/{key}/".to_owned(),
        ))
        .fold(Router::new(), |router, path| {
            router.route(&path, routing::any(harbormaster::engine_without_pages))
        })
}

fn harbormaster_routes<S: WebState>() -> Router<Arc<S>> {
    harbormaster_edit_routes::<S>()
        .merge(harbormaster_engines_without_pages::<S>())
        .route(
            "/harbormaster/",
            routing::get(harbormaster::buildable_list::<S>),
        )
        .route(
            "/harbormaster/query/{key}/",
            routing::get(harbormaster::buildable_query::<S>),
        )
        .route(
            "/harbormaster/build/{id}/",
            routing::get(harbormaster::build::<S>),
        )
        .route(
            "/harbormaster/build/{first}/{second}/",
            routing::get(harbormaster::build_run_or_command::<S>)
                .post(harbormaster::build_run_or_command::<S>),
        )
        .route(
            "/harbormaster/build/{command}/{id}/{via}/",
            routing::get(harbormaster::build_command_via::<S>)
                .post(harbormaster::build_command_via::<S>),
        )
        .route(
            "/harbormaster/plan/",
            routing::get(harbormaster::plan_list::<S>),
        )
        .route(
            "/harbormaster/plan/query/{key}/",
            routing::get(harbormaster::plan_query::<S>),
        )
        .route(
            "/harbormaster/build/",
            routing::get(harbormaster::build_list::<S>),
        )
        .route(
            "/harbormaster/build/query/{key}/",
            routing::get(harbormaster::build_query::<S>),
        )
        .route(
            "/harbormaster/log/view/{id}/",
            routing::get(harbormaster::log::<S>),
        )
        .route(
            "/harbormaster/buildable/{id}/{command}/",
            routing::get(harbormaster::buildable_command::<S>)
                .post(harbormaster::buildable_command::<S>),
        )
        .route(
            "/harbormaster/plan/disable/{id}/",
            routing::get(harbormaster::plan_disable::<S>).post(harbormaster::plan_disable::<S>),
        )
        .route(
            "/harbormaster/plan/behavior/{id}/{key}/",
            routing::get(harbormaster::plan_behavior::<S>).post(harbormaster::plan_behavior::<S>),
        )
        .route(
            "/harbormaster/plan/run/{id}/",
            routing::get(harbormaster::plan_run::<S>).post(harbormaster::plan_run::<S>),
        )
        .route(
            "/harbormaster/step/delete/{id}/",
            routing::get(harbormaster::step_delete::<S>).post(harbormaster::step_delete::<S>),
        )
        .route(
            "/harbormaster/log/render/{id}/",
            routing::get(harbormaster::log_render::<S>).post(harbormaster::log_render::<S>),
        )
        .route(
            "/harbormaster/log/render/{id}/{lines}",
            routing::get(harbormaster::log_render_lines::<S>)
                .post(harbormaster::log_render_lines::<S>),
        )
        .route(
            "/harbormaster/log/download/{id}/",
            routing::get(harbormaster::log_download::<S>).post(harbormaster::log_download::<S>),
        )
        .route(
            "/harbormaster/step/view/{id}/",
            routing::get(harbormaster::step::<S>),
        )
        .route(
            "/harbormaster/lint/{id}/",
            routing::get(harbormaster::lint_messages::<S>),
        )
        .route(
            "/harbormaster/unit/{id}/",
            routing::get(harbormaster::unit_messages::<S>),
        )
        .route(
            "/harbormaster/unit/view/{id}/",
            routing::get(harbormaster::unit_message::<S>),
        )
        .route(
            "/harbormaster/plan/{id}/",
            routing::get(harbormaster::plan::<S>),
        )
}

/// Files: pages, lists and data.
fn file_routes<S: WebState>() -> Router<Arc<S>> {
    Router::new()
        .route(
            "/file/",
            routing::get(files::list::<S>).post(files::list_post::<S>),
        )
        .route(
            "/file/query/{key}/",
            routing::get(files::query::<S>).post(files::query_post::<S>),
        )
        .route("/file/info/{phid}/", routing::get(files::info::<S>))
        .route("/file/view/{id}/", routing::get(files::view::<S>))
        .route(
            "/file/view/{id}/{tail}",
            routing::get(files::view_selected::<S>),
        )
        .route(
            "/file/view/{id}/{engine}/",
            routing::get(files::view_selected::<S>),
        )
        .route(
            "/file/view/{id}/{engine}/{tail}",
            routing::get(files::view_selected::<S>),
        )
        .route(
            "/file/transforms/{id}/",
            crate::system::read_only(files::transforms::<S>),
        )
        .route("/file/data/{*rest}", routing::any(files::data::<S>))
        .route("/file/download/{*rest}", routing::any(files::download::<S>))
        .route("/file/xform/{*rest}", routing::any(files::xform::<S>))
        .route(
            "/file/document/{key}/{phid}/",
            routing::get(files::document::<S>).post(files::document::<S>),
        )
        .route(
            "/file/ui/curtain/list/{phid}/",
            routing::get(files::curtain_list::<S>).post(files::curtain_list::<S>),
        )
        .route(
            "/file/ui/curtain/attach/{object}/{file}/",
            routing::get(files::curtain_attach::<S>).post(files::curtain_attach::<S>),
        )
        .route(
            "/file/ui/detach/{object}/{file}/",
            routing::get(files::detach::<S>).post(files::detach::<S>),
        )
        .route(
            "/file/edit/{id}/",
            routing::get(files::edit::<S>).post(files::edit::<S>),
        )
        .route(
            "/file/dropupload/",
            routing::any(files::drop_upload::<S>).layer(DefaultBodyLimit::max(MAX_UPLOAD_BYTES)),
        )
        .route(
            "/file/thread/{phid}/",
            routing::get(files::thread::<S>).post(files::thread::<S>),
        )
        .route(
            "/file/upload/",
            routing::get(files::upload::<S>)
                .post(files::upload::<S>)
                .layer(DefaultBodyLimit::max(MAX_UPLOAD_BYTES)),
        )
        .route(
            "/file/uploaddialog/",
            routing::any(files::upload_dialog::<S>),
        )
        .route(
            "/file/uploaddialog/single/",
            routing::any(files::upload_dialog::<S>),
        )
        .route(
            "/file/delete/{id}/",
            routing::get(files::delete::<S>).post(files::delete::<S>),
        )
        .route(
            "/file/iconset/{key}/select/",
            routing::get(files::iconset_select::<S>).post(files::iconset_select::<S>),
        )
}

/// Differential: the queue, revisions (whose path is the monogram route
/// other objects share), diffs and changesets.
fn differential<S: WebState>() -> Router<Arc<S>> {
    Router::new()
        .route(
            "/differential/",
            routing::get(queue::show::<S>).post(crate::revision_queries::post::<S>),
        )
        .route(
            "/differential/query/{key}/",
            routing::get(queue::query::<S>).post(crate::revision_queries::post::<S>),
        )
        .route("/{monogram}", routing::get(revision::by_monogram::<S>))
        .route("/{monogram}/action", routing::post(actions::submit::<S>))
        .route("/{monogram}/new/", routing::get(revision::show_new::<S>))
        .route(
            "/differential/diff/{id}/",
            routing::get(diff_page::show::<S>).post(diff_page::attach::<S>),
        )
        .route(
            "/differential/diff/{id}/changesets/",
            routing::get(diff_page::changesets::<S>),
        )
        .route(
            "/differential/diff/{id}/changesets/query/{key}/",
            routing::get(diff_page::changeset_query::<S>),
        )
        .route(
            "/differential/changeset/",
            routing::get(changeset_view::view::<S>).post(changeset_view::view::<S>),
        )
        .route(
            "/differential/revision/closedetails/{phid}/",
            routing::get(revision_pages::close_details::<S>)
                .post(revision_pages::close_details::<S>),
        )
        .route(
            "/differential/revision/inlines/{id}/",
            routing::get(revision_pages::inlines::<S>),
        )
        .route(
            "/differential/revision/paths/{id}/",
            routing::get(revision_pages::paths::<S>),
        )
        .route(
            "/differential/comment/inline/edit/{id}/",
            routing::any(inline_edit::edit::<S>),
        )
        .route(
            "/differential/preview/",
            routing::get(preview::php::markup::<S>).post(preview::php::markup::<S>),
        )
}

/// The pages of a transaction and its comment.
fn transaction_routes<S: WebState>() -> Router<Arc<S>> {
    Router::new()
        .route(
            "/transactions/remarkuppreview/",
            routing::get(preview::php::transaction::<S>).post(preview::php::transaction::<S>),
        )
        .route(
            "/transactions/showolder/{phid}/",
            routing::get(timeline_ajax::show_older::<S>).post(timeline_ajax::show_older::<S>),
        )
        .route(
            "/transactions/detail/{phid}/",
            routing::get(transactions::detail::<S>).post(transactions::detail::<S>),
        )
        .route(
            "/transactions/history/{phid}/",
            routing::get(transactions::history::<S>).post(transactions::history::<S>),
        )
        .route(
            "/transactions/raw/{phid}/",
            routing::get(transactions::raw::<S>).post(transactions::raw::<S>),
        )
        .route(
            "/transactions/quote/{phid}/",
            routing::get(transactions::quote::<S>).post(transactions::quote::<S>),
        )
        .route(
            "/transactions/edit/{phid}/",
            routing::get(transactions::edit::<S>).post(comment_edit::edit::<S>),
        )
        .route(
            "/transactions/remove/{phid}/",
            routing::get(transactions::remove::<S>).post(comment_edit::remove::<S>),
        )
        .route(
            "/transactions/editengine/",
            crate::system::read_only(edit_engines::engines::<S>),
        )
        .route(
            "/transactions/editengine/query/{key}/",
            crate::system::read_only(edit_engines::engines_query::<S>),
        )
        .route(
            "/transactions/editengine/{engine}/",
            crate::system::read_only(edit_engines::forms::<S>),
        )
        .route(
            "/transactions/editengine/{engine}/query/{key}/",
            crate::system::read_only(edit_engines::forms_query::<S>),
        )
        .route(
            "/transactions/old/{phid}/",
            routing::get(transactions::value::<S>).post(transactions::value::<S>),
        )
        .route(
            "/transactions/new/{phid}/",
            routing::get(transactions::value::<S>).post(transactions::value::<S>),
        )
        .merge(edit_engine_writes::<S>())
}

/// The pages which manage the forms of edit engines.
fn edit_engine_writes<S: WebState>() -> Router<Arc<S>> {
    Router::new()
        .route(
            "/transactions/editengine/{engine}/edit/",
            routing::get(edit_engines::edit_create::<S>).post(edit_engines::edit_create::<S>),
        )
        .route(
            "/transactions/editengine/{engine}/edit/form/{key}/",
            routing::get(edit_engines::edit_create_with::<S>)
                .post(edit_engines::edit_create_with::<S>),
        )
        .route(
            "/transactions/editengine/{engine}/edit/{id}/",
            routing::get(edit_engines::edit_form::<S>).post(edit_engines::edit_form::<S>),
        )
        .route(
            "/transactions/editengine/{engine}/sort/{kind}/",
            routing::get(edit_engines::sort::<S>).post(edit_engines::sort::<S>),
        )
        .route(
            "/transactions/editengine/{engine}/save/{key}/",
            routing::get(edit_engines::save::<S>).post(edit_engines::save::<S>),
        )
        .route(
            "/transactions/editengine/{engine}/reorder/{key}/",
            routing::get(edit_engines::reorder::<S>).post(edit_engines::reorder::<S>),
        )
        .route(
            "/transactions/editengine/{engine}/lock/{key}/",
            routing::get(edit_engines::lock::<S>).post(edit_engines::lock::<S>),
        )
        .route(
            "/transactions/editengine/{engine}/defaultcreate/{key}/",
            routing::get(edit_engines::default_create::<S>).post(edit_engines::default_create::<S>),
        )
        .route(
            "/transactions/editengine/{engine}/defaultedit/{key}/",
            routing::get(edit_engines::default_edit::<S>).post(edit_engines::default_edit::<S>),
        )
        .route(
            "/transactions/editengine/{engine}/disable/{key}/",
            routing::get(edit_engines::disable::<S>).post(edit_engines::disable::<S>),
        )
        .route(
            "/transactions/editengine/{engine}/defaults/{key}/",
            routing::get(edit_engines::defaults::<S>).post(edit_engines::defaults::<S>),
        )
        .route(
            "/transactions/editengine/{engine}/subtype/{key}/",
            routing::get(edit_engines::subtype::<S>).post(edit_engines::subtype::<S>),
        )
        .route(
            "/transactions/editengine/{engine}/view/{key}/",
            routing::get(edit_engines::view::<S>),
        )
}

/// Herald: rules, transcripts, the read side of its forms and webhooks.
fn herald_routes<S: WebState>() -> Router<Arc<S>> {
    Router::new()
        .route("/herald/", routing::get(herald::rule_list::<S>))
        .route(
            "/herald/query/{key}/",
            routing::get(herald::rule_query::<S>),
        )
        .route(
            "/herald/transcript/",
            routing::get(herald::transcript_list::<S>),
        )
        .route(
            "/herald/transcript/query/{key}/",
            routing::get(herald::transcript_list::<S>),
        )
        .route(
            "/herald/transcript/{id}/",
            routing::get(herald::transcript::<S>),
        )
        .route(
            "/herald/transcript/{id}/{view}/",
            routing::get(herald::transcript_view::<S>),
        )
        .route(
            "/herald/disable/{id}/{action}/",
            routing::get(herald::disable::<S>).post(herald::disable::<S>),
        )
        .route(
            "/herald/new/",
            routing::get(herald::new_rule::<S>).post(herald::new_rule::<S>),
        )
        .route(
            "/herald/create/",
            routing::get(herald::new_rule::<S>).post(herald::new_rule::<S>),
        )
        .route(
            "/herald/edit/",
            routing::get(herald::rule_create::<S>).post(herald::rule_create::<S>),
        )
        .route(
            "/herald/edit/{id}/",
            routing::get(herald::rule_edit::<S>).post(herald::rule_edit::<S>),
        )
        .route(
            "/herald/test/",
            routing::get(herald::test_console::<S>).post(herald::test_console::<S>),
        )
        .route("/herald/webhook/", routing::get(herald::webhook_list::<S>))
        .route(
            "/herald/webhook/query/{key}/",
            routing::get(herald::webhook_query::<S>),
        )
        .route(
            "/herald/webhook/view/{id}/",
            routing::get(herald::webhook_view::<S>),
        )
        .route(
            "/herald/webhook/view/{id}/request/{request}/",
            routing::get(herald::webhook_request::<S>),
        )
        .route(
            "/herald/webhook/test/{id}/",
            routing::get(herald::webhook_test::<S>).post(herald::webhook_test::<S>),
        )
        .route(
            "/herald/webhook/key/{action}/{id}/",
            routing::get(herald::webhook_key::<S>).post(herald::webhook_key::<S>),
        )
        .route(
            "/herald/webhook/edit/{id}/",
            routing::get(herald::webhook_edit::<S>).post(herald::webhook_edit::<S>),
        )
        .route(
            "/herald/webhook/edit/",
            routing::get(herald::webhook_create::<S>).post(herald::webhook_create::<S>),
        )
        .route(
            "/herald/webhook/edit/{id}/{action}/",
            routing::any(|| async { crate::fallback_response("an edit action") }),
        )
}

/// What PHP's menus and search pages call: the notification menu, Review
/// Helper and the saved queries.
fn menu_routes<S: WebState>() -> Router<Arc<S>> {
    Router::new()
        .merge(notification_panel::routes::<S>())
        .merge(review_helper::routes::<S>())
        .merge(saved_queries::routes::<S>())
}

/// The viewer's flags and their dialogs.
fn flag_routes<S: WebState>() -> Router<Arc<S>> {
    Router::new()
        .route("/flag/", routing::get(flags::list::<S>))
        .route("/flag/query/{key}/", routing::get(flags::query::<S>))
        .route("/flag/view/{view}/", routing::get(flags::view::<S>))
        .route(
            "/flag/edit/{phid}/",
            routing::get(flags::edit::<S>).post(flags::edit::<S>),
        )
        .route(
            "/flag/delete/{id}/",
            routing::get(flags::delete::<S>).post(flags::delete::<S>),
        )
}

/// The routes of the Rust interface itself: the switches of the interface
/// and of the style, and the helpers of its pages.
fn rust_ui_routes<S: WebState>() -> Router<Arc<S>> {
    Router::new()
        .route("/rust-ui/on", routing::get(opt_in::on))
        .route("/rust-ui/off", routing::get(opt_in::off))
        .route("/rust-ui/style/modern", routing::get(style::modern))
        .route(
            "/rust-ui/style/phabricator",
            routing::get(style::phabricator),
        )
        .route("/rust-ui/preview", routing::post(preview::render::<S>))
        .route("/rust-ui/typeahead", routing::get(typeahead::suggest::<S>))
}

/// The pages, the static files and the interface switch. nginx decides
/// which of them reach the service (`rust/nginx/rust-web.conf`).
pub fn router<S: WebState>() -> Router<Arc<S>> {
    Router::new()
        .merge(crate::system::routes::<S>())
        .merge(differential::<S>())
        .merge(web_edit::routes::<S>())
        .merge(mute::routes::<S>())
        .merge(policy_edit::routes::<S>())
        .merge(revision_edit::routes::<S>())
        .merge(relationships::routes::<S>())
        .merge(diff_create::routes::<S>())
        .merge(project_edit::routes::<S>())
        .merge(project_members::routes::<S>())
        .merge(people_admin::routes::<S>())
        .merge(people_create::routes::<S>())
        .merge(dashboards::edit_routes::<S>())
        .merge(people_and_activity::<S>())
        .merge(menu_routes::<S>())
        .merge(file_routes::<S>())
        .merge(flag_routes::<S>())
        .route(
            "/subscriptions/transaction/{kind}/{phid}/",
            routing::get(subscriptions::transaction::<S>).post(subscriptions::transaction::<S>),
        )
        .route(
            "/subscriptions/list/{phid}/",
            routing::get(subscriptions::list::<S>).post(subscriptions::list::<S>),
        )
        .merge(transaction_routes::<S>())
        .merge(harbormaster_routes::<S>())
        .merge(herald_routes::<S>())
        .merge(dashboards::<S>())
        .merge(profile_menus::<S>())
        .merge(profile_menu_writes::<S>())
        .route("/diffusion/", routing::get(diffusion::list::<S>))
        .route(
            "/diffusion/commit/",
            routing::get(diffusion::commit_list::<S>),
        )
        .route(
            "/diffusion/commit/query/{key}/",
            routing::get(diffusion::commit_query::<S>),
        )
        .route(
            "/diffusion/lint/",
            crate::system::read_only(diffusion::lint::<S>),
        )
        .route(
            "/diffusion/external/",
            crate::system::read_only(diffusion::external::<S>),
        )
        .route(
            "/diffusion/identity/",
            crate::system::read_only(diffusion::identity_list::<S>),
        )
        .route(
            "/diffusion/identity/query/{key}/",
            crate::system::read_only(diffusion::identity_query::<S>),
        )
        .route(
            "/diffusion/identity/view/{id}/",
            crate::system::read_only(diffusion::identity_view::<S>),
        )
        .route(
            "/diffusion/query/{key}/",
            routing::get(diffusion::list_query::<S>),
        )
        .merge(diffusion::routes::<S>())
        .merge(diffusion::repository_routes::<S>())
        .merge(settings::routes::<S>())
        .merge(login_routes::<S>())
        .merge(rust_ui_routes::<S>())
        .route(
            "/search/hovercard/",
            routing::get(hovercard::hovercards::<S>).post(hovercard::hovercards::<S>),
        )
        .route(
            "/typeahead/class/{class}/",
            routing::get(datasource::class::<S>).post(datasource::class::<S>),
        )
        .route(
            "/typeahead/browse/{class}/",
            routing::get(datasource::browse::browse::<S>).post(datasource::browse::browse::<S>),
        )
        .route(
            &format!("{}/{{hash}}/{{name}}", assets::PREFIX),
            routing::get(assets::serve),
        )
        // PHP's workflows post to pages Rust only shows: PHP answers them.
        .method_not_allowed_fallback(not_ported)
        .layer(axum::middleware::from_fn(crate::error_pages::render::<S>))
        .layer(axum::middleware::from_fn(style::resolve))
        .layer(axum::middleware::from_fn(
            crate::viewer::anonymous_session::<S>,
        ))
        // Outermost, as `buildRequest()` runs before any controller.
        .layer(axum::middleware::from_fn(crate::cookies::ephemeral::<S>))
}

async fn not_ported() -> axum::response::Response {
    crate::fallback_response("a request method not ported")
}
