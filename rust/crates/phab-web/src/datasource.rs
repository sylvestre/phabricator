//! `/typeahead/class/<class>/` (`PhabricatorTypeaheadModularDatasourceController`):
//! the results PHP's tokenizers and autocompletes load as they are typed
//! in, byte for byte as PHP's `AphrontAjaxResponse` sends them.
//!
//! Ported datasources: users (`PhabricatorPeopleDatasource`), projects
//! (`PhabricatorProjectDatasource`, with its `policy` and `autocomplete`
//! parameters), reviewers (`DifferentialReviewerDatasource` and
//! `DifferentialBlockingReviewerDatasource`), and users and projects
//! together: the subscribers of edit forms and Herald actions
//! (`PhabricatorMetaMTAMailableDatasource`) and Herald's fields
//! (`PhabricatorProjectOrUserDatasource`); and the search forms' users
//! and subscribers with the results of the `viewer()` and `members()`
//! functions (`PhabricatorPeopleUserFunctionDatasource`,
//! `PhabricatorMetaMTAMailableFunctionDatasource`,
//! `PhabricatorProjectMembersDatasource`, `PhabricatorViewerDatasource`),
//! remarkup's emoji (`PhabricatorEmojiDatasource`), and the repositories
//! and symbols of Diffusion (`DiffusionRepositoryDatasource`,
//! `DiffusionSymbolDatasource`), its auditors (`DiffusionAuditorDatasource`,
//! `DiffusionAuditorFunctionDatasource`) and identities' assignees
//! (`DiffusionIdentityAssigneeDatasource`, with `unassigned()`), and the
//! owners' functions on their own (`PhabricatorPeopleAnyOwnerDatasource`,
//! `PhabricatorPeopleNoOwnerDatasource`). The composite datasources'
//! phases (names starting with what was typed first, then the others),
//! sorting and limits are reproduced as `PhabricatorTypeaheadCompositeDatasource`
//! runs them. The browse dialog of users is [`browse`]'s. PHP keeps
//! (421): other datasources, the other browse dialogs and their
//! selections, the debug page of requests which aren't Ajax,
//! typed functions (`blocking(...`), users who are away (their availability
//! colour) or whose availability comes from calendar events, projects
//! hidden by policy among a full page, and names whose lowercase PHP's
//! `mb_strtolower()` might write differently (uppercase letters beyond
//! Latin and Cyrillic).

use std::collections::HashMap;
use std::sync::Arc;

use axum::body::{Body, Bytes};
use axum::extract::{Path, RawQuery, State};
use axum::http::{HeaderMap, HeaderValue, header};
use axum::response::Response;
use md5::{Digest as _, Md5};
use phab_app_differential::repository;
use phab_app_project::{Project, typeahead as projects};
use phab_auth::User;
use phab_conduit::Method as _;
use phab_core::Phid;
use serde_json::{Value, json};

use crate::error::PageError;
use crate::php_headers::{self, Options};
use crate::state::WebState;
use crate::system::catalog;
use crate::viewer::WebUser;

pub(crate) mod browse;

/// `$limit` of the controller; it asks for one more.
const LIMIT: usize = 100;

const PEOPLE: &str = "PhabricatorPeopleDatasource";
const PROJECTS: &str = "PhabricatorProjectDatasource";
const REVIEWERS: &str = "DifferentialReviewerDatasource";
const BLOCKING: &str = "DifferentialBlockingReviewerDatasource";
const MAILABLE: &str = "PhabricatorMetaMTAMailableDatasource";
const PROJECT_OR_USER: &str = "PhabricatorProjectOrUserDatasource";
const PEOPLE_FUNCTIONS: &str = "PhabricatorPeopleUserFunctionDatasource";
const MAILABLE_FUNCTIONS: &str = "PhabricatorMetaMTAMailableFunctionDatasource";
const MEMBERS: &str = "PhabricatorProjectMembersDatasource";
const VIEWER: &str = "PhabricatorViewerDatasource";
const EMOJI: &str = "PhabricatorEmojiDatasource";
const REPOSITORIES: &str = "DiffusionRepositoryDatasource";
const SYMBOLS: &str = "DiffusionSymbolDatasource";
const LOGICAL: &str = "PhabricatorProjectLogicalDatasource";
const PROJECT_OR_USER_FUNCTIONS: &str = "PhabricatorProjectOrUserFunctionDatasource";
const PROJECT_USER_FUNCTIONS: &str = "PhabricatorProjectUserFunctionDatasource";
const REVIEWER_FUNCTIONS: &str = "DifferentialReviewerFunctionDatasource";
const AUDITOR_FUNCTIONS: &str = "DiffusionAuditorFunctionDatasource";
const AUDITORS: &str = "DiffusionAuditorDatasource";
const IDENTITY_ASSIGNEES: &str = "DiffusionIdentityAssigneeDatasource";
const RESPONSIBLE: &str = "DifferentialResponsibleDatasource";
const OWNERS: &str = "PhabricatorPeopleOwnerDatasource";
const ANY_OWNER: &str = "PhabricatorPeopleAnyOwnerDatasource";
const NO_OWNER: &str = "PhabricatorPeopleNoOwnerDatasource";
const STATUS_FUNCTIONS: &str = "DifferentialRevisionStatusFunctionDatasource";
const REPOSITORY_FUNCTIONS: &str = "DiffusionRepositoryFunctionDatasource";
const TAGGED_REPOSITORIES: &str = "DiffusionTaggedRepositoriesFunctionDatasource";
const REFS: &str = "DiffusionRefDatasource";
const BUILD_STATUSES: &str = "HarbormasterBuildStatusDatasource";
const BUILD_PLANS: &str = "HarbormasterBuildPlanDatasource";
const DOCUMENT_TYPES: &str = "PhabricatorSearchDocumentTypeDatasource";
const USER_LOG_TYPES: &str = "PhabricatorUserLogTypeDatasource";
const OBJECT_TYPES: &str = "PhabricatorTransactionsObjectTypeDatasource";
const BUILD_INITIATORS: &str = "HarbormasterBuildInitiatorDatasource";

/// The applications whose datasources Rust runs, which the viewer may not
/// be able to use.
const APPLICATIONS: [&str; 8] = [
    "PhabricatorSearchApplication",
    "PhabricatorTransactionsApplication",
    "PhabricatorPeopleApplication",
    "PhabricatorHarbormasterApplication",
    "PhabricatorProjectApplication",
    "PhabricatorDifferentialApplication",
    "PhabricatorMetaMTAApplication",
    "PhabricatorDiffusionApplication",
];

const SEARCH: &str = "PhabricatorSearchDatasource";

/// The applications whose view policy gates the sources of the header's
/// search (`getUsableDatasources()` queries them with
/// `PhabricatorApplicationQuery`, installed or not).
const SEARCH_CLASSES: [&str; 3] = [
    "PhabricatorSearchApplication",
    "PhabricatorDiffusionApplication",
    "PhabricatorApplicationsApplication",
];

/// `PHASE_PREFIX` and `PHASE_CONTENT`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Phase {
    Prefix,
    Content,
}

impl Phase {
    fn key(self) -> &'static str {
        match self {
            Self::Prefix => "prefix",
            Self::Content => "content",
        }
    }
}

/// A datasource.
/// What a composite's `didLoadResults()` makes of its results.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Transform {
    None,
    /// `DifferentialBlockingReviewerDatasource`: `blocking(...)`.
    Blocking,
    /// `PhabricatorProjectMembersDatasource`: `members(...)`.
    Members,
    /// `PhabricatorProjectLogicalOrNotDatasource`: `any(...)` and
    /// `not(...)` of each project (no function typed: both).
    AnyNot,
    /// `PhabricatorProjectLogicalUserDatasource`: `projects(...)`.
    UserProjects,
    /// `DifferentialExactUserFunctionDatasource`: `exact(...)`.
    Exact,
    /// `DiffusionTaggedRepositoriesFunctionDatasource`: `tagged(...)`,
    /// the project's icon kept.
    Tagged,
}

/// The function sources whose one result is a fixed token, which
/// `filterResultsAgainstTokens()` keeps when its name matches what was
/// typed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Function {
    /// `PhabricatorProjectNoProjectsDatasource`: `null()`.
    NoProjects,
    /// `PhabricatorProjectLogicalViewerDatasource`: `viewerprojects()`,
    /// for users only.
    ViewerProjects,
    /// `PhabricatorProjectLogicalOnlyDatasource`: `only()`.
    Only,
    /// `DifferentialNoReviewersDatasource`: `none()`.
    NoReviewers,
    /// `PhabricatorPeopleNoOwnerDatasource`: `none()`.
    NoOwner,
    /// `PhabricatorPeopleAnyOwnerDatasource`: `anyone()`.
    AnyOwner,
    /// `DifferentialRevisionOpenStatusDatasource`: `open()`.
    OpenStatus,
    /// `DifferentialRevisionClosedStatusDatasource`: `closed()`.
    ClosedStatus,
    /// `DiffusionIdentityUnassignedDatasource`: `unassigned()`.
    Unassigned,
}

impl Function {
    /// `getDatasourceApplicationClass()`.
    fn application(self) -> &'static str {
        match self {
            Self::NoProjects | Self::ViewerProjects | Self::Only => "PhabricatorProjectApplication",
            Self::NoReviewers | Self::OpenStatus | Self::ClosedStatus => {
                "PhabricatorDifferentialApplication"
            }
            Self::NoOwner | Self::AnyOwner => "PhabricatorPeopleApplication",
            Self::Unassigned => "PhabricatorDiffusionApplication",
        }
    }

    /// The source's result (`newFunctionResult()`, then its own setters).
    fn item(self) -> Item {
        let (name, display_name, phid, icon) = match self {
            Self::NoProjects => (
                "null Not Tagged With Any Projects",
                Some("Not Tagged With Any Projects"),
                "null()",
                "fa-ban",
            ),
            Self::ViewerProjects => (
                "Current Viewer's Projects",
                None,
                "viewerprojects()",
                "fa-asterisk",
            ),
            Self::Only => ("Only", None, "only()", "fa-asterisk"),
            Self::NoReviewers => (
                "No Reviewers none",
                Some("No Reviewers"),
                "none()",
                "fa-ban",
            ),
            Self::NoOwner => ("No Owner none", Some("No Owner"), "none()", "fa-ban"),
            Self::AnyOwner => (
                "Any Owner anyone",
                Some("Any Owner"),
                "anyone()",
                "fa-certificate",
            ),
            // `newFunctionResult()`'s icon, which they keep.
            Self::OpenStatus => (
                "Any Open Status open",
                Some("Any Open Status"),
                "open()",
                "fa-asterisk",
            ),
            Self::ClosedStatus => (
                "Any Closed Status closed",
                Some("Any Closed Status"),
                "closed()",
                "fa-asterisk",
            ),
            Self::Unassigned => (
                "Unassigned unassigned",
                Some("Unassigned"),
                "unassigned()",
                "fa-ban",
            ),
        };
        // `addAttribute()`: the owners' functions, which users browse.
        let attributes = match self {
            Self::NoOwner => Some(vec!["Function", "Select results with no owner."]),
            Self::AnyOwner => Some(vec!["Function", "Select results with any owner."]),
            _ => None,
        };
        Item {
            name: name.to_owned(),
            display_name: display_name.map(str::to_owned),
            phid: phid.to_owned(),
            icon: Some(json!(icon)),
            token_type: Some("function"),
            unique: true,
            attributes,
            ..Item::default()
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Source {
    /// Users; `browse` is `setIsBrowse()`, which adds each user's handle
    /// (icon, image) and type.
    People { browse: bool },
    /// `DiffusionRepositoryDatasource`.
    Repositories,
    /// `DiffusionSymbolDatasource`.
    Symbols,
    /// `DiffusionRefDatasource` with its `refTypes` and `repositoryPHIDs`
    /// parameters (lists of strings).
    Refs {
        types: Vec<String>,
        repositories: Vec<String>,
    },
    /// `PhabricatorApplicationDatasource`.
    Applications,
    /// `PhabricatorTypeaheadMonogramDatasource`: the object a name names.
    Monogram,
    /// `PhabricatorViewerDatasource`: `viewer()`.
    Viewer,
    /// A source of one fixed function token.
    Function(Function),
    /// `DifferentialRevisionStatusDatasource`: every revision status
    /// (`DifferentialRevisionStatus::getAll()`), by display name.
    Statuses,
    /// `HarbormasterBuildStatusDatasource`: every build status
    /// (`HarbormasterBuildStatus::getBuildStatusMap()`), by name.
    BuildStatuses,
    /// `HarbormasterBuildPlanDatasource`: the build plans the viewer sees.
    BuildPlans,
    /// `HeraldRuleDatasource`: the Herald rules the viewer sees.
    HeraldRules,
    /// `PhabricatorUserLogTypeDatasource`: every user log type
    /// (`PhabricatorUserLogType::getAllLogTypes()`), by name.
    UserLogTypes,
    /// `PhabricatorTransactionsObjectTypeDatasource`: the object type of
    /// every transaction query class, by type name.
    ObjectTypes,
    /// `PhabricatorSearchDocumentTypeDatasource`: the fulltext indexable
    /// types of installed applications the viewer sees.
    DocumentTypes,
    /// `PhabricatorEmojiDatasource`: the emoji of `resources/emoji/manifest.json`
    /// (copied as `catalog/emoji.json`), for remarkup's autocomplete.
    Emoji,
    Projects {
        /// The `policy` parameter: no milestones.
        for_policy: bool,
        /// The `autocomplete` parameter: only projects with a hashtag.
        for_autocomplete: bool,
    },
    /// A composite datasource: the controller's runtime one, reviewers,
    /// blocking reviewers, subscribers, members...
    Composite {
        transform: Transform,
        application: Option<&'static str>,
        children: Vec<Self>,
    },
}

impl Source {
    /// `getDatasourceApplicationClass()`.
    fn application(&self) -> Option<&'static str> {
        match self {
            Self::People { .. } | Self::Viewer | Self::UserLogTypes => {
                Some("PhabricatorPeopleApplication")
            }
            Self::Repositories | Self::Symbols | Self::Refs { .. } => {
                Some("PhabricatorDiffusionApplication")
            }
            Self::Applications => Some("PhabricatorApplicationsApplication"),
            Self::Statuses => Some("PhabricatorDifferentialApplication"),
            Self::BuildStatuses | Self::BuildPlans => Some("PhabricatorHarbormasterApplication"),
            Self::DocumentTypes => Some("PhabricatorSearchApplication"),
            Self::ObjectTypes => Some("PhabricatorTransactionsApplication"),
            Self::HeraldRules => Some("PhabricatorHeraldApplication"),
            Self::Monogram | Self::Emoji => None,
            Self::Function(function) => Some(function.application()),
            Self::Projects { .. } => Some("PhabricatorProjectApplication"),
            Self::Composite { application, .. } => *application,
        }
    }

    fn blocking() -> Self {
        Self::Composite {
            transform: Transform::Blocking,
            application: Some("PhabricatorDifferentialApplication"),
            children: vec![Self::people(), Self::projects()],
        }
    }

    fn people() -> Self {
        Self::People { browse: false }
    }

    /// `PhabricatorSearchDatasource`: the quick search sources
    /// (`getAllQuickSearchDatasources()`, in the order of the extensions'
    /// classes), browsing.
    fn search() -> Self {
        Self::Composite {
            transform: Transform::None,
            application: Some("PhabricatorSearchApplication"),
            children: vec![
                Self::Repositories,
                Self::Symbols,
                Self::Applications,
                Self::Monogram,
                Self::People { browse: true },
                Self::projects(),
            ],
        }
    }

    fn members() -> Self {
        Self::Composite {
            transform: Transform::Members,
            application: Some("PhabricatorProjectApplication"),
            children: vec![Self::projects()],
        }
    }

    fn projects() -> Self {
        Self::Projects {
            for_policy: false,
            for_autocomplete: false,
        }
    }

    /// `PhabricatorProjectLogicalUserDatasource`: `projects(<user>)`.
    fn user_projects() -> Self {
        Self::Composite {
            transform: Transform::UserProjects,
            application: Some("PhabricatorProjectApplication"),
            children: vec![Self::people()],
        }
    }

    /// `PhabricatorProjectLogicalDatasource`: the project fields of
    /// search forms.
    fn logical() -> Self {
        let project_application = Some("PhabricatorProjectApplication");
        Self::Composite {
            transform: Transform::None,
            application: project_application,
            children: vec![
                Self::Function(Function::NoProjects),
                // `PhabricatorProjectLogicalAncestorDatasource`: its
                // projects as they are (it only changes how tokens
                // evaluate).
                Self::Composite {
                    transform: Transform::None,
                    application: project_application,
                    children: vec![Self::projects()],
                },
                // `PhabricatorProjectLogicalOrNotDatasource`.
                Self::Composite {
                    transform: Transform::AnyNot,
                    application: project_application,
                    children: vec![Self::projects()],
                },
                Self::Function(Function::ViewerProjects),
                Self::Function(Function::Only),
                Self::user_projects(),
            ],
        }
    }

    /// `PhabricatorProjectUserFunctionDatasource`.
    fn project_user_functions() -> Self {
        Self::Composite {
            transform: Transform::None,
            application: Some("PhabricatorProjectApplication"),
            children: vec![Self::user_projects()],
        }
    }

    /// `PhabricatorProjectOrUserFunctionDatasource`.
    fn project_or_user_functions() -> Self {
        Self::Composite {
            transform: Transform::None,
            application: None,
            children: vec![
                Self::Viewer,
                Self::people(),
                Self::projects(),
                Self::members(),
                Self::project_user_functions(),
            ],
        }
    }

    /// `PhabricatorPeopleOwnerDatasource`: the owners of search forms.
    fn owners() -> Self {
        Self::Composite {
            transform: Transform::None,
            application: None,
            children: vec![
                Self::Viewer,
                Self::Function(Function::NoOwner),
                Self::Function(Function::AnyOwner),
                Self::people(),
                Self::members(),
            ],
        }
    }

    /// `DifferentialRevisionStatusFunctionDatasource`.
    fn status_functions() -> Self {
        Self::Composite {
            transform: Transform::None,
            application: None,
            children: vec![
                Self::Statuses,
                Self::Function(Function::ClosedStatus),
                Self::Function(Function::OpenStatus),
            ],
        }
    }

    /// `DiffusionRepositoryFunctionDatasource`: its application is
    /// Differential's, as PHP declares it.
    fn repository_functions() -> Self {
        Self::Composite {
            transform: Transform::None,
            application: Some("PhabricatorDifferentialApplication"),
            children: vec![Self::tagged_repositories(), Self::Repositories],
        }
    }

    /// `DiffusionTaggedRepositoriesFunctionDatasource`: `tagged(...)` of
    /// each project.
    fn tagged_repositories() -> Self {
        Self::Composite {
            transform: Transform::Tagged,
            application: Some("PhabricatorProjectApplication"),
            children: vec![Self::projects()],
        }
    }

    /// `DiffusionRefDatasource`: its parameters are lists of strings
    /// (`withRefTypes()`, `withRepositoryPHIDs()`, read when truthy);
    /// others are PHP's.
    fn refs(parameters: &serde_json::Map<String, Value>) -> Option<Self> {
        let list = |name: &str| -> Option<Vec<String>> {
            match parameters.get(name) {
                None => Some(Vec::new()),
                Some(value) if !phab_core::php::is_truthy(value) => Some(Vec::new()),
                Some(Value::Array(items)) => items
                    .iter()
                    .map(|item| item.as_str().map(str::to_owned))
                    .collect(),
                Some(_) => None,
            }
        };
        Some(Self::Refs {
            types: list("refTypes")?,
            repositories: list("repositoryPHIDs")?,
        })
    }

    /// The datasource of a class, with its parameters.
    /// `HarbormasterBuildInitiatorDatasource`: applications, the people
    /// function's (`PhabricatorPeopleUserFunctionDatasource`) and Herald
    /// rules.
    fn build_initiators() -> Self {
        Self::Composite {
            transform: Transform::None,
            application: None,
            children: vec![
                Self::Applications,
                Self::people_functions(),
                Self::HeraldRules,
            ],
        }
    }

    /// `PhabricatorPeopleUserFunctionDatasource`.
    fn people_functions() -> Self {
        Self::Composite {
            transform: Transform::None,
            application: None,
            children: vec![Self::Viewer, Self::people(), Self::members()],
        }
    }

    fn for_class(class: &str, parameters: &serde_json::Map<String, Value>) -> Option<Self> {
        let parameter = |name: &str| parameters.get(name).is_some_and(phab_core::php::is_truthy);
        Some(match class {
            PEOPLE => Self::people(),
            PROJECTS => Self::Projects {
                for_policy: parameter("policy"),
                for_autocomplete: parameter("autocomplete"),
            },
            REVIEWERS => Self::Composite {
                transform: Transform::None,
                application: Some("PhabricatorDifferentialApplication"),
                children: vec![Self::people(), Self::projects(), Self::blocking()],
            },
            BLOCKING => Self::blocking(),
            SEARCH => Self::search(),
            MAILABLE => Self::Composite {
                transform: Transform::None,
                application: Some("PhabricatorMetaMTAApplication"),
                children: vec![Self::people(), Self::projects()],
            },
            PEOPLE_FUNCTIONS => Self::people_functions(),
            MAILABLE_FUNCTIONS => Self::Composite {
                transform: Transform::None,
                application: Some("PhabricatorMetaMTAApplication"),
                children: vec![
                    Self::Viewer,
                    Self::people(),
                    Self::members(),
                    Self::projects(),
                ],
            },
            MEMBERS => Self::members(),
            VIEWER => Self::Viewer,
            EMOJI => Self::Emoji,
            REPOSITORIES => Self::Repositories,
            SYMBOLS => Self::Symbols,
            PROJECT_OR_USER => Self::Composite {
                transform: Transform::None,
                application: None,
                children: vec![Self::people(), Self::projects()],
            },
            LOGICAL => Self::logical(),
            PROJECT_USER_FUNCTIONS => Self::project_user_functions(),
            PROJECT_OR_USER_FUNCTIONS => Self::project_or_user_functions(),
            REVIEWER_FUNCTIONS => Self::Composite {
                transform: Transform::None,
                application: Some("PhabricatorDifferentialApplication"),
                children: vec![
                    Self::project_or_user_functions(),
                    Self::Function(Function::NoReviewers),
                ],
            },
            AUDITOR_FUNCTIONS => Self::Composite {
                transform: Transform::None,
                application: Some("PhabricatorDiffusionApplication"),
                children: vec![Self::project_or_user_functions()],
            },
            AUDITORS => Self::Composite {
                transform: Transform::None,
                application: Some("PhabricatorDiffusionApplication"),
                children: vec![Self::people(), Self::projects()],
            },
            OWNERS => Self::owners(),
            // The owners' functions on their own (`anyone()`, `none()`).
            ANY_OWNER => Self::Function(Function::AnyOwner),
            NO_OWNER => Self::Function(Function::NoOwner),
            STATUS_FUNCTIONS => Self::status_functions(),
            REPOSITORY_FUNCTIONS => Self::repository_functions(),
            TAGGED_REPOSITORIES => Self::tagged_repositories(),
            REFS => return Self::refs(parameters),
            BUILD_STATUSES => Self::BuildStatuses,
            BUILD_PLANS => Self::BuildPlans,
            USER_LOG_TYPES => Self::UserLogTypes,
            OBJECT_TYPES => Self::ObjectTypes,
            // A composite without an application of its own.
            BUILD_INITIATORS => Self::build_initiators(),
            DOCUMENT_TYPES => Self::DocumentTypes,
            // No application of its own.
            IDENTITY_ASSIGNEES => Self::Composite {
                transform: Transform::None,
                application: None,
                children: vec![Self::people(), Self::Function(Function::Unassigned)],
            },
            RESPONSIBLE => Self::Composite {
                transform: Transform::None,
                application: Some("PhabricatorDifferentialApplication"),
                children: vec![
                    // `DifferentialResponsibleUserDatasource`.
                    Self::Composite {
                        transform: Transform::None,
                        application: Some("PhabricatorDifferentialApplication"),
                        children: vec![Self::people()],
                    },
                    // `DifferentialResponsibleViewerFunctionDatasource`:
                    // `viewer()`, as `PhabricatorViewerDatasource` (its
                    // application, name, icon and PHID).
                    Self::Viewer,
                    // `DifferentialExactUserFunctionDatasource`.
                    Self::Composite {
                        transform: Transform::Exact,
                        application: Some("PhabricatorPeopleApplication"),
                        children: vec![Self::people()],
                    },
                    Self::projects(),
                ],
            },
            _ => return None,
        })
    }
}

/// A `PhabricatorTypeaheadResult`.
#[derive(Debug, Clone, Default, PartialEq)]
struct Item {
    name: String,
    uri: Option<String>,
    phid: String,
    priority_string: Option<String>,
    display_name: Option<String>,
    display_type: Option<Value>,
    image_uri: Option<String>,
    priority_type: Option<&'static str>,
    icon: Option<Value>,
    /// The icon of the PHID type, used when `icon` is empty.
    default_icon: Option<&'static str>,
    closed: Option<&'static str>,
    /// `setImageSprite()`.
    image_sprite: Option<String>,
    color: Option<String>,
    token_type: Option<&'static str>,
    autocomplete: Option<String>,
    phase: Option<Phase>,
    /// `setUnique()`: special parameter functions, sorted first.
    unique: bool,
    /// The PHID is an integer: PHP's array keys turn the emoji short names
    /// which are decimal integers (`100`, `-1`) into integers.
    integer_phid: bool,
    /// Browsing: the handle's subtitle (`addAttribute()`), which the wire
    /// format leaves out.
    subtitle: Option<String>,
    /// Browsing: an administrator's attribute.
    admin: bool,
    /// Browsing: the attributes of a function's result (`addAttribute()`
    /// of `newFunctionResult()` and of the source), text; `None` for the
    /// results whose attributes Rust doesn't keep.
    attributes: Option<Vec<&'static str>>,
}

impl Item {
    /// `getSortKey()`.
    fn sort_key(&self) -> String {
        let prefix = if self.unique { 'A' } else { 'B' };
        format!("{prefix}{}", lowercase(&self.name))
    }

    /// `getWireFormat()`: trailing `null`s are dropped.
    fn wire_format(&self) -> Value {
        let text = |value: &Option<String>| value.as_ref().map_or(Value::Null, |text| json!(text));
        let icon = match &self.icon {
            Some(icon) if phab_core::php::is_truthy(icon) => icon.clone(),
            _ => self.default_icon.map_or(Value::Null, |icon| json!(icon)),
        };
        let mut data = vec![
            json!(self.name),
            text(&self.uri),
            match self.phid.parse::<i64>() {
                Ok(number) if self.integer_phid => json!(number),
                _ => json!(self.phid),
            },
            text(&self.priority_string),
            text(&self.display_name),
            self.display_type.clone().unwrap_or(Value::Null),
            text(&self.image_uri),
            self.priority_type.map_or(Value::Null, |kind| json!(kind)),
            icon,
            self.closed.map_or(Value::Null, |closed| json!(closed)),
            text(&self.image_sprite),
            text(&self.color),
            self.token_type.map_or(Value::Null, |kind| json!(kind)),
            if self.unique { json!(1) } else { Value::Null },
            text(&self.autocomplete),
            self.phase.map_or(Value::Null, |phase| json!(phase.key())),
            Value::Null,
        ];
        while data.last() == Some(&Value::Null) {
            data.pop();
        }
        Value::Array(data)
    }
}

/// `phutil_utf8_strtolower()` (`mb_strtolower()`) of text Rust lowercases
/// as PHP does: the pages refuse others first (see [`check_case`]).
fn lowercase(text: &str) -> String {
    if text.is_ascii() {
        text.to_ascii_lowercase()
    } else {
        text.to_lowercase()
    }
}

/// Whether `mb_strtolower()` of PHP 8.4 (Unicode 16) and Rust's
/// `to_lowercase()` agree on `character`: ASCII, and the Latin, Greek and
/// Cyrillic blocks, whose mappings are stable (checked against PHP's for
/// every character of these blocks), but the capital sigma, whose final
/// form depends on what follows it, and the dotted capital I, whose
/// lowercase is two characters. Elsewhere, characters lowercasing to
/// themselves.
fn lowercases_like_php(character: char) -> bool {
    if character.is_ascii() {
        return true;
    }
    let known = matches!(character, '\u{c0}'..='\u{24f}' | '\u{370}'..='\u{3ff}' | '\u{400}'..='\u{52f}')
        && !matches!(character, '\u{3a3}' | '\u{130}');
    known || character.to_lowercase().eq(std::iter::once(character))
}

/// Keyset paging of a policy filtered list ordered by `(name ASC, id
/// DESC)`: asks `fetch` for `limit + 1` rows after the last key read (none
/// at first), each with its key and its item when the viewer sees it, until
/// `limit` visible items are found or a page comes back short. Items are
/// deduplicated by PHID, so a row moved behind the cursor between two pages
/// (a rename) is listed once.
async fn keyset_pages<F, Fut>(limit: usize, mut fetch: F) -> Result<Vec<Item>, PageError>
where
    F: FnMut(Option<(String, i64)>, usize) -> Fut,
    Fut: std::future::Future<Output = Result<Vec<((String, i64), Option<Item>)>, PageError>>,
{
    let chunk = limit + 1;
    let mut items: Vec<Item> = Vec::new();
    let mut seen = std::collections::HashSet::new();
    let mut after: Option<(String, i64)> = None;
    while items.len() < limit {
        let page = fetch(after.clone(), chunk).await?;
        let short = page.len() < chunk;
        for (key, item) in page {
            after = Some(key);
            if items.len() >= limit {
                continue;
            }
            if let Some(item) = item
                && seen.insert(item.phid.clone())
            {
                items.push(item);
            }
        }
        if short {
            break;
        }
    }
    Ok(items)
}

/// Whether `mb_strtolower()` and [`lowercase()`] agree on `text`.
fn check_case(text: &str) -> Result<(), PageError> {
    if !text.chars().all(lowercases_like_php) {
        return Err(PageError::Fallback(
            "a typeahead name whose lowercase Rust might not write as PHP",
        ));
    }
    Ok(())
}

/// `PhabricatorTypeaheadDatasource::tokenizeString()`.
fn tokenize(text: &str) -> Vec<String> {
    let text = lowercase(text);
    let text = text.trim_matches(|c: char| matches!(c, ' ' | '\t' | '\n' | '\r' | '\0' | '\x0B'));
    let mut tokens: Vec<String> = Vec::new();
    // `\s` of PCRE without UCP is ASCII whitespace.
    let separator = |c: char| {
        matches!(
            c,
            ' ' | '\t' | '\n' | '\x0B' | '\x0C' | '\r' | '[' | ']' | '(' | ')' | '-'
        )
    };
    for token in text.split(separator) {
        if !token.is_empty() && !tokens.iter().any(|known| known == token) {
            tokens.push(token.to_owned());
        }
    }
    tokens
}

/// `getNameTokensForQuery()`: the five longest tokens, longest first.
fn longest_tokens(tokens: Vec<String>) -> Vec<String> {
    let mut tokens = tokens;
    tokens.sort_by_key(|token| std::cmp::Reverse(token.len()));
    tokens.truncate(5);
    tokens
}

/// One request's datasources and what they share.
struct Run<'a, S: WebState> {
    state: &'a S,
    viewer: &'a WebUser,
    raw: Option<String>,
    /// The applications the viewer can use, by class.
    applications: HashMap<&'static str, bool>,
}

impl<S: WebState> Run<'_, S> {
    /// `getPrefixQuery()`.
    fn prefix_query(&self) -> String {
        lowercase(self.raw.as_deref().unwrap_or(""))
    }

    /// `loadResultsForPhase()` of `source`: `limit` is the phase's,
    /// `self_limit` what `setLimit()` gave the source, `prefix` the
    /// `prefixString` of a composite.
    async fn load(
        &self,
        source: &Source,
        phase: Phase,
        limit: usize,
        self_limit: usize,
        prefix: Option<&str>,
    ) -> Result<Vec<Item>, PageError> {
        let Source::Composite { children, .. } = source else {
            return match source {
                Source::People { browse } => self.people(phase, limit, *browse).await,
                Source::Repositories => self.repositories(limit).await,
                Source::Symbols => self.symbols().await,
                Source::Refs {
                    types,
                    repositories,
                } => self.refs(limit, types, repositories).await,
                Source::Applications => self.applications_source().await,
                Source::Monogram => self.monogram().await,
                Source::Viewer => Ok(self.viewer_function()),
                Source::Function(function) => Ok(self.function(*function)),
                Source::Emoji => Ok(self.filter_against_tokens(emoji())),
                Source::Statuses => Ok(self.filter_against_tokens(statuses())),
                Source::BuildStatuses => Ok(self.filter_against_tokens(build_statuses())),
                Source::BuildPlans => self.build_plans(limit).await,
                Source::UserLogTypes => Ok(self.filter_against_tokens(user_log_types())),
                Source::ObjectTypes => Ok(self.filter_against_tokens(object_types())),
                Source::HeraldRules => self.herald_rules().await,
                Source::DocumentTypes => {
                    let types = self.document_types().await?;
                    Ok(self.filter_against_tokens(types))
                }
                Source::Projects {
                    for_policy,
                    for_autocomplete,
                } => {
                    self.projects(phase, limit, *for_policy, *for_autocomplete)
                        .await
                }
                Source::Composite { .. } => unreachable!("handled above"),
            };
        };
        let mut results = Vec::new();
        for child in children {
            if let Some(application) = child.application()
                && !self.applications.get(application).copied().unwrap_or(false)
            {
                continue;
            }
            // Each child is a fresh clone: its own prefix is only set in
            // the prefix phase.
            let child_prefix = (phase == Phase::Prefix).then(|| self.prefix_query());
            // 150% of what the phase needs, doubling the overfetch until
            // enough results of the phase survive or the source has no
            // more.
            let mut factor = 3;
            loop {
                let total = (limit * factor).div_ceil(2) + 1;
                let found =
                    Box::pin(self.load(child, phase, limit, total, child_prefix.as_deref()))
                        .await?;
                let unfiltered = found.len();
                let found = filter_phase(phase, did_load(child, found), prefix);
                if unfiltered < total || found.len() >= total {
                    results.extend(found);
                    break;
                }
                factor *= 2;
            }
        }
        // `msort()` is stable.
        results.sort_by_cached_key(Item::sort_key);
        results.truncate(self_limit);
        Ok(results)
    }

    /// `PhabricatorViewerDatasource::loadResults()`: `viewer()`, when its
    /// name matches what was typed (`filterResultsAgainstTokens()`).
    fn viewer_function(&self) -> Vec<Item> {
        // Only for users (`getPHID()`).
        if self.viewer.is_anonymous() {
            return Vec::new();
        }
        let item = Item {
            name: "Current Viewer".to_owned(),
            phid: "viewer()".to_owned(),
            icon: Some(json!("fa-user")),
            token_type: Some("function"),
            unique: true,
            attributes: Some(vec!["Function", "Select current viewer."]),
            ..Item::default()
        };
        let names = tokenize(&item.name);
        let matches = tokenize(self.raw.as_deref().unwrap_or(""))
            .iter()
            .all(|token| names.iter().any(|name| name.starts_with(token.as_str())));
        if matches { vec![item] } else { Vec::new() }
    }

    /// The `loadResults()` of a function source: its token, when its name
    /// matches what was typed (`filterResultsAgainstTokens()`);
    /// `viewerprojects()` only for users (`getPHID()`).
    fn function(&self, function: Function) -> Vec<Item> {
        if function == Function::ViewerProjects && self.viewer.is_anonymous() {
            return Vec::new();
        }
        self.filter_against_tokens(vec![function.item()])
    }

    /// `PhabricatorPeopleDatasource::loadResults()`.
    async fn people(
        &self,
        phase: Phase,
        limit: usize,
        browse: bool,
    ) -> Result<Vec<Item>, PageError> {
        let database = self.state.database();
        let limit = u32::try_from(limit).unwrap_or(u32::MAX);
        let users = match phase {
            Phase::Prefix => {
                phab_auth::user::search_for_datasource(
                    database,
                    Some(&self.prefix_query()),
                    &[],
                    limit,
                )
                .await?
            }
            Phase::Content => {
                let tokens = tokenize(self.raw.as_deref().unwrap_or(""));
                phab_auth::user::search_for_datasource(database, None, &tokens, limit).await?
            }
        };
        let phids: Vec<Phid> = users.iter().map(|user| user.phid.clone()).collect();
        match phab_auth::user::any_away(database, &phids, self.state.now()).await? {
            Some(false) => {}
            Some(true) => return Err(PageError::Fallback("a user who is away")),
            None => return Err(PageError::Fallback("availability from calendar events")),
        }
        let mut items = Vec::new();
        for user in &users {
            let mut item = user_item(user)?;
            if browse {
                self.browse_user(user, &mut item).await?;
            }
            items.push(item);
        }
        Ok(items)
    }

    /// What browsing adds to a user's result: its handle's icon and image,
    /// and its type.
    async fn browse_user(&self, user: &User, item: &mut Item) -> Result<(), PageError> {
        let database = self.state.database();
        // `PhabricatorPeopleUserPHIDType::loadHandles()`.
        let (icon, subtitle) = if user.is_mailing_list {
            (Some("fa-envelope-o"), "Mailing List".to_owned())
        } else {
            let profile = phab_app_people::profile::load_profile(database, &user.phid).await?;
            (profile.icon_class(), profile.display_title().to_owned())
        };
        item.subtitle = Some(subtitle);
        item.admin = user.is_admin;
        item.icon = icon.map(|icon| json!(icon));
        let image = crate::profile_images::uri(database, self.state.config(), user)
            .await?
            .ok_or(PageError::Fallback("profile images PHP must cache"))?;
        item.image_uri = Some(image);
        item.display_type = Some(json!(if user.is_admin {
            "Administrator"
        } else {
            "User"
        }));
        Ok(())
    }

    /// `DiffusionRepositoryDatasource::loadResults()`: the repositories
    /// whose name, callsign or short name start with the query, by name.
    async fn repositories(&self, limit: usize) -> Result<Vec<Item>, PageError> {
        let state = self.state;
        let database = state.database();
        let raw = self.raw.as_deref().unwrap_or("");
        let mut conditions = Vec::new();
        let mut values = Vec::new();
        if !raw.is_empty() {
            // `withDatasourceQuery()`: "rP" matches the callsigns starting
            // with "P".
            let query = raw.trim_matches(|c| matches!(c, ' ' | '\t' | '\n' | '\r' | '\0' | '\x0B'));
            let callsign = query.strip_prefix('r').unwrap_or(query);
            conditions.push("(r.name LIKE ? OR r.callsign LIKE ? OR r.repositorySlug LIKE ?)");
            for value in [query, callsign, query] {
                values.push(format!("{}%", phab_db::like_escape(value)));
            }
        }
        let sql = format!(
            "SELECT r.phid FROM {} r {} ORDER BY r.name ASC, r.id DESC",
            database.table("repository", "repository"),
            if conditions.is_empty() {
                String::new()
            } else {
                format!("WHERE {}", conditions.join(" AND "))
            },
        );
        let phids: Vec<Phid> = phab_db::bind_all(phab_db::sqlx::query(&sql), values.iter())
            .fetch_all(database.pool())
            .await
            .map_err(phab_db::DbError::from)?
            .iter()
            .map(|row| phab_db::rows::text(row, "phid").map(Phid::new))
            .collect::<Result<_, _>>()?;
        let loaded = repository::load(database, &phids).await?;
        let visible = repository::visible(
            database,
            state.config(),
            &self.viewer.user.viewer(),
            loaded,
            state.now(),
        )
        .await
        .map_err(|error| PageError::Internal(Box::new(error)))?;
        // The query's order (PHP pages through the policy filter).
        let mut items = Vec::new();
        for phid in &phids {
            if items.len() >= limit {
                break;
            }
            let Some(repository) = visible.iter().find(|repository| repository.phid == *phid)
            else {
                continue;
            };
            let monogram = repository.monogram();
            let mut parts = vec![repository.name.clone()];
            parts.extend(repository.slug.clone());
            parts.extend(repository.callsign.clone());
            parts.push(format!("R{}", repository.id));
            if let Some(callsign) = &repository.callsign {
                parts.push(format!("r{callsign}"));
            }
            let item = Item {
                name: parts.join("\n"),
                display_name: Some(format!("{monogram} {}", repository.name)),
                uri: Some(repository.uri()),
                phid: repository.phid.as_str().to_owned(),
                priority_string: Some(monogram),
                priority_type: Some("repo"),
                image_sprite: Some(format!("{SPRITE} {REPOSITORY_ICON}")),
                display_type: Some(json!("Repository")),
                default_icon: Some(REPOSITORY_ICON),
                closed: (!repository.is_tracked()).then_some("Inactive"),
                ..Item::default()
            };
            check_case(&item.name)?;
            items.push(item);
        }
        Ok(items)
    }

    /// `DiffusionSymbolDatasource::loadResults()`: the first 15 symbols
    /// starting with the query, of repositories the viewer can see.
    async fn symbols(&self) -> Result<Vec<Item>, PageError> {
        let Some(raw) = self.raw.as_deref().filter(|raw| !raw.is_empty()) else {
            return Ok(Vec::new());
        };
        if !phab_core::php::is_truthy_str(raw) {
            // `DiffusionSymbolQuery` throws without a truthy prefix.
            return Err(PageError::Fallback("a symbol prefix PHP refuses"));
        }
        let state = self.state;
        let database = state.database();
        let sql = format!(
            "SELECT repositoryPHID, symbolName, symbolType, symbolLanguage, pathID, lineNumber \
             FROM {} WHERE (symbolName LIKE ?) ORDER BY symbolName ASC LIMIT 15",
            database.table("repository", "repository_symbol"),
        );
        let symbols = phab_db::sqlx::query(&sql)
            .bind(format!("{}%", phab_db::like_escape(raw)))
            .fetch_all(database.pool())
            .await
            .map_err(phab_db::DbError::from)?;
        if symbols.is_empty() {
            return Ok(Vec::new());
        }
        let text = |row, column| phab_db::rows::text(row, column);
        let mut path_ids = Vec::new();
        let mut repository_phids = Vec::new();
        for symbol in &symbols {
            path_ids.push(phab_db::rows::int(symbol, "pathID")?);
            repository_phids.push(Phid::new(text(symbol, "repositoryPHID")?));
        }
        repository_phids.sort();
        repository_phids.dedup();
        let sql = format!(
            "SELECT id, path FROM {} WHERE id IN ({})",
            database.table("repository", "repository_path"),
            phab_db::placeholders(path_ids.len()),
        );
        let path_rows = phab_db::bind_all(phab_db::sqlx::query(&sql), path_ids.iter())
            .fetch_all(database.pool())
            .await
            .map_err(phab_db::DbError::from)?;
        let paths: HashMap<i64, String> = path_rows
            .iter()
            .map(|row| Ok((phab_db::rows::int(row, "id")?, text(row, "path")?)))
            .collect::<Result<_, phab_db::DbError>>()?;
        let loaded = repository::load(database, &repository_phids).await?;
        let visible = repository::visible(
            database,
            state.config(),
            &self.viewer.user.viewer(),
            loaded,
            state.now(),
        )
        .await
        .map_err(|error| PageError::Internal(Box::new(error)))?;
        let mut items = Vec::new();
        for (symbol, path_id) in symbols.iter().zip(path_ids) {
            let phid = text(symbol, "repositoryPHID")?;
            let Some(repository) = visible.iter().find(|found| found.phid.as_str() == phid) else {
                continue;
            };
            let line = phab_db::rows::int(symbol, "lineNumber")?.to_string();
            let uri = phab_app_diffusion::find_symbols::symbol_path(
                repository,
                paths.get(&path_id).map(String::as_str),
                &line,
            );
            let name = text(symbol, "symbolName")?;
            let display_type = format!(
                "{} {} ({})",
                text(symbol, "symbolLanguage")?.to_ascii_uppercase(),
                ucwords(&text(symbol, "symbolType")?),
                repository.name
            );
            let item = Item {
                phid: hex::encode(Md5::digest(uri.as_bytes())),
                name: name.clone(),
                uri: Some(uri),
                display_name: Some(name),
                display_type: Some(json!(display_type)),
                priority_type: Some("symb"),
                image_sprite: Some(format!("{SPRITE} fa-code lightgreytext")),
                ..Item::default()
            };
            check_case(&item.name)?;
            items.push(item);
        }
        Ok(items)
    }

    /// `DiffusionRefDatasource::loadResults()`: the ref cursors whose raw
    /// name starts with the query (`refNameRaw LIKE ...%`, bytes compared),
    /// of the given types and repositories, newest first, of repositories
    /// the viewer can see (`willFilterPage()`), `limit` of them. Names not
    /// stored as UTF-8 are PHP's.
    #[expect(
        clippy::too_many_lines,
        reason = "the paged query, the visibility of each repository and the items in one loop"
    )]
    async fn refs(
        &self,
        limit: usize,
        types: &[String],
        repositories: &[String],
    ) -> Result<Vec<Item>, PageError> {
        let state = self.state;
        let database = state.database();
        let raw = self.raw.as_deref().unwrap_or("");
        let mut conditions = Vec::new();
        let mut values: Vec<String> = Vec::new();
        if !repositories.is_empty() {
            conditions.push(format!(
                "repositoryPHID IN ({})",
                phab_db::placeholders(repositories.len())
            ));
            values.extend(repositories.iter().cloned());
        }
        if !types.is_empty() {
            conditions.push(format!(
                "refType IN ({})",
                phab_db::placeholders(types.len())
            ));
            values.extend(types.iter().cloned());
        }
        if !raw.is_empty() {
            conditions.push("refNameRaw LIKE ?".to_owned());
            values.push(format!("{}%", phab_db::like_escape(raw)));
        }
        let mut visible: HashMap<String, bool> = HashMap::new();
        let mut items = Vec::new();
        let page = limit.max(1) + 1;
        let mut after: Option<i64> = None;
        while items.len() < limit {
            let mut page_conditions = conditions.clone();
            if after.is_some() {
                page_conditions.push("id < ?".to_owned());
            }
            let sql = format!(
                "SELECT id, phid, repositoryPHID, refNameRaw, refNameEncoding FROM {} {} \
                 ORDER BY id DESC LIMIT {page}",
                database.table("repository", "repository_refcursor"),
                if page_conditions.is_empty() {
                    String::new()
                } else {
                    format!("WHERE {}", page_conditions.join(" AND "))
                },
            );
            let query = phab_db::bind_all(phab_db::sqlx::query(&sql), values.iter());
            let query = match after {
                Some(id) => query.bind(id),
                None => query,
            };
            let rows = query
                .fetch_all(database.pool())
                .await
                .map_err(phab_db::DbError::from)?;
            let unknown: Vec<Phid> = rows
                .iter()
                .map(|row| phab_db::rows::text(row, "repositoryPHID"))
                .collect::<Result<Vec<_>, _>>()?
                .into_iter()
                .filter(|phid| !visible.contains_key(phid))
                .map(Phid::new)
                .collect();
            if !unknown.is_empty() {
                let loaded = repository::load(database, &unknown).await?;
                let shown = repository::visible(
                    database,
                    state.config(),
                    &self.viewer.user.viewer(),
                    loaded,
                    state.now(),
                )
                .await
                .map_err(|error| PageError::Internal(Box::new(error)))?;
                for phid in &unknown {
                    let seen = shown.iter().any(|repository| repository.phid == *phid);
                    visible.insert(phid.as_str().to_owned(), seen);
                }
            }
            for row in &rows {
                after = Some(phab_db::rows::int(row, "id")?);
                let repository = phab_db::rows::text(row, "repositoryPHID")?;
                if !visible.get(&repository).copied().unwrap_or(false) {
                    continue;
                }
                if items.len() >= limit {
                    break;
                }
                let name: Vec<u8> = phab_db::sqlx::Row::try_get(row, "refNameRaw")
                    .map_err(phab_db::DbError::from)?;
                let encoding = phab_db::rows::opt_text(row, "refNameEncoding")?;
                if !name.is_empty() && encoding.as_deref() != Some("utf8") {
                    return Err(PageError::Fallback("a ref name not stored as UTF-8"));
                }
                let name = String::from_utf8(name)
                    .map_err(|_| PageError::Fallback("a ref name not stored as UTF-8"))?;
                check_case(&name)?;
                items.push(Item {
                    name,
                    phid: phab_db::rows::text(row, "phid")?,
                    default_icon: Some("fa-code-fork"),
                    ..Item::default()
                });
            }
            if rows.len() < page {
                break;
            }
        }
        Ok(items)
    }

    /// `HarbormasterBuildPlanDatasource::loadResults()`: the plans the
    /// viewer sees, by name (`setOrder('name')`: name ascending, then
    /// newest first), `limit` of them, "Disabled" closed. PHP's
    /// `withDatasourceQuery()` inverts its test: it constrains the names
    /// with `LIKE '%'` when nothing was typed, nothing otherwise, so every
    /// plan is listed whatever was typed (the results aren't filtered
    /// against the tokens).
    async fn build_plans(&self, limit: usize) -> Result<Vec<Item>, PageError> {
        let state = self.state;
        let database = state.database();
        let condition = if self.raw.as_deref().is_none_or(str::is_empty) {
            "WHERE name LIKE '%'"
        } else {
            ""
        };
        // Read in pages of `limit + 1` plans, each filtered by policy, until
        // `limit` visible ones are found or the table ends, as the policy
        // aware query pages its raw results, rather than every plan on
        // every keystroke. Each page starts after the last row of the one
        // before (keyset paging on `(name, id)`, the cursor PHP's query
        // pages with), so a plan created or renamed between two pages
        // neither shifts nor repeats the others.
        let scope = crate::harbormaster::Scope::new(state, self.viewer);
        let table = database.table("harbormaster", "harbormaster_buildplan");
        let filter = if condition.is_empty() { "WHERE" } else { "AND" };
        keyset_pages(limit, |after, chunk| {
            let scope = &scope;
            let table = &table;
            async move {
                let rows = match &after {
                    None => {
                        let sql = format!(
                            "SELECT phid, name, id FROM {table} {condition} \
                             ORDER BY name ASC, id DESC LIMIT {chunk}"
                        );
                        phab_db::sqlx::query(&sql).fetch_all(database.pool()).await
                    }
                    Some((name, id)) => {
                        let sql = format!(
                            "SELECT phid, name, id FROM {table} {condition} {filter} \
                             (name > ? OR (name = ? AND id < ?)) \
                             ORDER BY name ASC, id DESC LIMIT {chunk}"
                        );
                        phab_db::sqlx::query(&sql)
                            .bind(name)
                            .bind(name)
                            .bind(id)
                            .fetch_all(database.pool())
                            .await
                    }
                }
                .map_err(phab_db::DbError::from)?;
                let mut keyed = Vec::with_capacity(rows.len());
                for row in &rows {
                    let phid = Phid::new(phab_db::rows::text(row, "phid")?);
                    let key = (
                        phab_db::rows::text(row, "name")?,
                        phab_db::rows::int(row, "id")?,
                    );
                    keyed.push((key, phid));
                }
                let phids: Vec<Phid> = keyed.iter().map(|(_, phid)| phid.clone()).collect();
                let visible = phab_app_harbormaster::web::plans_by_phid(&scope.request(), &phids)
                    .await
                    .map_err(crate::harbormaster::method_error)?;
                let mut page = Vec::with_capacity(keyed.len());
                for (key, phid) in keyed {
                    let item = match visible.get(&phid) {
                        Some(plan) => {
                            // Ordered by the stored name, named by
                            // `getName()` (autoplans by their application).
                            let item = Item {
                                name: phab_app_harbormaster::web::plan_name(plan),
                                phid: phid.as_str().to_owned(),
                                closed: (plan.status == "disabled").then_some("Disabled"),
                                default_icon: Some("fa-cubes"),
                                ..Item::default()
                            };
                            check_case(&item.name)?;
                            Some(item)
                        }
                        None => None,
                    };
                    page.push((key, item));
                }
                Ok(page)
            }
        })
        .await
    }

    /// `HeraldRuleDatasource::loadResults()`: the rules whose ID the raw
    /// query names (`H12`), or whose name starts with it (`LIKE`, every
    /// rule without one), newest first, as the viewer may see them
    /// (`HeraldRuleQuery`), without a limit (the source sets none); named
    /// by their handle's full name, archived when disabled, with the
    /// application's icon (the PHID type has none).
    async fn herald_rules(&self) -> Result<Vec<Item>, PageError> {
        let state = self.state;
        let raw = self.raw.as_deref();
        let id = raw.and_then(|raw| {
            let digits = raw.strip_prefix(['h', 'H'])?;
            (!digits.is_empty() && digits.bytes().all(|byte| byte.is_ascii_digit()))
                .then_some(digits)
        });
        let ids;
        let filter = match id {
            Some(digits) => {
                // `(int)`: digits past PHP's integer range are its maximum,
                // which no rule has.
                ids = [digits.parse::<i64>().unwrap_or(i64::MAX)];
                phab_app_herald::web::RuleFilter {
                    ids: Some(&ids),
                    ..phab_app_herald::web::RuleFilter::default()
                }
            }
            None => phab_app_herald::web::RuleFilter {
                name_prefix: raw,
                ..phab_app_herald::web::RuleFilter::default()
            },
        };
        let rules = phab_app_herald::web::load_rules(state.database(), &filter).await?;
        let scope = crate::harbormaster::Scope::new(state, self.viewer);
        let visible = crate::herald::rule::visible_rules(state, &scope, rules).await?;
        let mut items = Vec::with_capacity(visible.len());
        for rule in visible {
            let item = Item {
                name: format!("H{} {}", rule.id, rule.name),
                phid: rule.phid.as_str().to_owned(),
                closed: rule.is_disabled.then_some("Archived"),
                default_icon: Some("fa-bullhorn"),
                ..Item::default()
            };
            check_case(&item.name)?;
            items.push(item);
        }
        Ok(items)
    }

    /// `PhabricatorSearchDocumentTypeDatasource::buildResults()`: the PHID
    /// types of the classes implementing `PhabricatorFulltextInterface`
    /// (`getIndexableDocumentTypes()`) whose application is installed and
    /// visible to the viewer (`getAllInstalledTypes()`), by name
    /// (`asort()`), with the type's icon and its application's name.
    async fn document_types(&self) -> Result<Vec<Item>, PageError> {
        // `getTypeName()`, PHID type, `getTypeIcon()`, application class
        // and name; sorted by type name.
        const TYPES: [(&str, &str, &str, &str, &str); 9] = [
            (
                "Dashboard",
                "DSHB",
                "fa-dashboard",
                "PhabricatorDashboardApplication",
                "Dashboards",
            ),
            (
                "Differential Revision",
                "DREV",
                "fa-cog",
                "PhabricatorDifferentialApplication",
                "Differential",
            ),
            (
                "Diffusion Commit",
                "CMIT",
                "fa-code",
                "PhabricatorDiffusionApplication",
                "Diffusion",
            ),
            (
                "Event",
                "CEVT",
                "fa-calendar",
                "PhabricatorCalendarApplication",
                "Calendar",
            ),
            (
                "Panel",
                "DSHP",
                "fa-dashboard",
                "PhabricatorDashboardApplication",
                "Dashboards",
            ),
            (
                "Portal",
                "PRTL",
                "fa-dashboard",
                "PhabricatorDashboardApplication",
                "Dashboards",
            ),
            (
                "Project",
                "PROJ",
                "fa-briefcase bluegrey",
                "PhabricatorProjectApplication",
                "Projects",
            ),
            (
                "Repository",
                "REPO",
                "fa-code",
                "PhabricatorDiffusionApplication",
                "Diffusion",
            ),
            (
                "User",
                "USER",
                "fa-user bluegrey",
                "PhabricatorPeopleApplication",
                "People",
            ),
        ];
        let classes: Vec<&str> = TYPES.iter().map(|(_, _, _, class, _)| *class).collect();
        let visible = self
            .viewer
            .can_see_applications(self.state, &classes)
            .await?;
        Ok(TYPES
            .iter()
            .zip(visible)
            .filter(|(_, visible)| *visible)
            .map(|((name, phid_type, icon, _, application), _)| Item {
                name: (*name).to_owned(),
                phid: (*phid_type).to_owned(),
                icon: Some(json!(icon)),
                attributes: Some(vec![application]),
                ..Item::default()
            })
            .collect())
    }

    /// `PhabricatorApplicationDatasource::loadResults()`: the applications
    /// with a typeahead URI the viewer has, matching every token.
    async fn applications_source(&self) -> Result<Vec<Item>, PageError> {
        let state = self.state;
        let policies = phab_policy::ApplicationPolicies::from_config(state.config());
        let candidates: Vec<(&catalog::Application, String)> = catalog::applications()
            .iter()
            .filter(|application| policies.is_installed(&application.class))
            .filter_map(|application| {
                typeahead_uri(application).map(|uri| (application, uri.to_owned()))
            })
            .collect();
        let classes: Vec<&str> = candidates
            .iter()
            .map(|(application, _)| application.class.as_str())
            .collect();
        let visible = self.viewer.can_view_applications(state, &classes).await?;
        let mut items = Vec::new();
        for ((application, uri), visible) in candidates.into_iter().zip(visible) {
            // `isClassInstalledForViewer()`.
            if application.can_uninstall && !visible {
                continue;
            }
            let short = application.short_description.clone();
            let icon = application.icon.as_deref().unwrap_or("fa-puzzle-piece");
            let item = Item {
                name: format!("{} {}", application.name, short.as_deref().unwrap_or("")),
                uri: Some(uri),
                phid: application.phid(),
                priority_string: Some(application.name.clone()),
                display_name: Some(application.name.clone()),
                display_type: short.map(|short| json!(short)),
                priority_type: Some("apps"),
                image_sprite: Some(format!("{SPRITE} {icon}")),
                icon: Some(json!(icon)),
                default_icon: Some("fa-globe"),
                ..Item::default()
            };
            check_case(&item.name)?;
            items.push(item);
        }
        Ok(self.filter_against_tokens(items))
    }

    /// `filterResultsAgainstTokens()`: the results whose name has, for
    /// each token of the query, a token starting with it.
    fn filter_against_tokens(&self, items: Vec<Item>) -> Vec<Item> {
        let tokens = tokenize(self.raw.as_deref().unwrap_or(""));
        if tokens.is_empty() {
            return items;
        }
        items
            .into_iter()
            .filter(|item| {
                let names = tokenize(&item.name);
                tokens
                    .iter()
                    .all(|token| names.iter().any(|name| name.starts_with(token.as_str())))
            })
            .collect()
    }

    /// `PhabricatorTypeaheadMonogramDatasource::loadResults()`: the object
    /// the query names (`PhabricatorObjectQuery::withNames()`), for the
    /// names Rust resolves; names of other objects go to PHP.
    async fn monogram(&self) -> Result<Vec<Item>, PageError> {
        let raw = self.raw.as_deref().unwrap_or("");
        let Some((phid, handle)) = named_object(self.state, self.viewer, raw).await? else {
            return Ok(Vec::new());
        };
        let phid_type = phid.phid_type();
        let item = Item {
            name: handle.full_name.clone(),
            display_type: phab_app_phid::handles::type_name(phid_type).map(|name| json!(name)),
            uri: Some(handle.uri.clone()),
            phid: phid.as_str().to_owned(),
            priority_type: Some("jump"),
            default_icon: type_icon(phid_type),
            ..Item::default()
        };
        check_case(&item.name)?;
        Ok(vec![item])
    }

    /// `PhabricatorProjectDatasource::loadResults()`.
    async fn projects(
        &self,
        phase: Phase,
        limit: usize,
        for_policy: bool,
        for_autocomplete: bool,
    ) -> Result<Vec<Item>, PageError> {
        let state = self.state;
        let database = state.database();
        let config = state.config();
        let raw = self.raw.as_deref().unwrap_or("");
        let limit_u32 = u32::try_from(limit).unwrap_or(u32::MAX);
        let found = match phase {
            Phase::Prefix => {
                projects::search(
                    database,
                    Some(&self.prefix_query()),
                    &[],
                    for_policy,
                    limit_u32,
                )
                .await?
            }
            Phase::Content => {
                let tokens = longest_tokens(tokenize(raw.trim_start_matches('#')));
                projects::search(database, None, &tokens, for_policy, limit_u32).await?
            }
        };
        let loaded = found.len();
        let (visible, graph) = phab_app_project::policy::visible_projects(
            database,
            config,
            &self.viewer.user.viewer(),
            found,
            state.now(),
        )
        .await
        .map_err(|error| PageError::Internal(Box::new(error)))?;
        // PHP's query loads more rows to fill a page the policy filter
        // thinned.
        if loaded == limit && visible.len() < loaded {
            return Err(PageError::Fallback("projects hidden among a full page"));
        }
        let phids: Vec<Phid> = visible.iter().map(|project| project.phid.clone()).collect();
        let slugs = projects::load_slugs(database, &phids).await?;
        let images = project_images(self.state, self.viewer, &visible).await?;
        let icons = projects::Icons::load(config);
        let mut items = Vec::new();
        for project in &visible {
            let project_slugs = slugs.get(&project.phid).map_or(&[][..], Vec::as_slice);
            let slug = project
                .primary_slug
                .clone()
                .or_else(|| project_slugs.iter().find(|slug| !slug.is_empty()).cloned());
            if for_autocomplete && slug.is_none() {
                continue;
            }
            let parent = graph.parent(project);
            let mut strings = vec![project.name.clone()];
            if project.is_milestone() {
                let parent = parent.ok_or(PageError::Fallback("a milestone without parent"))?;
                strings.push(parent.name.clone());
            }
            strings.extend(project_slugs.iter().cloned());
            let item = Item {
                name: strings.join("\n"),
                uri: Some(format!("/project/view/{}/", project.id)),
                phid: project.phid.as_str().to_owned(),
                display_name: Some(project.display_name(parent)),
                display_type: icons.display_name(project),
                image_uri: images.get(&project.phid).cloned(),
                priority_type: Some("proj"),
                icon: icons.display_icon(project),
                default_icon: Some("fa-briefcase bluegrey"),
                closed: project.is_archived().then_some("Archived"),
                // `getColor()`: an archived project's is "disabled".
                color: Some(if project.is_archived() {
                    "disabled".to_owned()
                } else {
                    project.color.clone()
                }),
                autocomplete: slug.map(|slug| format!("#{slug}")),
                ..Item::default()
            };
            check_case(&item.name)?;
            items.push(item);
        }
        Ok(items)
    }
}

/// The sprite of the search results' images.
const SPRITE: &str = "phabricator-search-icon phui-font-fa phui-icon-view";

/// `PhabricatorRepositoryRepositoryPHIDType::getTypeIcon()`.
const REPOSITORY_ICON: &str = "fa-code";

/// `getTypeIcon()` of the PHID types whose handles Rust loads: the
/// type's own, or its application's.
fn type_icon(phid_type: phab_core::PhidType) -> Option<&'static str> {
    use phab_core::PhidType;
    match phid_type {
        PhidType::USER => Some("fa-user bluegrey"),
        PhidType::PROJECT => Some("fa-briefcase bluegrey"),
        PhidType::REPOSITORY => Some(REPOSITORY_ICON),
        PhidType::REVISION | PhidType::DIFF => Some("fa-cog"),
        _ => None,
    }
}

/// `getTypeaheadURI()` of an application: its base URI when it is
/// launchable, and the overrides of Mail and Dashboards.
fn typeahead_uri(application: &catalog::Application) -> Option<&str> {
    match application.class.as_str() {
        "PhabricatorMetaMTAApplication" => Some("/mail/"),
        "PhabricatorDashboardApplication" => Some("/dashboard/console/"),
        _ if application.launchable => application.base_uri.as_deref(),
        _ => None,
    }
}

/// PHP's `ucwords()`: the first letter of each word in uppercase.
fn ucwords(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut start = true;
    for character in text.chars() {
        out.push(if start {
            character.to_ascii_uppercase()
        } else {
            character
        });
        start = matches!(character, ' ' | '\t' | '\r' | '\n' | '\x0C' | '\x0B');
    }
    out
}

/// How `PhabricatorObjectQuery::withNames()` reads a name: the first PHID
/// type whose `canLoadNamedObject()` takes it.
#[derive(Debug, PartialEq, Eq)]
enum ObjectName {
    /// No type takes it.
    Nothing,
    /// A repository (`rCALLSIGN`, `R123`).
    Repository,
    /// What `phid.lookup` resolves: PHIDs, revisions, `@user`, plain
    /// hashtags.
    Lookup,
    /// A monogram of another type with its ID (`(int)substr($name, 1)`).
    Typed(NamedType, i64),
}

/// The other types of `canLoadNamedObject()`: spaces, events, buildables,
/// Herald rules, files and panels.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum NamedType {
    Space,
    Event,
    Buildable,
    HeraldRule,
    File,
    Panel,
}

impl NamedType {
    /// The type's application, which `PhabricatorObjectQuery` requires the
    /// viewer to see, and its table.
    fn application(self) -> &'static str {
        match self {
            Self::Space => "PhabricatorSpacesApplication",
            Self::Event => "PhabricatorCalendarApplication",
            Self::Buildable => "PhabricatorHarbormasterApplication",
            Self::HeraldRule => "PhabricatorHeraldApplication",
            Self::File => "PhabricatorFilesApplication",
            Self::Panel => "PhabricatorDashboardApplication",
        }
    }

    fn table(self) -> (&'static str, &'static str) {
        match self {
            Self::Space => ("spaces", "spaces_namespace"),
            Self::Event => ("calendar", "calendar_event"),
            Self::Buildable => ("harbormaster", "harbormaster_buildable"),
            Self::HeraldRule => ("herald", "herald_rule"),
            Self::File => ("file", "file"),
            Self::Panel => ("dashboard", "dashboard_panel"),
        }
    }
}

impl ObjectName {
    fn classify(name: &str) -> Result<Self, PageError> {
        if name.is_empty() {
            // Read as a PHID, of no type.
            return Ok(Self::Nothing);
        }
        if name.contains('\n') {
            return Err(PageError::Fallback("object names with newlines"));
        }
        if name.starts_with("PHID-") {
            return if phab_app_phid::handles::is_supported(&Phid::new(name.to_owned())) {
                Ok(Self::Lookup)
            } else {
                Err(PageError::Fallback("PHIDs of other objects"))
            };
        }
        // Every pattern starts with an ASCII character.
        let Some(rest) = name.get(1..) else {
            return Ok(Self::Nothing);
        };
        let first = name.as_bytes()[0];
        let digits = !rest.is_empty() && rest.bytes().all(|byte| byte.is_ascii_digit());
        // `X[1-9]\d*`.
        let id = digits && !rest.starts_with('0');
        // `X\d*[1-9]\d*`.
        let padded_id = digits && rest.bytes().any(|byte| byte != b'0');
        let revision = matches!(first, b'D' | b'd') && id;
        let user = first == b'@' && !rest.is_empty();
        let project = first == b'#'
            && !rest.is_empty()
            && !rest
                .bytes()
                .any(|byte| byte.is_ascii_whitespace() || matches!(byte, b'\x0B' | b',' | b'#'));
        let repository = (first == b'r'
            && !rest.is_empty()
            && rest.bytes().all(|byte| byte.is_ascii_uppercase()))
            || (first == b'R' && id);
        // Spaces, events, buildables, Herald rules, files, panels and
        // commits.
        let others = (matches!(first, b'S' | b's' | b'E' | b'e') && id)
            || (matches!(first, b'B' | b'b' | b'H' | b'h' | b'W' | b'w') && padded_id)
            || (first == b'F' && padded_id)
            || is_commit_name(name);
        let matched = [revision, user, project, repository, others]
            .iter()
            .filter(|matched| **matched)
            .count();
        if matched > 1 || (others && is_commit_name(name)) {
            return Err(PageError::Fallback("names of objects Rust doesn't look up"));
        }
        if others {
            let kind = match first {
                b'S' | b's' => NamedType::Space,
                b'E' | b'e' => NamedType::Event,
                b'B' | b'b' => NamedType::Buildable,
                b'H' | b'h' => NamedType::HeraldRule,
                b'F' => NamedType::File,
                _ => NamedType::Panel,
            };
            // PHP's `(int)` saturates; such IDs name nothing Rust reads.
            let id = rest
                .parse()
                .map_err(|_| PageError::Fallback("names with huge IDs"))?;
            return Ok(Self::Typed(kind, id));
        }
        if repository {
            return Ok(Self::Repository);
        }
        if project && plain_hashtag(rest).is_none() {
            return Err(PageError::Fallback("hashtags Rust doesn't normalize"));
        }
        if revision || user || project {
            return Ok(Self::Lookup);
        }
        Ok(Self::Nothing)
    }
}

/// The object `name` names (`PhabricatorObjectQuery::withNames()` of one
/// name) and its handle, if the viewer can see it. Names Rust doesn't
/// look up are [`PageError::Fallback`].
async fn named_object<S: WebState>(
    state: &S,
    viewer: &WebUser,
    raw: &str,
) -> Result<Option<(Phid, phab_app_phid::handles::Handle)>, PageError> {
    let scope = crate::harbormaster::Scope::new(state, viewer);
    let phid = match ObjectName::classify(raw)? {
        ObjectName::Nothing => return Ok(None),
        ObjectName::Typed(..) => {
            return Err(PageError::Fallback("names of objects Rust doesn't look up"));
        }
        ObjectName::Repository => {
            let found = repository::load_by_identifiers(
                state.database(),
                std::slice::from_ref(&raw.to_owned()),
            )
            .await?;
            let loaded: Vec<_> = found.into_values().collect();
            repository::visible(
                state.database(),
                state.config(),
                &viewer.user.viewer(),
                loaded,
                state.now(),
            )
            .await
            .map_err(|error| PageError::Internal(Box::new(error)))?
            .into_iter()
            .next()
            .map(|repository| repository.phid)
        }
        ObjectName::Lookup => {
            let mut params = serde_json::Map::new();
            params.insert("names".to_owned(), json!([raw]));
            let found = phab_app_phid::methods::PhidLookup
                .execute(&scope.request_with(params))
                .await
                .map_err(crate::harbormaster::method_error)?;
            found
                .get(raw)
                .and_then(|handle| handle.get("phid"))
                .and_then(Value::as_str)
                .map(|phid| Phid::new(phid.to_owned()))
        }
    };
    let Some(phid) = phid else {
        return Ok(None);
    };
    let mut handles = phab_app_phid::handles::load(&scope.request(), std::slice::from_ref(&phid))
        .await
        .map_err(crate::harbormaster::method_error)?;
    Ok(handles.remove(&phid).map(|handle| (phid, handle)))
}

/// `PhabricatorMonogramDatasourceEngineExtension::newJumpURI()` past its
/// `f` and `d`: the URI of the object `query` names, if the viewer can
/// see it. Names Rust doesn't look up are [`PageError::Fallback`].
pub(crate) async fn object_jump<S: WebState>(
    state: &S,
    viewer: &WebUser,
    query: &str,
) -> Result<Option<String>, PageError> {
    if let ObjectName::Typed(kind, id) = ObjectName::classify(query)? {
        return typed_object_uri(state, viewer, kind, id).await;
    }
    Ok(named_object(state, viewer, query)
        .await?
        .map(|(_, handle)| handle.uri))
}

/// The PHID of the object `name` names
/// (`PhabricatorObjectQuery::withNames()->executeOne()`), if the viewer
/// can see it. Names Rust doesn't look up are [`PageError::Fallback`].
pub(crate) async fn named_phid<S: WebState>(
    state: &S,
    viewer: &WebUser,
    name: &str,
) -> Result<Option<Phid>, PageError> {
    if let ObjectName::Typed(kind, id) = ObjectName::classify(name)? {
        return typed_object(state, viewer, kind, id).await;
    }
    Ok(named_object(state, viewer, name)
        .await?
        .map(|(phid, _)| phid))
}

/// The URI of the object of type `kind` with ID `id`, if the viewer can
/// see it and its application ([`typed_object()`], then the handle's URI:
/// `/F1`, `/B1`, `/H1`, `/W1`, `/S1`).
async fn typed_object_uri<S: WebState>(
    state: &S,
    viewer: &WebUser,
    kind: NamedType,
    id: i64,
) -> Result<Option<String>, PageError> {
    Ok(typed_object(state, viewer, kind, id).await?.map(|_| {
        let letter = match kind {
            NamedType::Buildable => "B",
            NamedType::HeraldRule => "H",
            NamedType::File => "F",
            NamedType::Panel => "W",
            NamedType::Space => "S",
            NamedType::Event => "E",
        };
        format!("/{letter}{id}")
    }))
}

/// The PHID of the object of type `kind` with ID `id`, if the viewer can
/// see it and its application (`loadNamedObjects()` of the type's query).
/// Objects whose visibility Rust doesn't check (events, spaces) are
/// [`PageError::Fallback`] when they exist.
async fn typed_object<S: WebState>(
    state: &S,
    viewer: &WebUser,
    kind: NamedType,
    id: i64,
) -> Result<Option<Phid>, PageError> {
    let database = state.database();
    let (schema, table) = kind.table();
    let sql = format!(
        "SELECT phid FROM {} WHERE id = ?",
        database.table(schema, table)
    );
    let found: Option<(Vec<u8>,)> = phab_db::sqlx::query_as(&sql)
        .bind(id)
        .fetch_optional(database.pool())
        .await
        .map_err(phab_db::DbError::from)?;
    let Some((phid,)) = found else {
        return Ok(None);
    };
    if !viewer
        .can_see_applications(state, &[kind.application()])
        .await?
        .first()
        .copied()
        .unwrap_or(false)
    {
        return Ok(None);
    }
    let phid = Phid::new(String::from_utf8_lossy(&phid).into_owned());
    let scope = crate::harbormaster::Scope::new(state, viewer);
    let visible = match kind {
        NamedType::Space | NamedType::Event => {
            return Err(PageError::Fallback("names of objects Rust doesn't look up"));
        }
        NamedType::Buildable | NamedType::File => {
            crate::harbormaster::load_handles(state, &scope, std::slice::from_ref(&phid))
                .await?
                .get(&phid)
                .is_some_and(|handle| handle.uri.is_some())
        }
        NamedType::HeraldRule => {
            let rules = phab_app_herald::web::load_rules(
                database,
                &phab_app_herald::web::RuleFilter {
                    ids: Some(&[id]),
                    ..phab_app_herald::web::RuleFilter::default()
                },
            )
            .await?;
            !crate::herald::rule::visible_rules(state, &scope, rules)
                .await?
                .is_empty()
        }
        NamedType::Panel => {
            let panels = phab_app_dashboard::storage::load_panels_by_ids(database, &[id]).await?;
            !phab_app_dashboard::storage::visible(
                database,
                state.config(),
                &viewer.user.viewer(),
                panels,
                state.now(),
            )
            .await
            .map_err(|error| PageError::Internal(Box::new(error)))?
            .is_empty()
        }
    };
    Ok(visible.then_some(phid))
}

/// `getCommitObjectNamePattern()`: `rXYZ123`, `rXYZ:abc...`, `R12:abc...`
/// or a bare hash of 7 to 40 characters.
fn is_commit_name(name: &str) -> bool {
    let hex = |text: &str, min: usize| {
        (min..=40).contains(&text.len())
            && text
                .bytes()
                .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
    };
    if hex(name, 7) {
        return true;
    }
    let rest = if let Some(rest) = name.strip_prefix('r') {
        let callsign = rest.bytes().take_while(u8::is_ascii_uppercase).count();
        if callsign == 0 {
            return false;
        }
        let rest = &rest[callsign..];
        rest.strip_prefix(':').unwrap_or(rest)
    } else if let Some(rest) = name.strip_prefix('R') {
        let id = rest.bytes().take_while(u8::is_ascii_digit).count();
        if id == 0 {
            return false;
        }
        match rest[id..].strip_prefix(':') {
            Some(rest) => rest,
            None => return false,
        }
    } else {
        return false;
    };
    let numeric = !rest.is_empty()
        && rest.bytes().all(|byte| byte.is_ascii_digit())
        && !rest.starts_with('0');
    numeric || hex(rest, 12)
}

/// A hashtag `PhabricatorSlug::normalizeProjectSlug()` keeps as it is,
/// once lowercased: letters, digits and single inner `-` or `_`.
fn plain_hashtag(hashtag: &str) -> Option<String> {
    let slug = hashtag.to_lowercase();
    let separator = |c: char| c == '-' || c == '_';
    let plain = !slug.is_empty()
        && slug
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || separator(c))
        && !slug.starts_with(separator)
        && !slug.ends_with(separator)
        && !slug.contains("--")
        && !slug.contains("__")
        && !slug.contains("-_")
        && !slug.contains("_-");
    plain.then_some(slug)
}

/// `needImages()` of projects the viewer sees: a visible custom image, or
/// the icon's builtin one.
pub(crate) async fn project_images<S: WebState>(
    state: &S,
    viewer: &WebUser,
    visible: &[Project],
) -> Result<HashMap<Phid, String>, PageError> {
    let database = state.database();
    let config = state.config();
    let phids: Vec<Phid> = visible.iter().map(|project| project.phid.clone()).collect();
    let custom = projects::load_profile_images(database, &phids).await?;
    let mut images = HashMap::new();
    if !custom.is_empty() {
        let files: Vec<Phid> = custom.values().cloned().collect();
        let candidates = phab_app_files::load_by_phids(database, &files).await?;
        let scope = crate::harbormaster::Scope::new(state, viewer);
        let files = phab_app_files::search::visible_files(&scope.request(), candidates)
            .await
            .map_err(crate::harbormaster::method_error)?;
        for (project, image) in &custom {
            if let Some(file) = files.iter().find(|file| file.phid == *image) {
                images.insert(project.clone(), file.best_uri(config));
            }
        }
    }
    let icons = projects::Icons::load(config);
    let mut keys = HashMap::new();
    for project in visible
        .iter()
        .filter(|project| !images.contains_key(&project.phid))
    {
        let name = icons.builtin_image(project).ok_or(PageError::Fallback(
            "a project icon image which is not a string",
        ))?;
        keys.insert(project.phid.clone(), projects::builtin_file_key(&name)?);
    }
    let wanted: Vec<String> = keys.values().cloned().collect();
    let builtins = phab_app_files::load_builtins(database, &wanted).await?;
    for (project, key) in keys {
        // PHP writes a builtin file which doesn't exist yet.
        let file = builtins
            .get(&key)
            .ok_or(PageError::Fallback("a builtin image PHP would create"))?;
        images.insert(project, file.best_uri(config));
    }
    Ok(images)
}

/// A user's result (`PhabricatorPeopleDatasource`).
fn user_item(user: &User) -> Result<Item, PageError> {
    let closed = if user.is_disabled {
        Some("Disabled")
    } else if user.is_system_agent {
        Some("Bot")
    } else if user.is_mailing_list {
        Some("Mailing List")
    } else {
        None
    };
    let name = if user.real_name.is_empty() {
        user.user_name.clone()
    } else {
        format!("{} ({})", user.user_name, user.real_name)
    };
    check_case(&name)?;
    Ok(Item {
        name,
        uri: Some(format!("/p/{}/", user.user_name)),
        phid: user.phid.as_str().to_owned(),
        priority_string: Some(user.user_name.clone()),
        priority_type: Some("user"),
        icon: user.is_mailing_list.then(|| json!("fa-envelope-o")),
        default_icon: Some("fa-user bluegrey"),
        closed,
        autocomplete: Some(format!("@{}", user.user_name)),
        ..Item::default()
    })
}

/// `PhabricatorEmojiDatasource::buildResults()`: each emoji of the
/// manifest, in its order, named by its short name with spaces.
fn emoji() -> Vec<Item> {
    static MANIFEST: std::sync::OnceLock<serde_json::Map<String, Value>> =
        std::sync::OnceLock::new();
    let manifest = MANIFEST.get_or_init(|| {
        serde_json::from_str(include_str!("../catalog/emoji.json")).unwrap_or_default()
    });
    manifest
        .iter()
        .filter_map(|(shortname, emoji)| {
            let emoji = emoji.as_str()?;
            Some(Item {
                name: shortname.replace('_', " "),
                phid: shortname.clone(),
                display_name: Some(format!("{emoji} {shortname}")),
                autocomplete: Some(emoji.to_owned()),
                integer_phid: is_php_integer_key(shortname),
                ..Item::default()
            })
        })
        .collect()
}

/// Whether PHP stores `key` as an integer array key: a decimal integer
/// without leading zeros (or `+`), within `PHP_INT_MAX`.
fn is_php_integer_key(key: &str) -> bool {
    let digits = key.strip_prefix('-').unwrap_or(key);
    let canonical = !digits.is_empty()
        && digits.bytes().all(|byte| byte.is_ascii_digit())
        && (digits == "0" || !digits.starts_with('0'))
        && key != "-0";
    canonical && key.parse::<i64>().is_ok()
}

/// `DifferentialRevisionStatusDatasource::buildResults()`: each status of
/// `DifferentialRevisionStatus::getMap()`, in its order, its key as PHID.
fn statuses() -> Vec<Item> {
    [
        ("needs-review", "Needs Review", "fa-code"),
        ("needs-revision", "Needs Revision", "fa-refresh"),
        ("changes-planned", "Changes Planned", "fa-headphones"),
        ("accepted", "Accepted", "fa-check"),
        ("published", "Closed", "fa-check-square-o"),
        ("abandoned", "Abandoned", "fa-plane"),
        ("draft", "Draft", "fa-spinner"),
    ]
    .into_iter()
    .map(|(key, name, icon)| Item {
        name: name.to_owned(),
        phid: key.to_owned(),
        icon: Some(json!(icon)),
        ..Item::default()
    })
    .collect()
}

/// `PhabricatorTransactionsObjectTypeDatasource::buildResults()`: the
/// object type of every `PhabricatorApplicationTransactionQuery`, in the
/// class map's order (by class name), keyed by the type, named and drawn
/// by its PHID type (`getTypeName()`, `getTypeIcon()`), installed or not.
/// `wip/search-tail-7`; listed by PHP's class map on the install.
fn object_types() -> Vec<Item> {
    [
        ("ABND", "Almanac Binding", "fa-server"),
        ("ADEV", "Almanac Device", "fa-server"),
        ("AINT", "Almanac Interface", "fa-server"),
        ("ANAM", "Almanac Namespace", "fa-server"),
        ("ANET", "Almanac Network", "fa-server"),
        ("ASRV", "Almanac Service", "fa-server"),
        ("DIFF", "Differential Diff", "fa-cog"),
        ("DREV", "Differential Revision", "fa-cog"),
        ("HMCP", "Build Plan", "fa-cubes"),
        ("HMCS", "Build Step", "fa-ship"),
        ("HMBD", "Build", "fa-ship"),
        ("HMBB", "Buildable", "fa-ship"),
        ("HRUL", "Herald Rule", "fa-bullhorn"),
        ("HWBH", "Webhook", "fa-bullhorn"),
        ("APPS", "Application", "fa-globe"),
        ("CMIT", "Diffusion Commit", "fa-code"),
        ("FPRV", "MFA Provider", "fa-key"),
        ("AMSG", "Auth Message", "fa-key"),
        ("APAS", "Auth Password", "fa-key"),
        ("AUTH", "Auth Provider", "fa-key"),
        ("AKEY", "Public SSH Key", "fa-key"),
        ("CEVT", "Event", "fa-calendar"),
        ("CEXP", "Calendar Export", "fa-calendar"),
        ("CIMP", "Calendar Import", "fa-calendar"),
        ("CONF", "Config", "fa-sliders"),
        ("DSHP", "Panel", "fa-dashboard"),
        ("PRTL", "Portal", "fa-dashboard"),
        ("DSHB", "Dashboard", "fa-dashboard"),
        ("FORM", "Edit Configuration", "fa-puzzle-piece"),
        ("FILE", "File", "fa-file"),
        ("USER", "User", "fa-user bluegrey"),
        ("PANL", "Profile Menu Item", "fa-search"),
        ("PROJ", "Project", "fa-briefcase bluegrey"),
        ("RIDT", "Repository Identity", "fa-code"),
        ("REPO", "Repository", "fa-code"),
        ("RURI", "Repository URI", "fa-code"),
        ("SPCE", "Space", "fa-th-large"),
        ("PSET", "Settings", "fa-wrench"),
        ("BULK", "Bulk Job", "fa-pied-piper-alt"),
    ]
    .into_iter()
    .map(|(key, name, icon)| Item {
        name: name.to_owned(),
        phid: key.to_owned(),
        icon: Some(json!(icon)),
        ..Item::default()
    })
    .collect()
}

/// `PhabricatorUserLogTypeDatasource::buildResults()`: every log type of
/// `getAllLogTypes()`, in the class map's order (by class name), keyed by
/// its `LOGTYPE`, named by `getLogTypeName()`.
fn user_log_types() -> Vec<Item> {
    [
        ("email-add", "Email: Add Address"),
        ("multi-add", "Multi-Factor: Add Factor"),
        ("change-password", "Change Password"),
        ("conduit-cert-fail", "Conduit: Read Certificate Failure"),
        ("conduit-cert", "Conduit: Read Certificate"),
        ("email-login", "Email: Recovery Link"),
        ("hisec-enter", "Hisec: Enter"),
        ("hisec-exit", "Hisec: Exit"),
        ("hisec-fail", "Hisec: Failed Attempt"),
        ("login-full", "Login: Upgrade to Full"),
        ("login-fail", "Login: Failure"),
        ("login", "Login"),
        ("logout", "Logout"),
        ("login-partial", "Login: Partial Login"),
        ("email-primary", "Email: Change Primary"),
        ("email-reassign", "Email: Reassign"),
        ("email-remove", "Email: Remove Address"),
        ("multi-remove", "Multi-Factor: Remove Factor"),
        ("reset-pass", "Reset Password"),
        ("email-verify", "Email: Verify Address"),
    ]
    .into_iter()
    .map(|(key, name)| Item {
        name: name.to_owned(),
        phid: key.to_owned(),
        ..Item::default()
    })
    .collect()
}

/// `HarbormasterBuildStatusDatasource::buildResults()`: every status of
/// `getBuildStatusSpecMap()`, in its order, with its icon and color, and
/// the attribute "Status".
fn build_statuses() -> Vec<Item> {
    [
        "inactive",
        "pending",
        "building",
        "passed",
        "failed",
        "aborted",
        "error",
        "paused",
        "deadlocked",
        "x-pausing",
        "x-resuming",
        "x-restarting",
        "x-aborting",
    ]
    .into_iter()
    .map(|key| {
        let status = crate::harbormaster::status::build(key);
        Item {
            name: status.name,
            phid: key.to_owned(),
            icon: Some(json!(status.icon)),
            color: Some(status.color.to_owned()),
            attributes: Some(vec!["Status"]),
            ..Item::default()
        }
    })
    .collect()
}

/// `didLoadResults()` of a datasource.
fn did_load(source: &Source, items: Vec<Item>) -> Vec<Item> {
    let Source::Composite { transform, .. } = source else {
        return items;
    };
    let transform = *transform;
    if transform == Transform::None {
        return items;
    }
    items
        .into_iter()
        .flat_map(|item| {
            let display = item
                .display_name
                .clone()
                .unwrap_or_else(|| item.name.clone());
            let function = |prefix: &str, display_prefix: &str, item: &Item| Item {
                color: None,
                token_type: Some("function"),
                icon: Some(json!("fa-asterisk")),
                phid: format!("{prefix}({})", item.phid),
                display_name: Some(format!("{display_prefix}: {display}")),
                name: format!("{prefix} {}", item.name),
                ..item.clone()
            };
            let one = match transform {
                Transform::Blocking => Item {
                    color: Some("red".to_owned()),
                    token_type: Some("function"),
                    icon: Some(json!("fa-asterisk")),
                    phid: format!("blocking({})", item.phid),
                    display_name: Some(format!("Blocking: {display}")),
                    name: format!("{} blocking", item.name),
                    ..item
                },
                Transform::Members | Transform::None => Item {
                    color: None,
                    token_type: Some("function"),
                    icon: Some(json!("fa-users")),
                    phid: format!("members({})", item.phid),
                    display_name: Some(format!("Members: {display}")),
                    name: format!("{} members", item.name),
                    // `resetAttributes()`, then the function's.
                    attributes: Some(vec!["Function", "Select project members."]),
                    ..item
                },
                // `any(...)` then `not(...)`, clones of the project's
                // result.
                Transform::AnyNot => {
                    return vec![
                        function("any", "In Any", &item),
                        function("not", "Not In", &item),
                    ];
                }
                Transform::UserProjects => function("projects", "User's Projects", &item),
                Transform::Tagged => Item {
                    color: None,
                    token_type: Some("function"),
                    phid: format!("tagged({})", item.phid),
                    display_name: Some(format!("Tagged: {display}")),
                    name: format!("tagged {}", item.name),
                    ..item
                },
                Transform::Exact => Item {
                    color: None,
                    token_type: Some("function"),
                    icon: Some(json!("fa-asterisk")),
                    phid: format!("exact({})", item.phid),
                    display_name: Some(format!("Exact User: {display}")),
                    name: format!("{} exact", item.name),
                    ..item
                },
            };
            vec![one]
        })
        .collect()
}

/// `filterPhaseResults()`: the results of `phase`, given the composite's
/// prefix.
fn filter_phase(phase: Phase, items: Vec<Item>, prefix: Option<&str>) -> Vec<Item> {
    items
        .into_iter()
        .filter_map(|mut item| {
            let result_phase = match prefix {
                Some(prefix) if !prefix.is_empty() && lowercase(&item.name).starts_with(prefix) => {
                    Phase::Prefix
                }
                _ => Phase::Content,
            };
            (result_phase == phase).then(|| {
                item.phase = Some(result_phase);
                item
            })
        })
        .collect()
}

/// The request's parameters, as `AphrontRequest` merges them: the form
/// body wins over the query string.
pub(crate) fn parameters(query: Option<&str>, body: &[u8]) -> HashMap<String, String> {
    let mut parameters: HashMap<String, String> =
        form_urlencoded::parse(query.unwrap_or("").as_bytes())
            .into_owned()
            .collect();
    parameters.extend(form_urlencoded::parse(body).into_owned());
    parameters
}

/// `GET` or `POST /typeahead/class/<class>/`.
pub(crate) async fn class<S: WebState>(
    State(state): State<Arc<S>>,
    crate::viewer::PublicPostViewer(viewer): crate::viewer::PublicPostViewer,
    Path(class): Path<String>,
    RawQuery(query): RawQuery,
    request: HeaderMap,
    body: Bytes,
) -> Result<Response, PageError> {
    let parameters = parameters(query.as_deref(), &body);
    let present = |name: &str| parameters.contains_key(name);
    if !present("__ajax__") || present("__quicksand__") {
        return Err(PageError::Fallback("the typeahead debug page"));
    }
    if parameters
        .get("select")
        .is_some_and(|select| !select.is_empty())
    {
        return Err(PageError::Fallback("a typeahead selection"));
    }
    viewer
        .require_application(&*state, "PhabricatorTypeaheadApplication")
        .await?;
    // A class PHP doesn't have: no source, no results (`$results =
    // array()`), whatever the other parameters. A class of "0" makes PHP
    // read the `class` parameter (`nonempty()`).
    if class != "0" && !crate::system::typeahead_help::is_php_datasource(&class) {
        let body = format!(
            "for (;;);{}",
            phab_conduit::json::encode(&json!({"error": null, "payload": []}))
        );
        return Ok(ajax_response(state.as_ref(), &request, body));
    }
    let source_parameters = match parameters.get("parameters").filter(|text| !text.is_empty()) {
        None => serde_json::Map::new(),
        Some(text) => match serde_json::from_str::<Value>(text) {
            Ok(Value::Object(map)) => map,
            Ok(Value::Array(list)) if list.is_empty() => serde_json::Map::new(),
            _ => return Err(PageError::Fallback("unusual typeahead parameters")),
        },
    };
    let source = Source::for_class(&class, &source_parameters)
        .ok_or(PageError::Fallback("a datasource not ported"))?;
    let query = parameters.get("q").cloned();
    // `nonempty($request->getStr('raw'), $query)`.
    let raw = parameters
        .get("raw")
        .filter(|raw| !raw.is_empty() && *raw != "0")
        .cloned()
        .or(query);
    if raw.as_deref().is_some_and(|raw| raw.contains('(')) {
        return Err(PageError::Fallback("a typeahead function"));
    }
    if let Some(raw) = &raw {
        check_case(raw)?;
    }

    let classes = APPLICATIONS;
    let visible = viewer.can_see_applications(&*state, &classes).await?;
    let mut applications: HashMap<&'static str, bool> = classes.into_iter().zip(visible).collect();
    if class == SEARCH {
        let viewable = viewer
            .can_view_applications(&*state, &SEARCH_CLASSES)
            .await?;
        applications.extend(SEARCH_CLASSES.into_iter().zip(viewable));
    }
    // The build initiators' applications and Herald rules, whose sources
    // `getUsableDatasources()` keeps for the viewer as the search's.
    if class == BUILD_INITIATORS {
        let classes = [
            "PhabricatorApplicationsApplication",
            "PhabricatorHeraldApplication",
        ];
        let viewable = viewer.can_view_applications(&*state, &classes).await?;
        applications.extend(classes.into_iter().zip(viewable));
    }
    let run = Run {
        state: state.as_ref(),
        viewer: &viewer,
        raw,
        applications,
    };

    // `PhabricatorTypeaheadRuntimeCompositeDatasource`: one source, with
    // the limit of the controller. Its prefix stays set once the prefix
    // phase ran.
    let runtime = Source::Composite {
        transform: Transform::None,
        application: None,
        children: vec![source],
    };
    let limit = LIMIT + 1;
    let mut phases = Vec::new();
    let has_raw = run.raw.as_deref().is_some_and(|raw| !raw.is_empty());
    if has_raw {
        phases.push(Phase::Prefix);
    }
    phases.push(Phase::Content);
    let prefix = has_raw.then(|| run.prefix_query());
    let mut results: Vec<Item> = Vec::new();
    for phase in phases {
        let phase_limit = limit - results.len();
        results.extend(
            run.load(&runtime, phase, phase_limit, limit, prefix.as_deref())
                .await?,
        );
        if results.len() >= limit {
            break;
        }
    }

    let payload: Vec<Value> = results.iter().map(Item::wire_format).collect();
    let body = format!(
        "for (;;);{}",
        phab_conduit::json::encode(&json!({"error": null, "payload": payload}))
    );
    Ok(ajax_response(state.as_ref(), &request, body))
}

/// An `AphrontAjaxResponse`.
pub(crate) fn ajax_response<S: WebState>(state: &S, request: &HeaderMap, body: String) -> Response {
    let mut response = Response::new(Body::empty());
    let headers = response.headers_mut();
    php_headers::base_headers(headers, state.config(), request);
    headers.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("text/plain; charset=UTF-8"),
    );
    php_headers::cache_headers(headers, &Options::default(), state.now());
    let body = php_headers::compress_output(headers, request, body.into_bytes());
    *response.body_mut() = Body::from(body);
    response
}

#[cfg(test)]
mod tests {
    use super::*;

    /// An in-memory plan table for `keyset_pages()`: rows of (name, id,
    /// visible), read as the SQL does (`ORDER BY name ASC, id DESC`, after
    /// the cursor, `LIMIT chunk`), with a hook changing the table after
    /// each page, as a concurrent edit would.
    struct FakePlans {
        rows: std::cell::RefCell<Vec<(String, i64, bool)>>,
        fetches: std::cell::Cell<usize>,
    }

    impl FakePlans {
        fn new(rows: Vec<(String, i64, bool)>) -> Self {
            Self {
                rows: std::cell::RefCell::new(rows),
                fetches: std::cell::Cell::new(0),
            }
        }

        fn page(
            &self,
            after: Option<&(String, i64)>,
            chunk: usize,
        ) -> Vec<((String, i64), Option<Item>)> {
            self.fetches.set(self.fetches.get() + 1);
            let mut rows = self.rows.borrow().clone();
            rows.sort_by(|a, b| a.0.cmp(&b.0).then(b.1.cmp(&a.1)));
            rows.into_iter()
                .filter(|(name, id, _)| match after {
                    None => true,
                    Some((last, last_id)) => name > last || (name == last && id < last_id),
                })
                .take(chunk)
                .map(|(name, id, visible)| {
                    let item = visible.then(|| Item {
                        name: name.clone(),
                        phid: format!("PHID-HMCP-{id}"),
                        ..Item::default()
                    });
                    ((name, id), item)
                })
                .collect()
        }
    }

    fn block_on<F: std::future::Future>(future: F) -> F::Output {
        tokio::runtime::Builder::new_current_thread()
            .build()
            .unwrap()
            .block_on(future)
    }

    /// `build_plans()`' paging: a plan deleted before the cursor between
    /// two pages shifts an OFFSET page (it would skip a plan) but not a
    /// keyset page; a plan renamed past the cursor is listed once; and the
    /// pages stop once `limit` plans are visible rather than reading the
    /// whole table.
    #[test]
    fn build_plan_pages_are_keyset_pages() {
        // 1,000 plans, one in two hidden.
        let rows: Vec<(String, i64, bool)> = (1..=1000)
            .map(|id| (format!("plan {:04}", (id + 1) / 2), id, id % 2 == 0))
            .collect();
        let plans = FakePlans::new(rows);
        let items = block_on(keyset_pages(3, |after, chunk| {
            let page = plans.page(after.as_ref(), chunk);
            // After the first page: its hidden plan 1 deleted (an OFFSET
            // page would then skip plan 6) and its visible plan 2 renamed
            // past the cursor (read again by the second page).
            if plans.fetches.get() == 1 {
                let mut rows = plans.rows.borrow_mut();
                rows.retain(|row| row.1 != 1);
                if let Some(row) = rows.iter_mut().find(|row| row.1 == 2) {
                    row.0 = "plan 0002z".to_owned();
                }
            }
            std::future::ready(Ok(page))
        }))
        .unwrap();
        let phids: Vec<&str> = items.iter().map(|item| item.phid.as_str()).collect();
        assert_eq!(phids, ["PHID-HMCP-2", "PHID-HMCP-4", "PHID-HMCP-6"]);
        // 3 visible plans in pages of 4 rows (2 visible each): two pages,
        // not 250.
        assert_eq!(plans.fetches.get(), 2);
    }

    #[test]
    fn strings_are_tokenized_like_php() {
        assert_eq!(tokenize("  Foo-bar [baz] foo "), ["foo", "bar", "baz"]);
        assert_eq!(tokenize(" - "), Vec::<String>::new());
        assert_eq!(
            longest_tokens(tokenize("a bbb cc dddd e ffff")),
            ["dddd", "ffff", "bbb", "cc", "a"]
        );
    }

    #[test]
    fn latin_and_cyrillic_lowercase_like_php() {
        assert_eq!(lowercase("Émilio ÖZTÜRK Łukasz"), "émilio öztürk łukasz");
        assert_eq!(lowercase("Дмитрий"), "дмитрий");
        assert!(check_case("Émilio Дмитрий").is_ok());
        // `İ` lowercases to two characters, `Σ` with its context.
        assert!(check_case("İstanbul").is_err());
        assert!(check_case("ΣΟΦΙΑ").is_err());
    }

    #[test]
    fn integer_short_names_are_integer_keys_like_php() {
        assert!(is_php_integer_key("100"));
        assert!(is_php_integer_key("-1"));
        assert!(is_php_integer_key("0"));
        assert!(!is_php_integer_key("+1"));
        assert!(!is_php_integer_key("-0"));
        assert!(!is_php_integer_key("007"));
        assert!(!is_php_integer_key("8ball"));
        assert!(!is_php_integer_key("99999999999999999999"));
        let hundred = emoji().into_iter().find(|item| item.phid == "100").unwrap();
        assert_eq!(hundred.wire_format()[2], json!(100));
        let ball = emoji()
            .into_iter()
            .find(|item| item.phid == "8ball")
            .unwrap();
        assert_eq!(ball.wire_format()[2], json!("8ball"));
    }

    #[test]
    fn wire_formats_drop_trailing_nulls() {
        let item = Item {
            name: "alice (Alice)".to_owned(),
            uri: Some("/p/alice/".to_owned()),
            phid: "PHID-USER-alice".to_owned(),
            priority_string: Some("alice".to_owned()),
            priority_type: Some("user"),
            default_icon: Some("fa-user bluegrey"),
            autocomplete: Some("@alice".to_owned()),
            phase: Some(Phase::Prefix),
            ..Item::default()
        };
        assert_eq!(
            item.wire_format(),
            json!([
                "alice (Alice)",
                "/p/alice/",
                "PHID-USER-alice",
                "alice",
                null,
                null,
                null,
                "user",
                "fa-user bluegrey",
                null,
                null,
                null,
                null,
                null,
                "@alice",
                "prefix"
            ])
        );
    }

    #[test]
    fn names_are_lowercased_like_php() {
        assert_eq!(lowercase("Émile ÆØ Жук"), "émile æø жук");
        assert!(check_case("Émile Łukasz Иван").is_ok());
        assert!(check_case("ΣΑΣ").is_err());
        // Lowercase text of other scripts is kept.
        assert!(check_case("日本").is_ok());
        assert!(check_case("Ａ").is_err());
    }

    #[test]
    fn words_are_capitalized_like_ucwords() {
        assert_eq!(ucwords("class method\tfoo"), "Class Method\tFoo");
        assert_eq!(ucwords("function"), "Function");
    }

    #[test]
    fn object_names_are_read_like_php() {
        let classify = |name: &str| ObjectName::classify(name).ok();
        assert_eq!(classify(""), Some(ObjectName::Nothing));
        assert_eq!(classify("alice"), Some(ObjectName::Nothing));
        assert_eq!(classify("álv"), Some(ObjectName::Nothing));
        assert_eq!(classify("Á"), Some(ObjectName::Nothing));
        assert_eq!(classify("D12"), Some(ObjectName::Lookup));
        assert_eq!(classify("d12"), Some(ObjectName::Lookup));
        assert_eq!(classify("D012"), Some(ObjectName::Nothing));
        assert_eq!(classify("@alice"), Some(ObjectName::Lookup));
        assert_eq!(classify("@"), Some(ObjectName::Nothing));
        assert_eq!(classify("#"), Some(ObjectName::Nothing));
        assert_eq!(classify("#a b"), Some(ObjectName::Nothing));
        assert_eq!(classify("#team"), Some(ObjectName::Lookup));
        assert_eq!(classify("#Ünïcode"), None);
        assert_eq!(classify("R2"), Some(ObjectName::Repository));
        assert_eq!(classify("rVCT"), Some(ObjectName::Repository));
        assert_eq!(classify("rvct"), Some(ObjectName::Nothing));
        assert_eq!(classify("PHID-USER-abc"), Some(ObjectName::Lookup));
        for other in ["PHID-FILE-abc", "deadbeef", "rVCT123"] {
            assert_eq!(classify(other), None, "{other}");
        }
        assert_eq!(
            classify("H1"),
            Some(ObjectName::Typed(NamedType::HeraldRule, 1))
        );
        assert_eq!(
            classify("h01"),
            Some(ObjectName::Typed(NamedType::HeraldRule, 1))
        );
        assert_eq!(
            classify("B2"),
            Some(ObjectName::Typed(NamedType::Buildable, 2))
        );
        assert_eq!(classify("F3"), Some(ObjectName::Typed(NamedType::File, 3)));
        assert_eq!(classify("f3"), Some(ObjectName::Nothing));
        assert_eq!(classify("W4"), Some(ObjectName::Typed(NamedType::Panel, 4)));
        assert_eq!(classify("S5"), Some(ObjectName::Typed(NamedType::Space, 5)));
        assert_eq!(classify("S05"), Some(ObjectName::Nothing));
        assert_eq!(classify("E6"), Some(ObjectName::Typed(NamedType::Event, 6)));
        assert_eq!(classify("F99999999999999999999"), None);
        // Both a revision and a commit hash.
        assert_eq!(classify("d1234567"), None);
        assert_eq!(classify("F0"), Some(ObjectName::Nothing));
    }

    #[test]
    fn commit_names_are_recognized() {
        assert!(is_commit_name("rVCT123"));
        assert!(is_commit_name("rVCT:123"));
        assert!(is_commit_name("R2:123"));
        assert!(is_commit_name("R2:abcdef012345"));
        assert!(is_commit_name("abcdef0"));
        assert!(!is_commit_name("abcdef"));
        assert!(!is_commit_name("R2"));
        assert!(!is_commit_name("rVCT0"));
        assert!(!is_commit_name("R2:abcdef"));
    }

    #[test]
    fn phases_split_on_the_prefix() {
        let item = |name: &str| Item {
            name: name.to_owned(),
            ..Item::default()
        };
        let items = vec![item("Alice"), item("bob")];
        let prefix: Vec<String> = filter_phase(Phase::Prefix, items.clone(), Some("al"))
            .into_iter()
            .map(|item| item.name)
            .collect();
        assert_eq!(prefix, ["Alice"]);
        assert_eq!(filter_phase(Phase::Content, items, None).len(), 2);
    }
}
