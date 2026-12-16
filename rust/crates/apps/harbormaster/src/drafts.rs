//! The builds which hold a draft revision from being submitted for review
//! (`DifferentialRevision::loadImpactfulBuildsForBuildablePHIDs()`): the
//! statuses the query asks for, and the filter of the plans' "Hold Drafts"
//! behavior. The engine's buildable status of revisions
//! (`newBuildableStatus()`) and the revision page's draft warning
//! (`DifferentialDraftField`) both use them.

/// The statuses of the builds `loadImpactfulBuildsForBuildablePHIDs()`
/// loads (`withBuildStatuses()`).
pub const IMPACTFUL_STATUSES: [&str; 8] = [
    "inactive",
    "pending",
    "building",
    "failed",
    "aborted",
    "error",
    "paused",
    "deadlocked",
];

/// `HarbormasterBuild::isComplete()`.
#[must_use]
pub fn is_complete(status: &str) -> bool {
    matches!(
        status,
        "passed" | "failed" | "aborted" | "error" | "deadlocked"
    )
}

/// Whether a build with `status`, of a plan whose "Hold Drafts" option is
/// `hold`, holds drafts: a plan which "Never" holds them doesn't, one
/// which holds them "While Building" only until the build completes.
/// `None` is a plan the viewer can't see, which has the generic options
/// (T13526).
#[must_use]
pub fn holds_drafts(status: &str, hold: Option<&str>) -> bool {
    match hold {
        Some("never") => false,
        Some("building") => !is_complete(status),
        _ => true,
    }
}

/// The statuses `DifferentialDraftField` counts as failures (its
/// `$blocking_map`); the other impactful builds are still to pass.
#[must_use]
pub fn is_blocking(status: &str) -> bool {
    matches!(
        status,
        "failed" | "aborted" | "error" | "paused" | "deadlocked"
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hold_drafts() {
        assert!(holds_drafts("passed", None));
        assert!(holds_drafts("failed", Some("always")));
        assert!(!holds_drafts("building", Some("never")));
        assert!(holds_drafts("building", Some("building")));
        assert!(holds_drafts("paused", Some("building")));
        assert!(!holds_drafts("failed", Some("building")));
        assert!(is_blocking("paused"));
        assert!(!is_blocking("building"));
        assert!(!is_blocking("inactive"));
    }
}
