//! `PhabricatorSubscriptionsMuteController`: the viewer mutes or unmutes a
//! revision with a `core:edge` transaction of `PhabricatorMutedByEdgeType`
//! (`'+'` or `'-'` the viewer), through `DifferentialTransactionEditor`
//! with a web content source, `setContinueOnNoEffect(true)` and
//! `setContinueOnMissingFields(true)`.
//!
//! The transaction needs no capability beyond seeing the revision
//! (`getLegacyRequiredEdgeCapabilities()`), is hidden
//! (`shouldHide()`), and writes the edge with its inverse
//! (`PhabricatorMutedEdgeType`) but no inverse transaction: those of users
//! are never recorded (`applyInverseEdgeTransactions()`). Otherwise the
//! edit is an ordinary one: Herald runs, the revision is saved, and the
//! publish task decides on mail and feed as PHP's does, with the muted
//! users read after the edge is written (`mailMutedPHIDs`).

use phab_conduit::{ApiRequest, MethodError};
use phab_db::edges;
use serde_json::Value;

use super::{Action, Editor, Facts, Link, Source, Wanted};

/// Mutes the revision `objectIdentifier` of `request` for its user
/// (`mute`), or unmutes it. [`MethodError::Unsupported`] comes before
/// anything is written, for what the editor leaves to PHP and for edits
/// without effect.
///
/// # Errors
///
/// [`MethodError::Unsupported`] for what is left to PHP, the database's
/// otherwise.
pub async fn apply(request: &ApiRequest<'_>, mute: bool) -> Result<(), MethodError> {
    let wanted = Wanted {
        order: vec![Action::Mute],
        mute: Some(mute),
        ..Wanted::default()
    };
    let editor = Editor {
        source: Source::Web {
            remarkup_control: Value::Null,
            continues: false,
        },
        drafts: false,
        acting_as: None,
        commit: None,
        reports_no_effect: false,
        reports_excluded: false,
    };
    let mut plan = super::plan_wanted(request, None, editor, (wanted, false)).await?;
    super::write(request, &mut plan).await
}

/// The edge transaction, as a link without inverse edits; the muted users
/// the publish task reads are those once it is written, the newest edge
/// first.
pub(super) fn plan(
    wanted: &Wanted,
    facts: &mut Facts,
    actor: &str,
) -> Result<Option<Link>, MethodError> {
    let Some(mute) = wanted.mute else {
        return Ok(None);
    };
    let is_muted = facts.muted.iter().any(|phid| phid == actor);
    if mute == is_muted {
        return Err(MethodError::Unsupported(super::NO_EFFECT));
    }
    let (removed, added) = if mute {
        facts.muted.insert(0, actor.to_owned());
        (Vec::new(), vec![actor.to_owned()])
    } else {
        facts.muted.retain(|phid| phid != actor);
        (vec![actor.to_owned()], Vec::new())
    };
    Ok(Some(Link {
        edge_type: edges::MUTED_BY,
        phid: super::transaction_phid(),
        removed,
        added,
        targets: Vec::new(),
        cycle: None,
    }))
}

/// The edge transaction, if planned.
pub(super) async fn write(
    request: &ApiRequest<'_>,
    plan: &super::Plan,
    connection: &mut phab_db::sqlx::MySqlConnection,
) -> Result<(), MethodError> {
    if let Some(link) = &plan.actions.mute {
        super::write_link_transaction(request, plan, link, connection).await?;
    }
    Ok(())
}
