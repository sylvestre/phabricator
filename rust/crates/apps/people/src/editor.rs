//! `PhabricatorUserTransactionEditor`: what `user.edit` writes, and through
//! it `user.enable` and `user.disable`.
//!
//! An edit is planned first: the checks PHP's editor makes and the old and
//! new values of the transactions. Anything not ported is
//! [`MethodError::Unsupported`] there, before anything is written. Then one
//! MySQL transaction writes the rows PHP does:
//!
//! - the user row (`PhabricatorUser::save()`), saved even when no
//!   transaction has an effect;
//! - not the profile: `save()` saves it only once something called
//!   `loadUserProfile()` on that user object, which Conduit edits don't;
//! - the name tokens (`updateNameTokens()`);
//! - a `PhabricatorSearchWorker` task (`queueDocumentForIndexing()`);
//! - the transactions;
//! - the `PhabricatorApplicationTransactionPublishWorker` task, so feed
//!   stories still come from PHP's daemons.
//!
//! Users have no Herald adapter, no mail and no edges.
//!
//! Ported transactions: `user.disable`, `user.admin` (the web's "Make
//! Administrator", see [`crate::web`]), and `user.approve` without effect.
//! The policy exceptions of the edits the actor may not make (disabling
//! users without "Can Disable Users", an empty edit of another user) are
//! answered with PHP's message on Conduit; global policies only.
//! Left to PHP: approvals (they send mail), configured custom fields, the
//! web's policy exceptions, users without a
//! conduit certificate or account secret (`save()` makes them up) and
//! real names whose lowercase PHP's `mbstring` might not give as Rust does
//! (`is_tokenizable()`).

use phab_auth::mail::{self, SERVER_NAME, Setter};

use crate::profile;
use phab_auth::user::{is_plain, is_tokenizable, name_tokens as tokenize};
use phab_conduit::remarkup::{self, ObjectMentions};
use phab_conduit::{ApiRequest, MethodError, edit};
use phab_core::{Phid, PhidType, php, random};
use phab_db::editor::{self as db_editor, CONDUIT_SOURCE, TransactionRow, WEB_SOURCE};
use phab_db::{Database, rows, worker};
use phab_policy::loader::{self, NoExtendedObjects};
use phab_policy::{Capability, ObjectKind, POLICY_ADMIN, POLICY_NOONE, PolicySubject, Viewer};
use serde_json::json;

/// `PhabricatorPeopleApplication`.
const APPLICATION_CLASS: &str = "PhabricatorPeopleApplication";
/// `PeopleDisableUsersCapability`, admin-only by default.
const DISABLE_USERS: Capability = Capability("people.disable.users");
/// `PhabricatorUserEditEngine::ENGINECONST`.
const ENGINE_KEY: &str = "people.user";
/// `PhabricatorWorker::PRIORITY_INDEX`.
const PRIORITY_INDEX: i64 = 3500;

/// One transaction of the request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Change {
    /// `disabled`: `user.disable`.
    Disabled(bool),
    /// `approved`: `user.approve`.
    Approved(bool),
    /// `user.admin` (`PhabricatorUserEmpowerTransaction`), which only the
    /// web makes.
    Empower(bool),
    /// `user.rename` (`PhabricatorUserUsernameTransaction`), which only the
    /// web makes: the new username.
    Rename(String),
    /// `core:customfield` of a builtin field of the profile form
    /// (`user:realname`, `user:title`, `user:icon`, `user:blurb`): its key
    /// and new value.
    Field(&'static str, String),
}

impl Change {
    fn kind(&self) -> &'static str {
        match self {
            Self::Disabled(_) => "user.disable",
            Self::Approved(_) => "user.approve",
            Self::Empower(_) => "user.admin",
            Self::Rename(_) => "user.rename",
            Self::Field(..) => "core:customfield",
        }
    }

    /// What makes two transactions of one request the same: their type,
    /// and a custom field's key.
    fn identity(&self) -> (&'static str, Option<&'static str>) {
        match self {
            Self::Field(key, _) => (self.kind(), Some(key)),
            _ => (self.kind(), None),
        }
    }
}

/// How an edit is made: by Conduit, or by a web form as the viewer, or
/// as the omnipotent user acting as the viewer (the "Disapprove" flow,
/// `setActor(PhabricatorUser::getOmnipotentUser())->setActingAsPHID()`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Source {
    Conduit,
    Web,
    /// The web, with the omnipotent user as the actor: no capability
    /// check, the viewer as the author.
    WebOmnipotent,
}

impl Source {
    fn content_source(self) -> &'static str {
        match self {
            Self::Conduit => CONDUIT_SOURCE,
            Self::Web | Self::WebOmnipotent => WEB_SOURCE,
        }
    }
}

/// The edited user, as `PhabricatorPeopleQuery` loads it.
#[derive(Debug, Clone)]
pub(crate) struct EditedUser {
    id: i64,
    phid: String,
    user_name: String,
    real_name: String,
    is_disabled: bool,
    is_approved: bool,
    is_admin: bool,
    is_system_agent: bool,
    is_mailing_list: bool,
    has_certificate: bool,
    has_secret: bool,
}

/// How `newObjectFromIdentifier()` finds the user.
pub(crate) enum Identifier<'a> {
    Id(i64),
    Phid(&'a str),
    /// A username, lowercased; MySQL compares them without case.
    Username(&'a str),
}

/// Loads a user by ID, PHID or username. Users are public: anyone can see
/// them.
pub(crate) async fn load_user(
    database: &Database,
    identifier: Identifier<'_>,
) -> Result<Option<EditedUser>, MethodError> {
    let (column, value) = match identifier {
        Identifier::Id(id) => ("id", id.to_string()),
        Identifier::Phid(phid) => ("phid", phid.to_owned()),
        Identifier::Username(name) => ("userName", name.to_owned()),
    };
    let sql = format!(
        "SELECT id, phid, userName, realName, isDisabled, isApproved, isAdmin, isSystemAgent, \
         isMailingList, conduitCertificate, accountSecret FROM {} WHERE {column} = ?",
        database.table("user", "user")
    );
    let row = phab_db::sqlx::query(&sql)
        .bind(value)
        .fetch_optional(database.pool())
        .await?;
    let Some(row) = row else {
        return Ok(None);
    };
    Ok(Some(EditedUser {
        id: rows::int(&row, "id")?,
        phid: rows::text(&row, "phid")?,
        user_name: rows::text(&row, "userName")?,
        real_name: rows::text(&row, "realName")?,
        is_disabled: rows::flag(&row, "isDisabled")?,
        is_approved: rows::flag(&row, "isApproved")?,
        is_admin: rows::flag(&row, "isAdmin")?,
        is_system_agent: rows::flag(&row, "isSystemAgent")?,
        is_mailing_list: rows::flag(&row, "isMailingList")?,
        has_certificate: !rows::text(&row, "conduitCertificate")?.is_empty(),
        has_secret: !rows::text(&row, "accountSecret")?.is_empty(),
    }))
}

impl EditedUser {
    /// The user's ID.
    pub(crate) fn id(&self) -> i64 {
        self.id
    }

    /// The user's PHID.
    pub(crate) fn phid(&self) -> &str {
        &self.phid
    }

    /// The username.
    pub(crate) fn user_name(&self) -> &str {
        &self.user_name
    }

    /// `getIsDisabled()`.
    pub(crate) fn is_disabled(&self) -> bool {
        self.is_disabled
    }

    /// `getIsApproved()`.
    pub(crate) fn is_approved(&self) -> bool {
        self.is_approved
    }

    /// `getIsAdmin()`.
    pub(crate) fn is_admin(&self) -> bool {
        self.is_admin
    }
}

/// A transaction with an effect.
struct Planned {
    phid: String,
    kind: &'static str,
    /// The custom field's key (`customfield:key`).
    field: Option<&'static str>,
    old: serde_json::Value,
    new: serde_json::Value,
}

/// The planned edit of one user.
pub(crate) struct Plan {
    actor: String,
    user: EditedUser,
    /// The new value of `isDisabled`.
    is_disabled: bool,
    /// The new value of `isAdmin`.
    is_admin: bool,
    /// The new value of `isApproved`.
    is_approved: bool,
    /// The new value of `userName`.
    user_name: String,
    /// The actor's username and real name, which the rename mail names.
    actor_names: (String, String),
    /// `getProductionURI('/')`, which the approval mail links to.
    production_uri: Option<String>,
    /// The new value of `realName`.
    real_name: String,
    /// The profile, when the edit loaded it (`loadUserProfile()`), which
    /// `save()` then saves: whether its row exists, and its new values.
    profile: Option<(bool, profile::UserProfile)>,
    source: Source,
    tokens: Vec<String>,
    transactions: Vec<Planned>,
    group_id: String,
    herald_header: Option<String>,
    /// The mention edges of the new blurb (`expandRemarkupBlockTransactions()`).
    mentions: Option<Box<dyn ObjectMentions>>,
}

impl Plan {
    /// The ID of the edited user.
    pub(crate) fn user_id(&self) -> i64 {
        self.user.id
    }

    /// The PHID of the edited user.
    pub(crate) fn user_phid(&self) -> &str {
        &self.user.phid
    }

    /// The PHIDs of the applied transactions.
    pub(crate) fn transaction_phids(&self) -> Vec<String> {
        self.transactions
            .iter()
            .map(|planned| planned.phid.clone())
            .collect()
    }
}

fn unsupported(what: &'static str) -> MethodError {
    MethodError::Unsupported(what)
}

/// What changes what the edit engine and the editor do in ways not
/// ported: configured custom fields, forms configured in the web UI.
pub(crate) async fn check_environment(request: &ApiRequest<'_>) -> Result<(), MethodError> {
    let context = request.context;
    if context
        .config
        .value("user.custom-field-definitions")
        .is_some_and(php::is_truthy)
    {
        return Err(unsupported("user custom fields"));
    }
    let database = &context.database;
    let sql = format!(
        "SELECT id FROM {} WHERE engineKey = ? LIMIT 1",
        database.table("search", "search_editengineconfiguration")
    );
    if phab_db::sqlx::query(&sql)
        .bind(ENGINE_KEY)
        .fetch_optional(database.pool())
        .await?
        .is_some()
    {
        return Err(unsupported("configured user forms"));
    }
    Ok(())
}

/// `requireApplicationCapability(PeopleDisableUsersCapability)` of the
/// request's viewer.
pub async fn can_disable_users(request: &ApiRequest<'_>) -> Result<bool, MethodError> {
    let context = request.context;
    let applications = phab_policy::ApplicationPolicies::from_config(&context.config);
    let policy = applications.custom_policy(APPLICATION_CLASS, DISABLE_USERS, POLICY_ADMIN);
    let mut subject = PolicySubject::new(
        Some(Phid::new(format!("PHID-APPS-{APPLICATION_CLASS}"))),
        ObjectKind::Other,
    )
    .with_policy(DISABLE_USERS, policy);
    subject.capabilities.push(DISABLE_USERS);
    let facts = loader::load_facts(
        &context.database,
        &context.config,
        &request.viewer,
        &[&subject],
        &NoExtendedObjects,
        request.now,
    )
    .await?;
    Ok(phab_policy::has_capability(
        &request.viewer,
        &subject,
        DISABLE_USERS,
        &facts,
    )?)
}

/// The policy exception of `requireApplicationCapability()` for "Can
/// Disable Users", which the actor lacks: the application's policy is
/// explained, as the actor sees the application. Policies other than the
/// global ones are left to PHP.
fn disable_rejection(request: &ApiRequest<'_>) -> Result<MethodError, MethodError> {
    let config = &request.context.config;
    let applications = phab_policy::ApplicationPolicies::from_config(config);
    let policy = applications.custom_policy(APPLICATION_CLASS, DISABLE_USERS, POLICY_ADMIN);
    let explanation = edit::global_policy_explanation(policy)
        .ok_or_else(|| unsupported("users the actor may not disable"))?;
    Ok(edit::policy_exception(
        config,
        "People",
        (
            "Can Disable Users",
            "You do not have permission to disable or enable users.",
        ),
        &[explanation],
    ))
}

/// The policy exception of `CAN_EDIT` on `user`, which the actor sees but
/// may not edit: the user's edit policy (administrators for bots and
/// mailing lists, no one for others) and its special rule.
fn edit_rejection(request: &ApiRequest<'_>, user: &EditedUser) -> MethodError {
    let policy = if user.is_system_agent || user.is_mailing_list {
        POLICY_ADMIN
    } else {
        POLICY_NOONE
    };
    let explanation = edit::global_policy_explanation(policy).unwrap_or_default();
    edit::policy_exception(
        &request.context.config,
        &user.user_name,
        (
            "Can Edit",
            "You do not have permission to edit this object.",
        ),
        &[explanation, "Only you can edit your information."],
    )
}

/// `CAN_EDIT` on a user: the user themself, or administrators for bots and
/// mailing lists.
fn can_edit(viewer: &Viewer, user: &EditedUser) -> bool {
    let is_self = viewer
        .phid
        .as_ref()
        .is_some_and(|phid| phid.as_str() == user.phid);
    is_self || (viewer.is_admin && (user.is_system_agent || user.is_mailing_list))
}

/// `loadXHeraldRulesHeader()`.
async fn saved_header(database: &Database, phid: &str) -> Result<Option<String>, MethodError> {
    let sql = format!(
        "SELECT header FROM {} WHERE phid = ?",
        database.table("herald", "herald_savedheader")
    );
    Ok(phab_db::sqlx::query(&sql)
        .bind(phid)
        .fetch_optional(database.pool())
        .await?
        .map(|row| rows::text(&row, "header"))
        .transpose()?)
}

/// The validation errors of `validateTransactions()`, in the order of the
/// transaction types (`user.approve` before `user.disable` before
/// `user.admin`). `actor` is the acting user (`getActingAsPHID()`); the
/// omnipotent actor of `Source::WebOmnipotent` passes every capability.
async fn validate(
    request: &ApiRequest<'_>,
    (actor, user): (&str, &EditedUser),
    changes: &[Change],
    source: Source,
) -> Result<Vec<String>, MethodError> {
    let is_omnipotent = source == Source::WebOmnipotent;
    let mut errors = Vec::new();
    for change in changes {
        if let Change::Approved(approved) = *change
            && approved != user.is_approved
            && !request.viewer.is_admin
            && !is_omnipotent
        {
            errors.push("You must be an administrator to approve users.".to_owned());
        }
    }
    for change in changes {
        if let Change::Disabled(disabled) = *change
            && disabled != user.is_disabled
        {
            if !is_omnipotent && !can_disable_users(request).await? {
                // A policy exception, which Conduit answers with its
                // message; the web's dialogs are left to PHP.
                return Err(match source {
                    Source::Conduit => disable_rejection(request)?,
                    _ => unsupported("users the actor may not disable"),
                });
            }
            if actor == user.phid {
                errors.push("You can not enable or disable your own account.".to_owned());
            }
        }
    }
    for change in changes {
        if let Change::Empower(admin) = *change
            && admin != user.is_admin
        {
            if actor == user.phid {
                errors.push(
                    "After a time, your efforts fail. You can not adjust your own status as an \
                     administrator."
                        .to_owned(),
                );
            }
            if !request.viewer.is_admin && !is_omnipotent {
                errors.push("You must be an administrator to create administrators.".to_owned());
            }
        }
    }
    for change in changes {
        if let Change::Rename(new) = change
            && *new != user.user_name
        {
            if !request.viewer.is_admin {
                errors.push("You must be an administrator to rename users.".to_owned());
            }
            if new.is_empty() {
                errors.push("New username is required.".to_owned());
            } else if !phab_auth::register::is_valid_username(new) {
                errors.push(phab_auth::register::VALID_USERNAME.to_owned());
            }
            // Changing the letter case of one's own username is fine.
            let found =
                phab_auth::user::load_users_by_username(&request.context.database, &[new]).await?;
            if found.iter().any(|other| other.phid.as_str() != user.phid) {
                errors.push(format!("Another user already has the username \"{new}\"."));
            }
        }
    }
    Ok(errors)
}

/// Plans the edit of `user` by `changes`, the transactions of one
/// `user.edit` call.
pub(crate) async fn plan(
    request: &ApiRequest<'_>,
    user: EditedUser,
    changes: &[Change],
) -> Result<Plan, MethodError> {
    match plan_from(request, user, changes, Source::Conduit).await? {
        Ok(plan) => Ok(plan),
        Err(errors) => Err(edit::validation_error(&errors)),
    }
}

/// Plans the edit of `user` by `changes` from `source`, or the
/// validation errors which stop it (`PhabricatorApplicationTransactionValidationException`).
pub(crate) async fn plan_from(
    request: &ApiRequest<'_>,
    user: EditedUser,
    changes: &[Change],
    source: Source,
) -> Result<Result<Plan, Vec<String>>, MethodError> {
    let database = &request.context.database;
    let actor = request
        .viewer
        .phid
        .as_ref()
        .map(|phid| phid.as_str().to_owned())
        .ok_or_else(|| unsupported("edits by the omnipotent user"))?;
    // At most one transaction of each type: PHP applies them one after the
    // other.
    for (index, change) in changes.iter().enumerate() {
        if changes[..index]
            .iter()
            .any(|other| other.identity() == change.identity())
        {
            return Err(unsupported("several transactions of one type"));
        }
    }

    let errors = validate(request, (&actor, &user), changes, source).await?;
    if !errors.is_empty() {
        return Ok(Err(errors));
    }

    // applyCapabilityChecks(): without transactions, the edit needs
    // CAN_EDIT; the user transactions need nothing.
    // Custom field transactions need CAN_EDIT too.
    let edits_fields = changes
        .iter()
        .any(|change| matches!(change, Change::Field(..)));
    if (changes.is_empty() || edits_fields) && !can_edit(&request.viewer, &user) {
        return Err(match source {
            Source::Conduit => edit_rejection(request, &user),
            _ => unsupported("edits the actor may not make"),
        });
    }

    // The fields read the profile (`readFieldsFromStorage()`).
    let profile = if edits_fields {
        let phid = Phid::new(user.phid.as_str());
        let exists = profile::profile_exists(database, &phid).await?;
        let values = profile::load_profile(database, &phid).await?;
        Some((exists, values))
    } else {
        None
    };
    let Applied {
        transactions,
        is_disabled,
        is_admin,
        is_approved,
        user_name,
        real_name,
        profile,
    } = apply_changes(&user, changes, profile)?;
    let mut transactions = transactions;
    let origin = (user.phid.as_str(), actor.as_str(), source.content_source());
    let mentions = plan_blurb_mentions(request, origin, &mut transactions).await?;
    // Through Conduit, PHP saves the profile only for a field transaction
    // with an effect, as the parity corpus shows: a title set to what it
    // is leaves the row alone.
    let profile = profile.filter(|_| {
        source != Source::Conduit
            || transactions
                .iter()
                .any(|planned| planned.kind == "core:customfield")
    });
    let sends_mail = transactions
        .iter()
        .any(|planned| matches!(planned.kind, "user.approve" | "user.rename"));
    let production_uri = phab_auth::register::production_uri(&request.context.config, "/");
    if sends_mail && production_uri.is_none() {
        return Err(unsupported("mail with a phabricator.production-uri"));
    }
    let actor_names = match &request.user {
        Some(actor) => (actor.user_name.clone(), actor.real_name.clone()),
        None if !sends_mail => (String::new(), String::new()),
        None => return Err(unsupported("mail of edits without an acting user")),
    };

    if !user.has_certificate || !user.has_secret {
        return Err(unsupported(
            "users without a conduit certificate or account secret",
        ));
    }
    if !is_plain(&user_name) || !is_tokenizable(&real_name) {
        return Err(unsupported(
            "users whose names Rust doesn't tokenize as PHP",
        ));
    }
    let tokens = tokenize(&format!("{user_name} {real_name}"));
    let herald_header = saved_header(database, &user.phid).await?;
    Ok(Ok(Plan {
        actor,
        user,
        is_disabled,
        is_admin,
        is_approved,
        user_name,
        actor_names,
        production_uri,
        real_name,
        profile,
        source,
        tokens,
        transactions,
        group_id: random::random_characters(32),
        herald_header,
        mentions,
    }))
}

/// The mention edges of the new blurb, if the edit changes it
/// (`expandRemarkupBlockTransactions()`): references to revisions and
/// commits, whose `core:edge` transaction follows the edit's; files it
/// would attach are left to PHP.
async fn plan_blurb_mentions(
    request: &ApiRequest<'_>,
    origin: (&str, &str, &str),
    transactions: &mut Vec<Planned>,
) -> Result<Option<Box<dyn ObjectMentions>>, MethodError> {
    let blurb = transactions
        .iter()
        .find(|planned| planned.field == Some("user:blurb"))
        .and_then(|planned| planned.new.as_str().map(str::to_owned));
    let Some(blurb) = blurb.filter(|blurb| !is_plain_blurb(blurb)) else {
        return Ok(None);
    };
    if remarkup::attaches_files(&request.context.config, &blurb) {
        return Err(unsupported("blurbs which attach files"));
    }
    let mentions = remarkup::plan_mentions(request, origin, &[blurb.as_str()]).await?;
    if let Some(mentions) = &mentions {
        transactions.push(Planned {
            phid: Phid::generate(PhidType::TRANSACTION, Some(PhidType::USER)).into_string(),
            kind: "core:edge",
            field: None,
            old: json!([]),
            new: json!(mentions.phids()),
        });
    }
    Ok(mentions)
}

/// The user, profile and transactions after `changes`.
struct Applied {
    transactions: Vec<Planned>,
    is_disabled: bool,
    is_admin: bool,
    is_approved: bool,
    user_name: String,
    real_name: String,
    profile: Option<(bool, profile::UserProfile)>,
}

/// Applies `changes` to `user` and its `profile` (loaded when a field
/// changes), planning a transaction for each which has an effect.
fn apply_changes(
    user: &EditedUser,
    changes: &[Change],
    mut profile: Option<(bool, profile::UserProfile)>,
) -> Result<Applied, MethodError> {
    let mut transactions = Vec::new();
    let mut is_disabled = user.is_disabled;
    let mut is_admin = user.is_admin;
    let mut is_approved = user.is_approved;
    let mut user_name = user.user_name.clone();
    let mut real_name = user.real_name.clone();
    for change in changes {
        if let Change::Field(key, new) = change {
            let Some((_, values)) = profile.as_mut() else {
                continue;
            };
            let slot = match *key {
                "user:realname" => &mut real_name,
                "user:title" => &mut values.title,
                "user:icon" => &mut values.icon,
                "user:blurb" => &mut values.blurb,
                _ => return Err(unsupported("custom fields not ported")),
            };
            if *slot == *new {
                continue;
            }
            transactions.push(Planned {
                phid: Phid::generate(PhidType::TRANSACTION, Some(PhidType::USER)).into_string(),
                kind: change.kind(),
                field: Some(key),
                old: json!(slot.clone()),
                new: json!(new),
            });
            slot.clone_from(new);
            continue;
        }
        let (old, new) = match change {
            Change::Disabled(disabled) => (json!(user.is_disabled), json!(disabled)),
            Change::Approved(approved) => (json!(user.is_approved), json!(approved)),
            Change::Empower(admin) => (json!(user.is_admin), json!(admin)),
            Change::Rename(name) => (json!(user.user_name), json!(name)),
            Change::Field(..) => continue,
        };
        if old == new {
            continue;
        }
        match change {
            Change::Disabled(disabled) => is_disabled = *disabled,
            Change::Empower(admin) => is_admin = *admin,
            Change::Approved(approved) => is_approved = *approved,
            Change::Rename(name) => user_name.clone_from(name),
            Change::Field(..) => {}
        }
        transactions.push(Planned {
            phid: Phid::generate(PhidType::TRANSACTION, Some(PhidType::USER)).into_string(),
            kind: change.kind(),
            field: None,
            old,
            new,
        });
    }
    Ok(Applied {
        transactions,
        is_disabled,
        is_admin,
        is_approved,
        user_name,
        real_name,
        profile,
    })
}

/// The publish task's data (`getWorkerState()`): users publish feed
/// stories but send no mail.
fn worker_data(plan: &Plan) -> String {
    let user = &plan.user.phid;
    let actor = &plan.actor;
    php::json_encode(&json!({
        "objectPHID": user,
        "actorPHID": actor,
        "xactionPHIDs": plan.transaction_phids(),
        "state": {
            "parentMessageID": null,
            "isNewObject": false,
            "heraldEmailPHIDs": [],
            "heraldForcedEmailPHIDs": [],
            "heraldHeader": plan.herald_header,
            "mailToPHIDs": [],
            "mailCCPHIDs": [],
            "feedNotifyPHIDs": [],
            "feedRelatedPHIDs": [user, actor],
            "feedShouldPublish": true,
            "mailShouldSend": false,
            "mustEncrypt": [],
            "mailStamps": [],
            "mailUnexpandablePHIDs": [],
            "mailMutedPHIDs": [],
            "webhookMap": [],
            "silent": null,
            "sendHistory": false,
            "excludeMailRecipientPHIDs": [],
            "custom": [],
            "custom.encoding": [],
        },
    }))
}

/// Writes the planned edit in one transaction, in PHP's order.
pub(crate) async fn write(request: &ApiRequest<'_>, plan: &Plan) -> Result<(), MethodError> {
    let database = &request.context.database;
    let now = request.now;
    let mut transaction = database.pool().begin().await?;
    let connection = &mut *transaction;
    let user = &plan.user;

    // PhabricatorUser::save(): Lisk saves every column; only these change.
    phab_db::sqlx::query(&format!(
        "UPDATE {} SET userName = ?, realName = ?, isDisabled = ?, isAdmin = ?, \
         isApproved = ?, dateModified = ? WHERE id = ?",
        database.table("user", "user")
    ))
    .bind(&plan.user_name)
    .bind(&plan.real_name)
    .bind(plan.is_disabled)
    .bind(plan.is_admin)
    .bind(plan.is_approved)
    .bind(now)
    .bind(user.id)
    .execute(&mut *connection)
    .await?;
    write_profile(connection, database, plan, now).await?;
    let name_tokens = database.table("user", "user_nametoken");
    phab_db::sqlx::query(&format!("DELETE FROM {name_tokens} WHERE userID = ?"))
        .bind(user.id)
        .execute(&mut *connection)
        .await?;
    if !plan.tokens.is_empty() {
        let sql = format!(
            "INSERT INTO {name_tokens} (userID, token) VALUES {}",
            vec!["(?, ?)"; plan.tokens.len()].join(", ")
        );
        let mut query = phab_db::sqlx::query(&sql);
        for token in &plan.tokens {
            query = query.bind(user.id).bind(token.as_str());
        }
        query.execute(&mut *connection).await?;
    }
    let index_data = php::json_encode(&json!({
        "documentPHID": user.phid,
        "parameters": [],
        "strict": false,
    }));
    let index_task = worker::Task {
        class: "PhabricatorSearchWorker",
        data: &index_data,
        priority: PRIORITY_INDEX,
        object_phid: Some(&user.phid),
    };
    worker::schedule_task(connection, database, index_task, now).await?;

    write_transactions(connection, database, plan, now).await?;
    if let Some(mentions) = &plan.mentions {
        mentions
            .write_edges(request, &user.phid, &mut *connection)
            .await?;
    }

    // applyExternalEffects(), in the transactions' order.
    for planned in &plan.transactions {
        match planned.kind {
            "user.approve" => approval_mail(connection, database, plan, now).await?,
            "user.rename" => rename_effects(connection, request, plan, planned).await?,
            _ => {}
        }
    }

    let data = worker_data(plan);
    let publish_task = worker::Task {
        class: "PhabricatorApplicationTransactionPublishWorker",
        data: &data,
        priority: worker::PRIORITY_ALERTS,
        object_phid: Some(&user.phid),
    };
    worker::schedule_task(connection, database, publish_task, now).await?;
    transaction.commit().await?;
    if let Some(mentions) = &plan.mentions {
        let mut connection = database.pool().acquire().await?;
        let origin = remarkup::MentionOrigin {
            object: &user.phid,
            actor: &plan.actor,
            content_source: plan.source.content_source(),
            group_id: &plan.group_id,
        };
        mentions
            .write_inverse_edits(request, origin, &mut connection)
            .await?;
        mentions.queue_publishing(request, &mut connection).await?;
    }
    Ok(())
}

/// Saves the profile, when the edit loaded it.
async fn write_profile(
    connection: &mut phab_db::sqlx::MySqlConnection,
    database: &Database,
    plan: &Plan,
    now: i64,
) -> Result<(), MethodError> {
    let user = &plan.user;
    let Some((exists, values)) = &plan.profile else {
        return Ok(());
    };
    let profiles = database.table("user", "user_profile");
    let query = if *exists {
        format!(
            "UPDATE {profiles} SET title = ?, blurb = ?, icon = ?, dateModified = ? \
             WHERE userPHID = ?"
        )
    } else {
        format!(
            "INSERT INTO {profiles} (title, blurb, icon, dateModified, userPHID, \
               profileImagePHID, dateCreated) VALUES (?, ?, ?, ?, ?, NULL, ?)"
        )
    };
    let mut query = phab_db::sqlx::query(&query)
        .bind(&values.title)
        .bind(&values.blurb)
        .bind(&values.icon)
        .bind(now)
        .bind(&user.phid);
    if !*exists {
        query = query.bind(now);
    }
    query.execute(&mut *connection).await?;
    Ok(())
}

/// Inserts the planned transactions.
async fn write_transactions(
    connection: &mut phab_db::sqlx::MySqlConnection,
    database: &Database,
    plan: &Plan,
    now: i64,
) -> Result<(), MethodError> {
    let user = &plan.user;
    let table = database.table("user", "user_transaction");
    for planned in &plan.transactions {
        let mut metadata = serde_json::Map::new();
        if let Some(key) = planned.field {
            metadata.insert("customfield:key".to_owned(), json!(key));
        }
        if planned.kind == "core:edge" {
            metadata.insert(
                "edge:type".to_owned(),
                json!(phab_db::edges::OBJECT_MENTIONS_OBJECT),
            );
        }
        metadata.insert("core.groupID".to_owned(), json!(plan.group_id));
        let metadata = php::json_encode(&serde_json::Value::Object(metadata));
        let (old, new) = (
            php::json_encode(&planned.old),
            php::json_encode(&planned.new),
        );
        let row = TransactionRow {
            phid: &planned.phid,
            author: &plan.actor,
            object: &user.phid,
            kind: planned.kind,
            old: &old,
            new: &new,
            metadata: &metadata,
            content_source: plan.source.content_source(),
        };
        // The omnipotent actor's transactions are editable by no one.
        let edit_policy = match plan.source {
            Source::WebOmnipotent => "no-one",
            _ => plan.actor.as_str(),
        };
        db_editor::insert_transaction_as(connection, &table, row, edit_policy, now).await?;
    }

    Ok(())
}

/// `PhabricatorUserApproveTransaction::applyExternalEffects()`: the mail
/// to the user, copied to the actor, whatever the new value.
async fn approval_mail(
    connection: &mut phab_db::sqlx::MySqlConnection,
    database: &Database,
    plan: &Plan,
    now: i64,
) -> Result<(), MethodError> {
    let username = &plan.user_name;
    let actor_username = &plan.actor_names.0;
    let title = format!("{SERVER_NAME} Account \"{username}\" Approved");
    let body = format!(
        "Your {SERVER_NAME} account ({username}) has been approved by {actor_username}. You \
         can login here:\n\n  {}\n\n",
        plan.production_uri.as_deref().unwrap_or_default()
    );
    let setters = [
        Setter::To(vec![Phid::new(plan.user.phid.as_str())]),
        Setter::Cc(vec![Phid::new(plan.actor.as_str())]),
        Setter::Subject(format!("[{SERVER_NAME}] {title}")),
        Setter::Force(true),
        Setter::Body(body),
    ];
    mail::queue(connection, database, &setters, now)
        .await
        .map_err(MethodError::internal)
}

/// A blurb whose remarkup can't reference objects, files or people: no
/// digits (monograms like `D1`, `F1`), no `@`, `#`, `{`, `[` or `<`.
fn is_plain_blurb(blurb: &str) -> bool {
    blurb
        .chars()
        .all(|c| c.is_ascii_alphabetic() || " \t\r\n.,;:!?'\"()*_-".contains(c))
}

/// `PhabricatorAuthSSHKeyQuery::AUTHSTRUCT_CACHEKEY`.
const SSH_AUTHSTRUCT_KEY: &str = "ssh.authstruct";

/// `PhabricatorUserUsernameTransaction::applyExternalEffects()`: the SSH
/// key cache dirtied (`deleteSSHKeyCache()`, the mutable cache's
/// `cache_general` row), then the mail of `PhabricatorPeopleUsernameMailEngine`.
async fn rename_effects(
    connection: &mut phab_db::sqlx::MySqlConnection,
    request: &ApiRequest<'_>,
    plan: &Plan,
    planned: &Planned,
) -> Result<(), MethodError> {
    let database = &request.context.database;
    let namespace = match request.context.config.value("phabricator.cache-namespace") {
        None => "phabricator".to_owned(),
        Some(serde_json::Value::String(namespace)) if !namespace.is_empty() => namespace.clone(),
        Some(_) => return Err(unsupported("an unusual cache namespace")),
    };
    let key = format!("{namespace}:{SSH_AUTHSTRUCT_KEY}");
    phab_db::sqlx::query(&format!(
        "DELETE FROM {} WHERE cacheKeyHash IN (?)",
        database.table("cache", "cache_general")
    ))
    .bind(phab_core::hash::digest_for_index(key.as_bytes()))
    .execute(&mut *connection)
    .await?;
    let (sender, sender_real_name) = &plan.actor_names;
    let old = planned.old.as_str().unwrap_or_default();
    let new = planned.new.as_str().unwrap_or_default();
    let body = format!(
        "{sender} ({sender_real_name}) has changed your {SERVER_NAME} username.\n\n  Old \
         Username: {old}\n  New Username: {new}\n"
    );
    let setters = [
        Setter::Subject(format!("[{SERVER_NAME}] Username Changed")),
        Setter::Body(body),
        Setter::To(vec![Phid::new(plan.user.phid.as_str())]),
        Setter::Force(true),
    ];
    mail::queue(connection, database, &setters, request.now)
        .await
        .map_err(MethodError::internal)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn user(phid: &str, bot: bool) -> EditedUser {
        EditedUser {
            id: 1,
            phid: phid.to_owned(),
            user_name: "bob".to_owned(),
            real_name: "Bob".to_owned(),
            is_disabled: false,
            is_approved: true,
            is_admin: false,
            is_system_agent: bot,
            is_mailing_list: false,
            has_certificate: true,
            has_secret: true,
        }
    }

    #[test]
    fn tokenizes_names_like_php() {
        assert_eq!(
            tokenize("bob.smith Bob (Smith) bob"),
            vec!["bob.smith", "bob", "smith"]
        );
        assert_eq!(tokenize("x-y "), vec!["x", "y"]);
    }

    #[test]
    fn users_edit_themselves_and_admins_edit_bots() {
        let bob = Viewer::user(Phid::new("PHID-USER-bob"), false);
        let admin = Viewer::user(Phid::new("PHID-USER-admin"), true);
        assert!(can_edit(&bob, &user("PHID-USER-bob", false)));
        assert!(!can_edit(&admin, &user("PHID-USER-bob", false)));
        assert!(can_edit(&admin, &user("PHID-USER-bot", true)));
        assert!(!can_edit(&bob, &user("PHID-USER-bot", true)));
    }
}
