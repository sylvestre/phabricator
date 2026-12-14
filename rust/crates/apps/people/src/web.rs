//! The edits of the People administration dialogs
//! (`PhabricatorPeopleDisableController`,
//! `PhabricatorPeopleEmpowerController`, `PhabricatorPeopleApproveController`,
//! `PhabricatorPeopleRenameController`), through [`crate::editor`] with a
//! web content source.
//!
//! An edit is planned first ([`plan()`]): the checks of the editor and its
//! validation errors, which the dialogs show. Nothing is written until
//! [`write()`], so the caller can still leave the request to PHP between
//! the two (a multi-factor prompt).

use phab_conduit::{ApiRequest, MethodError};
use phab_db::Database;

use crate::editor::{self, Change, Identifier, Source};

/// A user as the dialogs need them.
#[derive(Debug, Clone)]
pub struct User(editor::EditedUser);

impl User {
    /// The ID.
    pub fn id(&self) -> i64 {
        self.0.id()
    }

    /// The PHID.
    pub fn phid(&self) -> &str {
        self.0.phid()
    }

    /// The username.
    pub fn user_name(&self) -> &str {
        self.0.user_name()
    }

    /// `getIsDisabled()`.
    pub fn is_disabled(&self) -> bool {
        self.0.is_disabled()
    }

    /// `getIsApproved()`.
    pub fn is_approved(&self) -> bool {
        self.0.is_approved()
    }

    /// `getIsAdmin()`.
    pub fn is_admin(&self) -> bool {
        self.0.is_admin()
    }
}

/// `PhabricatorPeopleQuery::withIDs()`: users are visible to everyone.
pub async fn load(database: &Database, id: i64) -> Result<Option<User>, MethodError> {
    Ok(editor::load_user(database, Identifier::Id(id))
        .await?
        .map(User))
}

/// The edit of one dialog.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Edit {
    /// "Disable User" / "Enable User": `user.disable` by the viewer.
    Disable(bool),
    /// "Disapprove": `user.disable` by the omnipotent user, acting as the
    /// viewer, which bypasses "Can Disable Users".
    Disapprove,
    /// "Make Administrator" / "Remove Administrator": `user.admin`.
    Empower(bool),
    /// "Approve Account": `user.approve`, which mails the user.
    Approve,
    /// "Rename User": `user.rename`, which mails the user.
    Rename(String),
    /// "Save Profile": the builtin fields' keys and new values, in the
    /// form's order.
    Profile(Vec<(&'static str, String)>),
}

/// A planned edit, to [`write()`].
pub struct Plan(editor::Plan);

/// Plans `edit` of `user` as the request's viewer: the plan, or the
/// validation errors PHP's dialog shows. What the editor doesn't port is
/// [`MethodError::Unsupported`].
pub async fn plan(
    request: &ApiRequest<'_>,
    user: User,
    edit: Edit,
) -> Result<Result<Plan, Vec<String>>, MethodError> {
    editor::check_environment(request).await?;
    let (changes, source) = match edit {
        Edit::Disable(disabled) => (vec![Change::Disabled(disabled)], Source::Web),
        Edit::Disapprove => (vec![Change::Disabled(true)], Source::WebOmnipotent),
        Edit::Empower(admin) => (vec![Change::Empower(admin)], Source::Web),
        Edit::Approve => (vec![Change::Approved(true)], Source::Web),
        Edit::Rename(name) => (vec![Change::Rename(name)], Source::Web),
        Edit::Profile(fields) => (
            fields
                .into_iter()
                .map(|(key, value)| Change::Field(key, value))
                .collect(),
            Source::Web,
        ),
    };
    Ok(editor::plan_from(request, user.0, &changes, source)
        .await?
        .map(Plan))
}

/// Writes a planned edit.
pub async fn write(request: &ApiRequest<'_>, plan: &Plan) -> Result<(), MethodError> {
    editor::write(request, &plan.0).await
}
