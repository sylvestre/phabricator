//! The web interface of the Rust service (`RUST_PORT_PLAN.md` §9).
//!
//! nginx sends the ported pages here for users who opted in (the
//! `phab_ui=rust` cookie, see [`opt_in`]). Each page comes in the style the
//! user picked ([`style`]): PHP's own look by default, or the Rust
//! interface's modern templates. A page which needs something the Rust code doesn't do
//! (a logged-out viewer, a pending multi-factor prompt, a missing HMAC key)
//! answers `421` through [`PageError::Fallback`] and nginx replays the
//! request against PHP, so the user sees the PHP page instead.

mod actions;
mod ai_change;
pub mod assets;
mod celerity;
mod changeset_ajax;
mod changeset_inlines;
mod changeset_parse;
mod changeset_view;
mod comment_edit;
pub mod cookies;
mod dashboards;
mod datasource;
mod diff_create;
mod diff_html;
mod diff_page;
mod diffusion;
mod edit_engines;
mod error;
mod error_pages;
mod favorites;
mod feed;
mod feed_builder;
mod feed_search;
mod files;
mod flag_search;
mod flags;
mod harbormaster;
mod herald;
mod highlight;
mod home_page;
mod hovercard;
mod inline_edit;
mod jupyter;
mod local_commits;
pub mod login;
mod mute;
mod notification_panel;
mod notification_search;
mod notifications;
mod object_curtain;
pub mod opt_in;
mod page_handles;
mod people;
mod people_admin;
mod people_lists;
mod people_logs;
mod people_profile;
mod people_search;
pub mod php;
mod php_headers;
mod phui;
mod policy_control;
mod policy_edit;
mod preview;
mod profile_menu;
mod project_edit;
mod project_edit_page;
mod project_manage;
mod project_manage_page;
mod project_members;
mod project_profile;
mod project_search;
mod projects;
mod queue;
mod raw_diff;
mod relationships;
pub mod remarkup;
mod response;
mod review_helper;
pub use review_helper::ReviewHelperRequest;
mod revision;
mod revision_edit;
mod revision_edit_page;
mod revision_list;
mod revision_pages;
mod revision_queries;
mod revision_view;
mod router;
mod saved_queries;
mod saved_query_pages;
mod saved_query_store;
mod search_engines;
mod search_form;
mod search_page;
pub mod searchfox;
mod settings;
mod shell;
mod source_link;
mod state;
pub mod style;
mod subscriptions;
mod syntax;
mod system;
mod time;
mod timeline;
mod timeline_ajax;
mod transactions;
mod typeahead;
mod viewer;
mod web_edit;
mod workflow;

pub use error::{FALLBACK_HEADER, PageError, fallback_response};
pub use error_pages::Rejection;
pub use response::html_response;
pub use router::router;
pub use shell::{Motd, Shell};
pub use state::WebState;
pub use viewer::WebUser;
