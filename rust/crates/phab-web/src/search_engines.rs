//! The search engines of the pages Rust has: their class, the base of
//! their URIs (`getURI()`) and their builtin queries
//! (`getBuiltinQueryNames()`), the one list the pages, the saved queries
//! and their management share.
//!
//! The builtin queries are those of a logged-in viewer, the only viewers
//! the pages and forms serve; administrators get more on some engines
//! ([`SearchEngine::admin_builtins`]).

/// A builtin query: its key and its name.
pub(crate) type Builtin = (&'static str, &'static str);

/// `DifferentialRevisionSearchEngine`.
pub(crate) const REVISIONS: &[Builtin] = &[
    ("active", "Active Revisions"),
    ("action-with-needs-changes", "Active With Needs Changes"),
    ("action-not-accepted", "Active Not Yet Accepted"),
    ("authored", "Authored"),
    ("all", "All Revisions"),
];

/// `PhabricatorFeedSearchEngine`.
pub(crate) const FEED: &[Builtin] = &[("all", "All Stories"), ("projects", "Tags")];

/// `PhabricatorNotificationSearchEngine`.
pub(crate) const NOTIFICATIONS: &[Builtin] = &[
    ("all", "All Notifications"),
    ("unread", "Unread Notifications"),
];

/// `PhabricatorFlagSearchEngine`.
pub(crate) const FLAGS: &[Builtin] = &[("all", "Flagged")];

/// `PhabricatorFileSearchEngine`.
pub(crate) const FILES: &[Builtin] = &[("authored", "Authored"), ("all", "All")];

/// `HeraldRuleSearchEngine`.
pub(crate) const HERALD_RULES: &[Builtin] = &[
    ("authored", "Authored"),
    ("active", "Active"),
    ("all", "All"),
];

/// `PhabricatorRepositorySearchEngine`.
pub(crate) const REPOSITORIES: &[Builtin] = &[
    ("active", "Active Repositories"),
    ("all", "All Repositories"),
];

/// `PhabricatorPeopleSearchEngine`, for viewers who aren't administrators.
pub(crate) const PEOPLE: &[Builtin] = &[("active", "Active"), ("all", "All")];

/// `PhabricatorProjectSearchEngine`.
pub(crate) const PROJECTS: &[Builtin] = &[
    ("joined", "Joined"),
    ("watching", "Watching"),
    ("active", "Active"),
    ("all", "All"),
];

/// `PhabricatorDashboardSearchEngine`.
pub(crate) const DASHBOARDS: &[Builtin] = &[
    ("authored", "Authored"),
    ("open", "Active Dashboards"),
    ("all", "All Dashboards"),
];

/// `PhabricatorDashboardPanelSearchEngine`.
pub(crate) const PANELS: &[Builtin] = &[
    ("authored", "Authored"),
    ("active", "Active Panels"),
    ("all", "All Panels"),
];

/// `PhabricatorCommitSearchEngine`.
pub(crate) const COMMITS: &[Builtin] = &[
    ("active", "Active Audits"),
    ("authored", "Authored"),
    ("audited", "Audited"),
    ("all", "All Commits"),
];

/// `HarbormasterBuildSearchEngine`.
pub(crate) const BUILDS: &[Builtin] = &[
    ("initiated", "My Builds"),
    ("all", "All Builds"),
    ("waiting", "Waiting"),
    ("active", "Active"),
    ("completed", "Completed"),
];

/// `PhabricatorSearchApplicationSearchEngine`, the fulltext search, whose
/// results PHP shows: its queries are the scopes of the header's search.
pub(crate) const FULLTEXT: &[Builtin] = &[("all", "All Documents"), ("open", "Open Documents")];

/// A search engine.
#[derive(Debug)]
pub(crate) struct SearchEngine {
    pub(crate) class: &'static str,
    /// The base of its URIs: `/differential/`.
    pub(crate) uri: &'static str,
    /// The builtin queries, in order.
    pub(crate) builtins: &'static [Builtin],
    /// The builtin queries only administrators get, after the others.
    pub(crate) admin_builtins: &'static [Builtin],
}

impl SearchEngine {
    /// `getBuiltinQueryNames()` for a logged-in viewer.
    pub(crate) fn builtin_queries(&self, is_admin: bool) -> Vec<Builtin> {
        let mut builtins = self.builtins.to_vec();
        if is_admin {
            builtins.extend_from_slice(self.admin_builtins);
        }
        builtins
    }

    /// `getQueryManagementURI()`.
    pub(crate) fn management_uri(&self) -> String {
        format!("{}query/edit/", self.uri)
    }
}

const fn engine(
    class: &'static str,
    uri: &'static str,
    builtins: &'static [Builtin],
) -> SearchEngine {
    SearchEngine {
        class,
        uri,
        builtins,
        admin_builtins: &[],
    }
}

/// The engines of Rust's pages.
pub(crate) const ENGINES: &[SearchEngine] = &[
    engine(
        "DifferentialRevisionSearchEngine",
        "/differential/",
        REVISIONS,
    ),
    engine("PhabricatorFeedSearchEngine", "/feed/", FEED),
    engine(
        "PhabricatorNotificationSearchEngine",
        "/notification/",
        NOTIFICATIONS,
    ),
    engine("PhabricatorFlagSearchEngine", "/flag/", FLAGS),
    engine(
        "PhabricatorDashboardSearchEngine",
        "/dashboard/",
        DASHBOARDS,
    ),
    engine(
        "PhabricatorDashboardPanelSearchEngine",
        "/dashboard/panel/",
        PANELS,
    ),
    engine(
        "PhabricatorDashboardPortalSearchEngine",
        "/portal/",
        &[("all", "All Portals")],
    ),
    SearchEngine {
        class: "PhabricatorPeopleSearchEngine",
        uri: "/people/",
        builtins: PEOPLE,
        admin_builtins: &[("approval", "Approval Queue")],
    },
    engine("PhabricatorProjectSearchEngine", "/project/", PROJECTS),
    engine(
        "HarbormasterBuildableSearchEngine",
        "/harbormaster/",
        &[("all", "All Buildables")],
    ),
    engine(
        "HarbormasterBuildSearchEngine",
        "/harbormaster/build/",
        BUILDS,
    ),
    engine(
        "HarbormasterBuildPlanSearchEngine",
        "/harbormaster/plan/",
        &[("active", "Active Plans"), ("all", "All Plans")],
    ),
    engine("HeraldRuleSearchEngine", "/herald/", HERALD_RULES),
    engine(
        "PhabricatorSearchApplicationSearchEngine",
        "/search/",
        FULLTEXT,
    ),
    engine(
        "HeraldTranscriptSearchEngine",
        "/herald/transcript/",
        &[("all", "All Transcripts")],
    ),
    engine(
        "HeraldWebhookSearchEngine",
        "/herald/webhook/",
        &[("active", "Active"), ("all", "All")],
    ),
    engine(
        "PhabricatorRepositorySearchEngine",
        "/diffusion/",
        REPOSITORIES,
    ),
    engine(
        "PhabricatorCommitSearchEngine",
        "/diffusion/commit/",
        COMMITS,
    ),
    engine("PhabricatorFileSearchEngine", "/file/", FILES),
    engine(
        "PhabricatorPeopleLogSearchEngine",
        "/people/logs/",
        &[("all", "All")],
    ),
    engine(
        "DiffusionRepositoryIdentitySearchEngine",
        "/diffusion/identity/",
        &[("all", "All Identities")],
    ),
];

/// The builtin queries of [`ENGINES`] which `getBuiltinQueryNames()` lists
/// only for logged-in viewers (`isLoggedIn()`): a logged-out visitor has
/// none of them.
const LOGGED_IN_BUILTINS: &[(&str, &[&str])] = &[
    (
        "DifferentialRevisionSearchEngine",
        &[
            "active",
            "action-with-needs-changes",
            "action-not-accepted",
            "authored",
        ],
    ),
    ("PhabricatorFeedSearchEngine", &["projects"]),
    ("PhabricatorProjectSearchEngine", &["joined", "watching"]),
    ("HeraldRuleSearchEngine", &["authored"]),
    (
        "PhabricatorCommitSearchEngine",
        &["active", "authored", "audited"],
    ),
    ("PhabricatorDashboardSearchEngine", &["authored"]),
    ("PhabricatorDashboardPanelSearchEngine", &["authored"]),
    ("PhabricatorFileSearchEngine", &["authored"]),
];

/// Whether the builtin query `key` of the engine `class` is one only
/// logged-in viewers have.
pub(crate) fn logged_in_only(class: &str, key: &str) -> bool {
    LOGGED_IN_BUILTINS
        .iter()
        .any(|(engine, keys)| *engine == class && keys.contains(&key))
}

/// The engine `class`, if Rust has its pages.
pub(crate) fn find(class: &str) -> Option<&'static SearchEngine> {
    ENGINES.iter().find(|engine| engine.class == class)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn administrators_get_more_builtin_queries() {
        let people = find("PhabricatorPeopleSearchEngine").expect("people");
        assert_eq!(people.builtin_queries(false), PEOPLE);
        assert_eq!(
            people.builtin_queries(true).last(),
            Some(&("approval", "Approval Queue"))
        );
        assert_eq!(people.management_uri(), "/people/query/edit/");
        assert!(find("ManiphestTaskSearchEngine").is_none());
    }

    #[test]
    fn logged_in_builtins_are_builtins() {
        for (class, keys) in LOGGED_IN_BUILTINS {
            let engine = find(class).expect("engine");
            for key in *keys {
                assert!(
                    engine.builtins.iter().any(|(k, _)| k == key),
                    "{class} {key}"
                );
            }
        }
        assert!(logged_in_only("PhabricatorFeedSearchEngine", "projects"));
        assert!(!logged_in_only("PhabricatorFeedSearchEngine", "all"));
    }

    #[test]
    fn engines_are_listed_once() {
        for (index, engine) in ENGINES.iter().enumerate() {
            assert!(
                ENGINES[index + 1..]
                    .iter()
                    .all(|other| other.class != engine.class),
                "{}",
                engine.class
            );
        }
    }
}
