//! Feed stories: the rows `PhabricatorFeedQuery` loads and the filtering of
//! `PhabricatorFeedStory::loadAllFromRows()` and `isVisibleInFeed()`.

use std::collections::{HashMap, HashSet};

use phab_app_differential::feed::FeedVisibility;

use phab_app_differential::{Comment, Repositories, Revision, Transaction, commit, feed, storage};
use phab_app_project as project;
use phab_conduit::MethodError;
use phab_core::{Config, Phid, PhidType, php};
use phab_db::{Database, DbError, rows};
use phab_policy::loader::LoaderError;
use phab_policy::{ApplicationPolicies, Capability, PolicyError, PolicySubject, Viewer, loader};
use serde_json::Value;
use thiserror::Error;

/// The only `PhabricatorFeedStory` subclass. Rows of other types are dropped,
/// as PHP drops rows whose class does not exist.
pub const TRANSACTION_STORY: &str = "PhabricatorApplicationTransactionFeedStory";

/// The applications of this fork (`PhabricatorApplication::
/// getAllApplications()`): an application story whose object isn't one of
/// them can't load.
pub const APPLICATIONS: &[&str] = &[
    "PhabricatorAlmanacApplication",
    "PhabricatorApplicationsApplication",
    "PhabricatorAuditApplication",
    "PhabricatorAuthApplication",
    "PhabricatorCalendarApplication",
    "PhabricatorCelerityApplication",
    "PhabricatorConduitApplication",
    "PhabricatorConfigApplication",
    "PhabricatorDaemonsApplication",
    "PhabricatorDashboardApplication",
    "PhabricatorDifferentialApplication",
    "PhabricatorDiffusionApplication",
    "PhabricatorFavoritesApplication",
    "PhabricatorFeedApplication",
    "PhabricatorFilesApplication",
    "PhabricatorFlagsApplication",
    "PhabricatorHarbormasterApplication",
    "PhabricatorHelpApplication",
    "PhabricatorHeraldApplication",
    "PhabricatorHomeApplication",
    "PhabricatorMetaMTAApplication",
    "PhabricatorNotificationsApplication",
    "PhabricatorPassphraseApplication",
    "PhabricatorPeopleApplication",
    "PhabricatorPolicyApplication",
    "PhabricatorProjectApplication",
    "PhabricatorReviewHelperApplication",
    "PhabricatorSearchApplication",
    "PhabricatorSettingsApplication",
    "PhabricatorSpacesApplication",
    "PhabricatorSubscriptionsApplication",
    "PhabricatorSupportApplication",
    "PhabricatorSystemApplication",
    "PhabricatorTestApplication",
    "PhabricatorTransactionsApplication",
    "PhabricatorTypeaheadApplication",
];

#[derive(Debug, Error)]
/// Why stories could not be loaded.
pub enum StoryError {
    /// The answer depends on something not ported; PHP must answer.
    #[error("{0}")]
    Unsupported(&'static str),
    /// Reading the database failed.
    #[error(transparent)]
    Database(#[from] DbError),
    /// Loading the objects to check failed.
    #[error(transparent)]
    Loader(#[from] LoaderError),
    /// Applying the policies failed.
    #[error(transparent)]
    Policy(#[from] PolicyError),
}

impl From<StoryError> for MethodError {
    fn from(error: StoryError) -> Self {
        match error {
            StoryError::Unsupported(reason) => Self::Unsupported(reason),
            other => Self::internal(other),
        }
    }
}

/// A `feed_storydata` row.
#[derive(Debug, Clone, PartialEq)]
pub struct StoryRow {
    /// The story's id.
    pub id: u64,
    /// The story's PHID.
    pub phid: String,
    /// The epoch in the high 32 bits, a counter in the low ones.
    pub chronological_key: u64,
    /// The `PhabricatorFeedStory` subclass.
    pub story_type: String,
    /// The decoded `storyData`.
    pub story_data: Value,
    /// The author's PHID.
    pub author_phid: String,
    /// `dateCreated`.
    pub date_created: i64,
}

impl StoryRow {
    /// `PhabricatorFeedStoryData::getEpoch()`.
    pub fn epoch(&self) -> u64 {
        self.chronological_key >> 32
    }
}

/// The order of `PhabricatorFeedIDQuery`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Order {
    /// `setOrder('oldest')`: by increasing id.
    #[default]
    Oldest,
    /// The reversed order, used to page backwards.
    Newest,
}

/// What pages are ordered and cut by.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Column {
    /// The story id, as `PhabricatorFeedIDQuery` pages.
    #[default]
    Id,
    /// The chronological key, as `PhabricatorFeedQuery` pages `/feed/`.
    ChronologicalKey,
}

impl Column {
    fn sql(self) -> &'static str {
        match self {
            Self::Id => "story.id",
            Self::ChronologicalKey => "story.chronologicalKey",
        }
    }
}

/// What a page of `PhabricatorFeedIDQuery` selects.
#[derive(Debug, Clone, Copy, Default)]
pub struct Page<'a> {
    /// `withIDs()`.
    pub ids: Option<&'a [u64]>,
    /// `PhabricatorFeedQuery::withChronologicalKeys()`.
    pub keys: Option<&'a [u64]>,
    /// Only rows past this value of `column`, in `order`.
    pub after: Option<u64>,
    /// The order of the rows and of `after`.
    pub order: Order,
    /// `None` loads every row.
    pub limit: Option<usize>,
    /// The column of `order` and `after`.
    pub column: Column,
    /// `PhabricatorFeedQuery::withFilterPHIDs()`: only stories referencing
    /// one of these objects, like their author.
    pub references: Option<&'a [Phid]>,
}

impl Page<'_> {
    fn sql(&self, database: &Database) -> String {
        let column = self.column.sql();
        let mut conditions = Vec::new();
        if let Some(ids) = self.ids {
            conditions.push(format!(
                "story.id IN ({})",
                phab_db::placeholders(ids.len())
            ));
        }
        if let Some(keys) = self.keys {
            conditions.push(format!(
                "ref.chronologicalKey IN ({})",
                phab_db::placeholders(keys.len())
            ));
        }
        if let Some(references) = self.references {
            conditions.push(format!(
                "ref.objectPHID IN ({})",
                phab_db::placeholders(references.len())
            ));
        }
        if self.after.is_some() {
            conditions.push(match self.order {
                Order::Oldest => format!("{column} > ?"),
                Order::Newest => format!("{column} < ?"),
            });
        }
        let filter = if conditions.is_empty() {
            String::new()
        } else {
            format!(" WHERE {}", conditions.join(" AND "))
        };
        let direction = match self.order {
            Order::Oldest => "ASC",
            Order::Newest => "DESC",
        };
        let limit = self
            .limit
            .map(|limit| format!(" LIMIT {limit}"))
            .unwrap_or_default();
        format!(
            "SELECT story.id, story.phid, story.chronologicalKey, story.storyType, \
             story.storyData, story.authorPHID, story.dateCreated FROM {} story JOIN {} ref \
             ON ref.chronologicalKey = story.chronologicalKey{filter} \
             GROUP BY story.chronologicalKey ORDER BY {column} {direction}{limit}",
            database.table("feed", "feed_storydata"),
            database.table("feed", "feed_storyreference"),
        )
    }
}

/// `PhabricatorFeedQuery::loadPage()`: stories without references are
/// notifications and are not part of the feed.
pub async fn load_page(database: &Database, page: Page<'_>) -> Result<Vec<StoryRow>, DbError> {
    if page.ids.is_some_and(<[u64]>::is_empty)
        || page.keys.is_some_and(<[u64]>::is_empty)
        || page.references.is_some_and(<[Phid]>::is_empty)
    {
        return Ok(Vec::new());
    }
    let sql = page.sql(database);
    let query = phab_db::bind_all(
        phab_db::sqlx::query(&sql),
        page.ids.unwrap_or_default().iter().copied(),
    );
    let query = phab_db::bind_all(query, page.keys.unwrap_or_default().iter().copied());
    let query = phab_db::bind_all(
        query,
        page.references.unwrap_or_default().iter().map(Phid::as_str),
    );
    let rows = phab_db::bind_all(query, page.after)
        .fetch_all(database.pool())
        .await?;
    rows.iter().map(story_row).collect()
}

fn story_row(row: &phab_db::sqlx::mysql::MySqlRow) -> Result<StoryRow, DbError> {
    Ok(StoryRow {
        id: rows::uint(row, "id")?,
        phid: rows::text(row, "phid")?,
        chronological_key: rows::uint(row, "chronologicalKey")?,
        story_type: rows::text(row, "storyType")?,
        story_data: rows::json(row, "storyData")?,
        author_phid: rows::text(row, "authorPHID")?,
        date_created: rows::int(row, "dateCreated")?,
    })
}

/// What a page of `PhabricatorNotificationQuery` selects: a user's
/// notifications, newest first by default.
#[derive(Debug, Clone, Copy)]
pub struct NotificationPage<'a> {
    /// `withUserPHIDs()`; `None` for the cursor's query, which PHP builds
    /// without it (`applyExternalCursorConstraintsToQuery()` only sets
    /// `withKeys()`): any user's notification of the story.
    pub user: Option<&'a Phid>,
    /// `withUnread(true)`: only the notifications not viewed yet.
    pub unread: bool,
    /// Only rows past this chronological key, in `order`.
    pub after: Option<u64>,
    /// The order of the rows and of `after`.
    pub order: Order,
    /// Only rows newer than this chronological key (a `before` cursor:
    /// `loadPage()` orders by `chronologicalKey DESC` whichever way the
    /// pager goes, so these are the newest such rows).
    pub newer_than: Option<u64>,
    /// How many rows to load.
    pub limit: usize,
}

/// `PhabricatorNotificationQuery::loadPage()`: the stories of the page,
/// each with whether the user viewed it (`hasViewed`).
pub async fn load_notification_page(
    database: &Database,
    page: NotificationPage<'_>,
) -> Result<Vec<(StoryRow, bool)>, DbError> {
    let mut conditions = Vec::new();
    if page.user.is_some() {
        conditions.push("notification.userPHID = ?");
    }
    if page.unread {
        conditions.push("notification.hasViewed = 0");
    }
    let (comparison, direction) = match page.order {
        Order::Oldest => ("notification.chronologicalKey > ?", "ASC"),
        Order::Newest => ("notification.chronologicalKey < ?", "DESC"),
    };
    if page.after.is_some() {
        conditions.push(comparison);
    }
    if page.newer_than.is_some() {
        conditions.push("notification.chronologicalKey > ?");
    }
    let sql = format!(
        "SELECT story.id, story.phid, story.chronologicalKey, story.storyType, \
         story.storyData, story.authorPHID, story.dateCreated, notification.hasViewed \
         FROM {} notification JOIN {} story \
         ON notification.chronologicalKey = story.chronologicalKey{}{} \
         ORDER BY notification.chronologicalKey {direction} LIMIT {}",
        database.table("feed", "feed_storynotification"),
        database.table("feed", "feed_storydata"),
        if conditions.is_empty() { "" } else { " WHERE " },
        conditions.join(" AND "),
        page.limit,
    );
    let query = phab_db::sqlx::query(&sql);
    let query = match page.user {
        Some(user) => query.bind(user.as_str()),
        None => query,
    };
    let rows = phab_db::bind_all(query, page.after.into_iter().chain(page.newer_than))
        .fetch_all(database.pool())
        .await?;
    rows.iter()
        .map(|row| Ok((story_row(row)?, rows::flag(row, "hasViewed")?)))
        .collect()
}

/// What a story Rust shows is about.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StoryObject {
    /// A revision, with `DifferentialTransaction`s.
    Revision,
    /// A commit, with `PhabricatorAuditTransaction`s.
    Commit,
    /// A project, with `PhabricatorProjectTransaction`s.
    Project,
    /// An application, with
    /// `PhabricatorApplicationApplicationTransaction`s.
    Application,
    /// A user, with `PhabricatorUserTransaction`s.
    User,
    /// A file, with `PhabricatorFileTransaction`s.
    File,
}

impl StoryObject {
    fn of(object: &Phid) -> Option<Self> {
        match object.phid_type() {
            PhidType::REVISION => Some(Self::Revision),
            PhidType::COMMIT => Some(Self::Commit),
            PhidType::PROJECT => Some(Self::Project),
            PhidType::APPLICATION => Some(Self::Application),
            PhidType::USER => Some(Self::User),
            PhidType::FILE => Some(Self::File),
            _ => None,
        }
    }

    /// The subtype of its transactions' PHIDs.
    fn transaction_subtype(self) -> &'static str {
        match self {
            Self::Revision => "DREV",
            Self::Commit => "CMIT",
            Self::Project => "PROJ",
            Self::Application => "APPS",
            Self::User => "USER",
            Self::File => "FILE",
        }
    }

    fn has_transaction(self, phid: &Phid) -> bool {
        phid.phid_type() == PhidType::TRANSACTION
            && phid.subtype() == Some(self.transaction_subtype())
    }

    /// `shouldHideForFeed()` of its transactions.
    fn feed_visibility(
        self,
        transaction: &Transaction,
        comment: Option<&Comment>,
    ) -> FeedVisibility {
        match self {
            Self::Revision => feed::feed_visibility(transaction, comment),
            Self::Commit => feed::audit_feed_visibility(transaction, comment),
            Self::Project => feed::project_feed_visibility(transaction, comment),
            Self::Application => feed::application_feed_visibility(transaction, comment),
            Self::User => feed::user_feed_visibility(transaction),
            // No file transaction type overrides `shouldHideForFeed()`.
            Self::File => feed::hidden_for_feed_before_should_hide(transaction)
                .unwrap_or_else(|| feed::should_hide(transaction, comment)),
        }
    }
}

/// A story of the page with the objects it needs.
struct Candidate {
    row: StoryRow,
    kind: StoryObject,
    object: Phid,
    transactions: Vec<Phid>,
}

impl Candidate {
    /// Reads `transactionPHIDs` and `objectPHID`; `None` if the story is
    /// hidden whatever the viewer.
    fn parse(row: StoryRow) -> Result<Option<Self>, StoryError> {
        let Value::Object(data) = &row.story_data else {
            // PHP fails reading the values of anything but a dictionary.
            return Err(StoryError::Unsupported(
                "feed story data is not a dictionary",
            ));
        };
        let transactions: Vec<Phid> = match data.get("transactionPHIDs") {
            Some(Value::Array(items)) => items.iter().collect(),
            Some(Value::Object(entries)) => entries.values().collect::<Vec<_>>(),
            _ => return Err(StoryError::Unsupported("feed story without transactions")),
        }
        .into_iter()
        .map(|phid| phid.as_str().map(Phid::new))
        .collect::<Option<_>>()
        .ok_or(StoryError::Unsupported(
            "feed story with invalid transactions",
        ))?;
        // isVisibleInFeed() is false without transactions.
        if transactions.is_empty() {
            return Ok(None);
        }
        let object = match data.get("objectPHID") {
            Some(Value::String(phid)) if php::is_truthy_str(phid) => Phid::new(phid),
            Some(value) if php::is_truthy(value) => {
                return Err(StoryError::Unsupported("feed story with an invalid object"));
            }
            // renderView() fails without the object's handle, and the method
            // skips stories which fail to render.
            _ => return Err(StoryError::Unsupported("feed story without an object")),
        };
        let kind = StoryObject::of(&object)
            .filter(|kind| transactions.iter().all(|phid| kind.has_transaction(phid)))
            .ok_or(StoryError::Unsupported(
                "feed story about objects other than revisions, commits, projects, \
                 applications, users and files",
            ))?;
        Ok(Some(Self {
            row,
            kind,
            object,
            transactions,
        }))
    }
}

fn sorted(phids: impl IntoIterator<Item = Phid>) -> Vec<Phid> {
    let mut phids: Vec<Phid> = phids.into_iter().collect();
    phids.sort();
    phids.dedup();
    phids
}

impl From<storage::VisibilityError> for StoryError {
    fn from(error: storage::VisibilityError) -> Self {
        match error {
            storage::VisibilityError::Loader(error) => Self::Loader(error),
            storage::VisibilityError::Policy(error) => Self::Policy(error),
        }
    }
}

/// The objects of a page's stories the viewer can see.
struct VisibleObjects {
    /// The revisions, commits, projects and applications.
    objects: HashSet<Phid>,
    /// Transactions whose object is visible too.
    transactions: HashMap<Phid, Transaction>,
    comments: HashMap<Phid, Comment>,
}

/// The transactions of the stories, each from its object's table, with
/// their comments (projects, applications and users have none).
async fn load_transactions(
    database: &Database,
    candidates: &[Candidate],
) -> Result<(Vec<Transaction>, Vec<Comment>), StoryError> {
    let of_kind = |kind: StoryObject| {
        sorted(
            candidates
                .iter()
                .filter(|candidate| candidate.kind == kind)
                .flat_map(|candidate| candidate.transactions.iter().cloned()),
        )
    };
    let revision_transactions =
        storage::load_transactions(database, &of_kind(StoryObject::Revision)).await?;
    let commit_transactions = storage::load_application_transactions(
        database,
        "audit",
        "audit_transaction",
        &of_kind(StoryObject::Commit),
    )
    .await?;
    let project_transactions = storage::load_application_transactions(
        database,
        "project",
        "project_transaction",
        &of_kind(StoryObject::Project),
    )
    .await?;
    let application_transactions = storage::load_application_transactions(
        database,
        "application",
        "application_applicationtransaction",
        &of_kind(StoryObject::Application),
    )
    .await?;
    let comment_phids = |transactions: &[Transaction]| {
        sorted(
            transactions
                .iter()
                .filter_map(|xaction| xaction.comment_phid.clone()),
        )
    };
    let mut comments =
        storage::load_comments(database, &comment_phids(&revision_transactions)).await?;
    comments.extend(
        storage::load_application_comments(
            database,
            "audit",
            "audit_transaction_comment",
            &comment_phids(&commit_transactions),
        )
        .await?,
    );
    let user_transactions = storage::load_application_transactions(
        database,
        "user",
        "user_transaction",
        &of_kind(StoryObject::User),
    )
    .await?;
    let file_transactions = storage::load_application_transactions(
        database,
        "file",
        "file_transaction",
        &of_kind(StoryObject::File),
    )
    .await?;
    let mut transactions = revision_transactions;
    transactions.extend(commit_transactions);
    transactions.extend(project_transactions);
    transactions.extend(application_transactions);
    comments.extend(
        storage::load_application_comments(
            database,
            "file",
            "file_transaction_comment",
            &comment_phids(&file_transactions),
        )
        .await?,
    );
    transactions.extend(user_transactions);
    transactions.extend(file_transactions);
    Ok((transactions, comments))
}

/// Whether the application of objects of `phid_type` is installed with its
/// default view policy. PHP's object queries load nothing of an
/// application the viewer can't see (`getAllInstalledTypes($viewer)`):
/// its stories are dropped and its notifications purged as phantoms. Rust
/// doesn't evaluate application policies for stories: a configured view
/// policy (`phabricator.application-settings`, `policy.locked`) or an
/// uninstalled application is PHP's. Types without an application (PHID
/// types of applications themselves) are always default.
pub fn application_view_is_default(config: &Config, phid_type: PhidType) -> bool {
    let Some(class) = phab_policy::application::application_for_phid_type(phid_type) else {
        return true;
    };
    let policies = ApplicationPolicies::from_config(config);
    let allow_public = config.allow_public();
    let default = if allow_public {
        phab_policy::POLICY_PUBLIC
    } else {
        phab_policy::POLICY_USER
    };
    policies.is_installed(class)
        && policies.policy(class, Capability::VIEW, allow_public) == default
}

/// The commits of `phids` the viewer can see (`DiffusionCommitQuery`),
/// as the feed loads them: those whose handles are complete.
pub async fn visible_commits(
    database: &Database,
    config: &Config,
    viewer: &Viewer,
    phids: &[Phid],
    now: i64,
) -> Result<Vec<Phid>, StoryError> {
    Ok(
        commit::load_visible_by_phids(database, config, viewer, phids, now)
            .await?
            .into_keys()
            .collect(),
    )
}

/// The projects of `phids` the viewer can see (`PhabricatorProjectQuery`).
pub async fn visible_projects(
    database: &Database,
    config: &Config,
    viewer: &Viewer,
    phids: &[Phid],
    now: i64,
) -> Result<Vec<Phid>, StoryError> {
    let projects = project::storage::load_by_phid(database, phids).await?;
    let (projects, _) = project::policy::visible_projects(database, config, viewer, projects, now)
        .await
        .map_err(|error| match error {
            project::policy::VisibilityError::Database(error) => StoryError::Database(error),
            project::policy::VisibilityError::Loader(error) => StoryError::Loader(error),
            project::policy::VisibilityError::Policy(error) => StoryError::Policy(error),
        })?;
    Ok(projects.into_iter().map(|project| project.phid).collect())
}

/// The files of `phids` `viewer` can see (`PhabricatorFileQuery` and the
/// policy filter), as far as their own policy, author and builtin or
/// profile status show them. A file they don't show to the viewer which is
/// attached to objects, or a thumbnail of another file, is
/// [`StoryError::Unsupported`]: its attachments or its original might.
pub async fn visible_files(
    database: &Database,
    config: &Config,
    viewer: &Viewer,
    phids: &[Phid],
    now: i64,
) -> Result<Vec<phab_app_files::File>, StoryError> {
    let files = phab_app_files::load_by_phids(database, phids).await?;
    if files.is_empty() {
        return Ok(files);
    }
    // `PHID-VOID` marks the thumbnails of builtin files, which have none.
    let originals = phab_app_files::originals(database, &files).await?;
    if originals
        .values()
        .any(|original| original.phid_type() != PhidType::VOID)
    {
        return Err(StoryError::Unsupported("feed stories about thumbnails"));
    }
    let shown = phab_app_files::visible(
        database,
        config,
        viewer,
        files.clone(),
        &HashSet::<Phid>::new(),
        now,
    )
    .await
    .map_err(|error| match error {
        phab_app_files::VisibilityError::Loader(error) => StoryError::Loader(error),
        phab_app_files::VisibilityError::Policy(error) => StoryError::Policy(error),
    })?;
    let hidden: Vec<phab_app_files::File> = files
        .into_iter()
        .filter(|file| !shown.iter().any(|seen| seen.phid == file.phid))
        .collect();
    if !phab_app_files::attached_objects(database, &hidden)
        .await?
        .is_empty()
    {
        return Err(StoryError::Unsupported(
            "feed stories about files attached to objects",
        ));
    }
    Ok(shown)
}

/// The users of `phids` which exist.
async fn existing_users(database: &Database, phids: &[Phid]) -> Result<Vec<Phid>, DbError> {
    if phids.is_empty() {
        return Ok(Vec::new());
    }
    let sql = format!(
        "SELECT phid FROM {} WHERE phid IN ({})",
        database.table("user", "user"),
        phab_db::placeholders(phids.len())
    );
    let found = phab_db::bind_all(phab_db::sqlx::query(&sql), phids.iter().map(Phid::as_str))
        .fetch_all(database.pool())
        .await?;
    found
        .iter()
        .map(|row| Ok(Phid::new(rows::text(row, "phid")?)))
        .collect()
}

impl VisibleObjects {
    #[expect(
        clippy::too_many_lines,
        reason = "one query per type of object, filtered as PHP's object queries filter them"
    )]
    async fn load(
        database: &Database,
        config: &Config,
        viewer: &Viewer,
        candidates: &[Candidate],
        now: i64,
    ) -> Result<Self, StoryError> {
        let (transactions, comments) = load_transactions(database, candidates).await?;
        let object_phids = |of: PhidType| {
            sorted(
                candidates
                    .iter()
                    .map(|candidate| candidate.object.clone())
                    .chain(
                        transactions
                            .iter()
                            .map(|xaction| xaction.object_phid.clone()),
                    )
                    .filter(|phid| phid.phid_type() == of),
            )
        };
        let revisions =
            storage::load_revisions(database, &object_phids(PhidType::REVISION)).await?;
        let commits = commit::load_visible_by_phids(
            database,
            config,
            viewer,
            &object_phids(PhidType::COMMIT),
            now,
        )
        .await?;
        let projects = visible_projects(
            database,
            config,
            viewer,
            &object_phids(PhidType::PROJECT),
            now,
        )
        .await?;
        // `PhabricatorApplicationQuery`: the applications of this fork,
        // with their view policy.
        let applications: Vec<Phid> = object_phids(PhidType::APPLICATION)
            .into_iter()
            .filter(|phid| {
                phid.as_str()
                    .strip_prefix("PHID-APPS-")
                    .is_some_and(|class| APPLICATIONS.contains(&class))
            })
            .collect();
        // `PhabricatorPeopleQuery`: every user which exists, whose view
        // policy is public (`PhabricatorUser::getPolicy()`).
        let users = existing_users(database, &object_phids(PhidType::USER)).await?;
        let files: Vec<Phid> =
            visible_files(database, config, viewer, &object_phids(PhidType::FILE), now)
                .await?
                .into_iter()
                .map(|file| file.phid)
                .collect();
        let policies = ApplicationPolicies::from_config(config);
        let subjects: Vec<PolicySubject> = revisions
            .iter()
            .map(Revision::subject)
            .chain(users.iter().map(|phid| {
                PolicySubject::new(Some(phid.clone()), phab_policy::ObjectKind::Other)
                    .with_policy(Capability::VIEW, phab_policy::POLICY_PUBLIC)
            }))
            .chain(applications.iter().filter_map(|phid| {
                let class = phid.as_str().strip_prefix("PHID-APPS-")?;
                Some(policies.subject(class, config.allow_public()))
            }))
            .chain(transactions.iter().map(Transaction::subject))
            .chain(comments.iter().map(Comment::subject))
            .collect();
        let refs: Vec<&PolicySubject> = subjects.iter().collect();
        let facts = loader::load_facts(
            database,
            config,
            viewer,
            &refs,
            &Repositories { database },
            now,
        )
        .await?;
        let passed = phab_policy::filter(viewer, &refs, &[Capability::VIEW], &facts)?;
        let can_see: HashSet<&Phid> = refs
            .iter()
            .zip(passed)
            .filter_map(|(subject, ok)| subject.phid.as_ref().filter(|_| ok))
            .collect();

        // Commits follow their repository, which `load_visible_by_phids()`
        // checked, as `visible_projects()` checked the projects.
        let objects: HashSet<Phid> = revisions
            .into_iter()
            .map(|revision| revision.phid)
            .filter(|phid| can_see.contains(phid))
            .chain(commits.into_keys())
            .chain(projects)
            .chain(
                applications
                    .into_iter()
                    .filter(|phid| can_see.contains(phid)),
            )
            .chain(users.into_iter().filter(|phid| can_see.contains(phid)))
            .chain(files)
            .collect();
        // The transaction query drops transactions whose object is not
        // visible, and attaches the comments the viewer can see.
        let transactions = transactions
            .into_iter()
            .filter(|xaction| {
                can_see.contains(&xaction.phid) && objects.contains(&xaction.object_phid)
            })
            .map(|xaction| (xaction.phid.clone(), xaction))
            .collect();
        let comments = comments
            .into_iter()
            .filter(|comment| can_see.contains(&comment.phid))
            .map(|comment| (comment.phid.clone(), comment))
            .collect();
        Ok(Self {
            objects,
            transactions,
            comments,
        })
    }

    /// The story's transactions and whether each shows in feed; `None` if
    /// the viewer can't see every object the story is about.
    fn transactions(&self, candidate: &Candidate) -> Option<Vec<(Transaction, FeedVisibility)>> {
        if !self.objects.contains(&candidate.object) {
            return None;
        }
        candidate
            .transactions
            .iter()
            .map(|phid| {
                let xaction = self.transactions.get(phid)?;
                let comment = xaction
                    .comment_phid
                    .as_ref()
                    .and_then(|phid| self.comments.get(phid));
                Some((
                    xaction.clone(),
                    candidate.kind.feed_visibility(xaction, comment),
                ))
            })
            .collect()
    }
}

/// What to do with a story whose visibility depends on code that is not
/// ported.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Unported {
    /// Fail with [`StoryError::Unsupported`], so PHP answers.
    Fail,
    /// Leave the story out and count it.
    Skip,
}

/// A story the viewer can see, with its transactions.
#[derive(Debug, Clone)]
pub struct VisibleStory {
    /// The story row.
    pub row: StoryRow,
    /// The revision, commit, project or application it is about.
    pub object: Phid,
    /// Its transactions, in order, and whether each is hidden from feed
    /// (`shouldHideForFeed()`).
    pub transactions: Vec<(Transaction, bool)>,
    /// The text of the comments of its `core:comment` transactions which
    /// the viewer can see, in order: the markup fields of the story
    /// (`getFieldStoryMarkupFields()`), which PHP renders as it loads it.
    pub comments: Vec<String>,
    /// The transactions of [`VisibleStory::comments`], in the same order.
    pub commented: Vec<Phid>,
}

impl VisibleStory {
    /// A row which did not go through [`load_visible()`] yet, for queries
    /// whose loaded and filtered rows must have the same type.
    pub fn unfiltered(row: StoryRow) -> Self {
        Self {
            row,
            object: Phid::new(""),
            transactions: Vec::new(),
            comments: Vec::new(),
            commented: Vec::new(),
        }
    }

    /// `getPrimaryTransaction()`: the first transaction shown in feed.
    pub fn primary_transaction(&self) -> Option<&Transaction> {
        phab_app_differential::title::primary_transaction(&self.transactions)
    }
}

/// The stories of a page a viewer can see.
#[derive(Debug, Clone, Default)]
pub struct Stories {
    /// The visible stories, in order.
    pub visible: Vec<VisibleStory>,
    /// How many stories were left out because Rust can't tell whether the
    /// viewer may see them ([`Unported::Skip`]).
    pub skipped: usize,
    /// The stories the viewer may see whose transactions are all hidden
    /// from feed, which PHP loads (and renders the comments of) before it
    /// drops them.
    pub hidden: Vec<VisibleStory>,
    /// The objects of the stories which the viewer can see, whether their
    /// stories are or not (`PhabricatorObjectQuery` of
    /// `loadAllFromRows()`), sorted.
    pub objects: Vec<Phid>,
}

impl Stories {
    /// `PhabricatorNotificationQuery` keeps the stories visible in
    /// notifications (`isVisibleInNotifications()`), which Rust takes as
    /// those visible in feed: they differ only for a user's test
    /// notification (`PhabricatorUserNotifyTransaction`, hidden from feed,
    /// shown in notifications with an arbitrary title), which is PHP's.
    pub fn check_notifications(&self) -> Result<(), StoryError> {
        let differs = self.visible.iter().chain(&self.hidden).any(|story| {
            story.object.phid_type() == PhidType::USER
                && story
                    .transactions
                    .iter()
                    .any(|(transaction, _)| transaction.transaction_type == "notify")
        });
        if differs {
            return Err(StoryError::Unsupported("test notifications"));
        }
        Ok(())
    }
}

/// The stories of a page `viewer` can see, in order: `willFilterPage()` of
/// `PhabricatorFeedQuery`, then the policy filter.
pub async fn load_visible(
    database: &Database,
    config: &Config,
    viewer: &Viewer,
    rows: Vec<StoryRow>,
    now: i64,
    unported: Unported,
) -> Result<Stories, StoryError> {
    let mut skipped = 0;
    let mut candidates = Vec::new();
    for row in rows {
        if !row.story_type.eq_ignore_ascii_case(TRANSACTION_STORY) {
            continue;
        }
        match Candidate::parse(row) {
            // PHP drops stories about objects of an application the viewer
            // can't see (`getAllInstalledTypes($viewer)`); Rust doesn't
            // follow that for every type: a configured view policy is PHP's.
            Ok(Some(candidate))
                if !application_view_is_default(config, candidate.object.phid_type()) =>
            {
                if unported == Unported::Skip {
                    skipped += 1;
                } else {
                    return Err(StoryError::Unsupported(
                        "stories of an application with a configured view policy",
                    ));
                }
            }
            Ok(Some(candidate)) => candidates.push(candidate),
            Ok(None) => {}
            Err(StoryError::Unsupported(_)) if unported == Unported::Skip => skipped += 1,
            Err(error) => return Err(error),
        }
    }
    if candidates.is_empty() {
        return Ok(Stories {
            visible: Vec::new(),
            skipped,
            hidden: Vec::new(),
            objects: Vec::new(),
        });
    }
    let objects = VisibleObjects::load(database, config, viewer, &candidates, now).await?;
    let visible_objects = sorted(
        candidates
            .iter()
            .map(|candidate| candidate.object.clone())
            .filter(|object| objects.objects.contains(object)),
    );

    // PhabricatorFeedStory::getPolicy() is the most open policy.
    let can_see_stories = viewer.is_omnipotent || viewer.is_logged_in() || config.allow_public();

    let mut visible = Vec::new();
    let mut hidden = Vec::new();
    for candidate in candidates {
        let Some(transactions) = objects.transactions(&candidate) else {
            continue;
        };
        let feed: Vec<FeedVisibility> = transactions.iter().map(|(_, feed)| *feed).collect();
        let (commented, comments): (Vec<Phid>, Vec<String>) = transactions
            .iter()
            .filter(|(xaction, _)| xaction.transaction_type == "core:comment")
            .filter_map(|(xaction, _)| {
                let comment = objects.comments.get(xaction.comment_phid.as_ref()?)?;
                Some((xaction.phid.clone(), comment.content.clone()))
            })
            .filter(|(_, content)| !content.is_empty())
            .unzip();
        let story = |candidate: Candidate| VisibleStory {
            object: candidate.object,
            row: candidate.row,
            transactions: transactions
                .into_iter()
                .map(|(xaction, feed)| (xaction, feed == FeedVisibility::Hidden))
                .collect(),
            comments,
            commented,
        };
        match feed::story_visibility(&feed) {
            FeedVisibility::Visible if can_see_stories => visible.push(story(candidate)),
            FeedVisibility::Hidden if can_see_stories => hidden.push(story(candidate)),
            FeedVisibility::Unknown => match unported {
                Unported::Fail => {
                    return Err(StoryError::Unsupported(
                        "feed visibility of a transaction is not ported",
                    ));
                }
                Unported::Skip => skipped += 1,
            },
            _ => {}
        }
    }
    published_comments(database, visible.iter_mut().chain(hidden.iter_mut())).await?;
    Ok(Stories {
        visible,
        skipped,
        hidden,
        objects: visible_objects,
    })
}

/// Replaces the comments of `stories` which were edited after PHP first
/// rendered them with the version PHP shows.
///
/// PHP renders a story's comments through its markup cache, whose key
/// (`PhabricatorFeedStory::getMarkupFieldKey()`:
/// `feed:<chronological key>:comment/<transaction ID>`) doesn't name the
/// comment's version: once a story rendered, it shows the version it
/// rendered (and cached) then, however the comment was edited later. That
/// is the latest version created before the cache entry; without an entry,
/// PHP renders (and caches) the current version. Removed and emptied
/// comments have no markup field (no body), whatever was cached.
async fn published_comments<'a>(
    database: &Database,
    stories: impl Iterator<Item = &'a mut VisibleStory>,
) -> Result<(), StoryError> {
    // The comments' transactions, by application: revisions, commits and
    // files.
    let tables = [
        (
            PhidType::REVISION,
            "differential",
            "differential_transaction",
        ),
        (PhidType::COMMIT, "audit", "audit_transaction"),
        (PhidType::FILE, "file", "file_transaction"),
    ];
    let mut stories: Vec<&mut VisibleStory> = stories
        .filter(|story| !story.commented.is_empty())
        .collect();
    let mut ids: HashMap<Phid, u64> = HashMap::new();
    for (kind, application, table) in tables {
        let phids = sorted(
            stories
                .iter()
                .filter(|story| story.object.phid_type() == kind)
                .flat_map(|story| story.commented.iter().cloned()),
        );
        if phids.is_empty() {
            continue;
        }
        // Only edited comments have versions after the first.
        let sql = format!(
            "SELECT id, phid FROM {} WHERE commentVersion > 1 AND phid IN ({})",
            database.table(application, table),
            phab_db::placeholders(phids.len())
        );
        let found = phab_db::bind_all(phab_db::sqlx::query(&sql), phids.iter().map(Phid::as_str))
            .fetch_all(database.pool())
            .await
            .map_err(DbError::from)?;
        for row in &found {
            ids.insert(Phid::new(rows::text(row, "phid")?), rows::uint(row, "id")?);
        }
    }
    if ids.is_empty() {
        return Ok(());
    }
    for story in &mut stories {
        for at in 0..story.commented.len() {
            let Some(id) = ids.get(&story.commented[at]) else {
                continue;
            };
            let key = format!("feed:{}:comment/{id}@", story.row.chronological_key);
            let Some(cached) = cache_date(database, &key).await? else {
                continue;
            };
            let table = match story.object.phid_type() {
                PhidType::COMMIT => database.table("audit", "audit_transaction_comment"),
                PhidType::FILE => database.table("file", "file_transaction_comment"),
                _ => database.table("differential", "differential_transaction_comment"),
            };
            let sql = format!(
                "SELECT content, commentVersion, dateCreated FROM {table} \
                 WHERE transactionPHID = ? ORDER BY commentVersion, id"
            );
            let versions = phab_db::sqlx::query(&sql)
                .bind(story.commented[at].as_str())
                .fetch_all(database.pool())
                .await
                .map_err(DbError::from)?;
            let mut shown = None;
            for version in &versions {
                let created = rows::int(version, "dateCreated")?;
                // Cached in the second of an edit: before or after it.
                if created == cached && rows::int(version, "commentVersion")? > 1 {
                    return Err(StoryError::Unsupported(
                        "a story cached in the second its comment was edited",
                    ));
                }
                if created <= cached {
                    shown = rows::opt_text(version, "content")?;
                }
            }
            match shown {
                Some(text) if !text.is_empty() => story.comments[at] = text,
                _ => {
                    return Err(StoryError::Unsupported(
                        "a story whose cached comment Rust can't find",
                    ));
                }
            }
        }
    }
    Ok(())
}

/// `dateCreated` of PHP's markup cache entry whose key starts with
/// `prefix` (the field's key, before the engine's version), if any.
async fn cache_date(database: &Database, prefix: &str) -> Result<Option<i64>, StoryError> {
    let sql = format!(
        "SELECT dateCreated FROM {} WHERE cacheKey LIKE ?",
        database.table("cache", "cache_markupcache")
    );
    let found = phab_db::sqlx::query(&sql)
        .bind(format!("{prefix}%"))
        .fetch_all(database.pool())
        .await
        .map_err(DbError::from)?;
    match found.as_slice() {
        [] => Ok(None),
        [row] => Ok(Some(rows::int(row, "dateCreated")?)),
        _ => Err(StoryError::Unsupported("markup cached more than once")),
    }
}

/// The rows of [`load_visible()`], failing on what is not ported: what
/// `feed.query_id` needs.
pub async fn visible_stories(
    database: &Database,
    config: &Config,
    viewer: &Viewer,
    rows: Vec<StoryRow>,
    now: i64,
) -> Result<Vec<StoryRow>, StoryError> {
    let stories = load_visible(database, config, viewer, rows, now, Unported::Fail).await?;
    Ok(stories.visible.into_iter().map(|story| story.row).collect())
}
