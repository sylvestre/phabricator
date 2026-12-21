//! The implicit `core:file` transaction (`newFileTransaction()`): the files
//! the new remarkup references or embeds, which the revision then
//! references (`PhabricatorFileAttachment::MODE_REFERENCE`), or has
//! attached when the comment's metadata lists them (`attachedFilePHIDs`),
//! and the explicit attachment of the "Referenced Files" curtain
//! (`PhabricatorFileUICurtainAttachController`). The values and rows are
//! `phab_conduit::files`'.

use phab_conduit::files::{self as shared, FileEdit, RemarkupChange};
use phab_conduit::{ApiRequest, MethodError};
use serde_json::Value;

use super::Plan;

pub use phab_conduit::files::{FileFinder, FilesFuture};

/// The planned transaction: its PHID and values.
pub(super) struct Planned {
    pub(super) phid: String,
    pub(super) edit: FileEdit,
}

/// The files the texts reference, against the revision's attachments
/// (none when it is new). The editor expands the remarkup before it
/// generates the old values (`adjustTransactionValues()`): the texts'
/// remarkup changes have no old value, so a file the old text referenced
/// too counts, unless the revision has it.
pub(super) async fn plan(
    request: &ApiRequest<'_>,
    finder: Option<FileFinder>,
    (revision_phid, is_new): (&str, bool),
    texts: &[&str],
    attached: &[String],
) -> Result<Option<Planned>, MethodError> {
    let changes: Vec<RemarkupChange<'_>> = texts
        .iter()
        .map(|new| RemarkupChange { old: None, new })
        .collect();
    let object = (!is_new).then_some(revision_phid);
    let edit = shared::plan_with(request, finder, object, &changes, attached).await?;
    Ok(edit.map(|edit| Planned {
        phid: super::transaction_phid(),
        edit,
    }))
}

/// The transaction of `PhabricatorFileUICurtainAttachController` and
/// `PhabricatorFileDetachController`: `file` in `mode` (attach or
/// detach), against the revision's attachments, if it has an effect.
pub(super) async fn plan_explicit(
    request: &ApiRequest<'_>,
    revision_phid: &str,
    (file, mode): (&str, &str),
) -> Result<Option<Planned>, MethodError> {
    let existing = shared::attachments(&request.context.database, revision_phid).await?;
    let wanted = [(file.to_owned(), mode.to_owned())];
    let (old, new) = shared::internal_values(&existing, &wanted);
    if old.is_empty() && new.is_empty() {
        return Ok(None);
    }
    Ok(Some(Planned {
        phid: super::transaction_phid(),
        edit: FileEdit {
            old,
            new,
            implicit: false,
        },
    }))
}

/// The transaction and the attachments.
pub(super) async fn write(
    request: &ApiRequest<'_>,
    plan: &Plan,
    planned: &Planned,
    connection: &mut phab_db::sqlx::MySqlConnection,
) -> Result<(), MethodError> {
    let old = phab_core::php::json_encode(&planned.edit.old_value());
    let new = phab_core::php::json_encode(&planned.edit.new_value());
    let metadata = super::group_metadata(plan, Value::Object(planned.edit.metadata()));
    let row = (planned.phid.as_str(), "core:file", &*old, &*new, &*metadata);
    super::insert_transaction(request, plan, connection, row).await?;
    if plan.capture.is_some() {
        return Ok(());
    }
    let database = &request.context.database;
    let object = plan.revision.phid.as_str();
    planned
        .edit
        .write(connection, database, (object, &plan.actor), request.now)
        .await
}
