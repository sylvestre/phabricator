//! The list panels: email addresses, authentication factors, SSH public
//! keys, Conduit API tokens, sessions, temporary tokens and activity logs. The actions of the address list are
//! [`super::emails`]; those of tokens and sessions have their own routes
//! ([`super::tokens`], [`super::sessions`]). Factor actions and other
//! posts are PHP's.

use axum::response::Response;
use phab_app_people::profile::relative_time;
use phab_app_settings::account;
use phab_db::{DbError, rows};

use super::{Content, PanelRequest};
use crate::error::PageError;
use crate::state::WebState;
use crate::style::Style;
use crate::time;

/// `phabricator_date()`, in UTC like every date of the Rust pages.
fn date(epoch: i64) -> String {
    time::format_utc(epoch)[..10].to_owned()
}

/// Hands the request to PHP when it asks for one of the panel's actions.
fn require_list<S: WebState>(
    panel: &PanelRequest<'_, S>,
    actions: &[&'static str],
) -> Result<(), PageError> {
    // A workflow request posts only its own parameters: the list.
    if panel.request.is_post() && !super::is_bare_workflow(&panel.request) {
        return Err(PageError::Fallback("an action of a settings panel"));
    }
    if actions.iter().any(|action| panel.request.exists(action)) {
        return Err(PageError::Fallback("an action of a settings panel"));
    }
    Ok(())
}

/// An address of the list.
pub(crate) struct EmailView {
    pub(super) address: String,
    pub(super) id: i64,
    pub(super) is_verified: bool,
    pub(super) is_primary: bool,
}

/// `PhabricatorEmailAddressesSettingsPanel`.
pub(crate) struct EmailsView {
    pub(super) action: String,
    pub(super) editable: bool,
    pub(super) addresses: Vec<EmailView>,
}

pub(super) async fn email_addresses<S: WebState>(
    panel: PanelRequest<'_, S>,
) -> Result<Response, PageError> {
    let panel = match super::emails::dispatch(panel).await? {
        Ok(response) => return Ok(response),
        Err(panel) => panel,
    };
    // What is left is PHP's list, whatever the query string.
    require_list(&panel, &[])?;
    let addresses =
        account::email_addresses(panel.state.database(), &panel.viewer.user.phid).await?;
    let view = EmailsView {
        action: panel.uri(),
        editable: panel.state.config().truthy("account.editable"),
        addresses: addresses
            .into_iter()
            .map(|address| EmailView {
                address: address.address,
                id: address.id,
                is_verified: address.is_verified,
                is_primary: address.is_primary,
            })
            .collect(),
    };
    panel
        .render(Content {
            emails: Some(view),
            ..Content::default()
        })
        .await
}

/// A factor of the list.
pub(crate) struct FactorView {
    pub(super) id: i64,
    pub(super) name: String,
    pub(super) status: &'static str,
    pub(super) status_icon: &'static str,
    pub(super) provider: String,
    pub(super) details: String,
    pub(super) created: String,
    pub(super) highlighted: bool,
}

/// `PhabricatorMultiFactorSettingsPanel`.
pub(crate) struct FactorsView {
    pub(super) action: String,
    pub(super) can_add: bool,
    pub(super) factors: Vec<FactorView>,
}

pub(super) async fn factors<S: WebState>(
    panel: PanelRequest<'_, S>,
) -> Result<Response, PageError> {
    require_list(&panel, &["new", "providerPHID", "edit", "delete"])?;
    let (factors, can_add) =
        account::factors(panel.state.database(), &panel.viewer.user.phid).await?;
    let highlight = panel
        .request
        .str("id")
        .map(phab_app_settings::preferences::int_cast_str);
    let view = FactorsView {
        action: panel.uri(),
        can_add,
        factors: factors
            .into_iter()
            .map(|factor| FactorView {
                highlighted: highlight == Some(factor.id),
                id: factor.id,
                name: factor.name,
                status: factor.status.name(),
                status_icon: match factor.status {
                    account::ProviderStatus::Active => "fa-check green",
                    account::ProviderStatus::Deprecated => "fa-ban indigo",
                    account::ProviderStatus::Disabled => "fa-times grey",
                    account::ProviderStatus::Unknown => "fa-question",
                },
                provider: factor.provider_name,
                details: factor.details,
                created: time::format_utc(factor.created),
            })
            .collect(),
    };
    panel
        .render(Content {
            factors: Some(view),
            ..Content::default()
        })
        .await
}

/// A token of the list.
pub(crate) struct TokenView {
    pub(super) id: i64,
    pub(super) name: String,
    pub(super) type_name: String,
    pub(super) created: String,
    pub(super) expires: String,
    pub(super) created_epoch: i64,
    pub(super) expires_epoch: Option<i64>,
}

/// `PhabricatorConduitTokensSettingsPanel`.
pub(crate) struct TokensView {
    pub(super) user_phid: String,
    pub(super) tokens: Vec<TokenView>,
}

pub(super) async fn conduit_tokens<S: WebState>(
    panel: PanelRequest<'_, S>,
) -> Result<Response, PageError> {
    require_list(&panel, &[])?;
    let tokens =
        account::conduit_tokens(panel.state.database(), &panel.user.phid, panel.state.now())
            .await?;
    let view = TokensView {
        user_phid: panel.user.phid.as_str().to_owned(),
        tokens: tokens
            .into_iter()
            .map(|token| TokenView {
                id: token.id,
                name: token.name,
                type_name: token.type_name,
                created: time::format_utc(token.created),
                expires: token
                    .expires
                    .map_or_else(|| "Never".to_owned(), time::format_utc),
                created_epoch: token.created,
                expires_epoch: token.expires,
            })
            .collect(),
    };
    panel
        .render(Content {
            tokens: Some(view),
            ..Content::default()
        })
        .await
}

/// A session of the list.
pub(crate) struct SessionView {
    pub(super) id: i64,
    pub(super) key_prefix: String,
    pub(super) session_type: String,
    pub(super) high_security: Option<String>,
    pub(super) created: String,
    pub(super) expires: String,
    pub(super) created_epoch: i64,
    pub(super) expires_epoch: i64,
    pub(super) is_current: bool,
}

/// `PhabricatorSessionsSettingsPanel`.
pub(crate) struct SessionsView {
    pub(super) user_name: String,
    pub(super) in_high_security: bool,
    pub(super) sessions: Vec<SessionView>,
}

pub(super) async fn sessions<S: WebState>(
    panel: PanelRequest<'_, S>,
) -> Result<Response, PageError> {
    require_list(&panel, &[])?;
    let database = panel.state.database();
    let user = &panel.viewer.user.phid;
    let now = panel.state.now();
    let sessions = account::sessions(database, user).await?;
    let view = SessionsView {
        user_name: panel.viewer.user.user_name.clone(),
        in_high_security: panel
            .viewer
            .session
            .high_security_until
            .is_some_and(|until| until > now),
        sessions: sessions
            .into_iter()
            .map(|session| SessionView {
                is_current: session.id == panel.viewer.session.id,
                id: session.id,
                key_prefix: session.key_prefix,
                session_type: session.session_type,
                high_security: session
                    .high_security_until
                    .map(|until| until - now)
                    .filter(|remaining| *remaining > 0)
                    .map(|remaining| relative_time(remaining, 1)),
                created: time::format_utc(session.start),
                expires: date(session.expires),
                created_epoch: session.start,
                expires_epoch: session.expires,
            })
            .collect(),
    };
    panel
        .render(Content {
            sessions: Some(view),
            ..Content::default()
        })
        .await
}

/// A temporary token of the list.
pub(crate) struct TemporaryTokenView {
    pub(super) id: i64,
    /// `getTokenReadableTypeName()`.
    pub(super) type_name: String,
    /// `tokenExpires`, when it hasn't passed (`>= time()`).
    pub(super) expires: Option<i64>,
    /// `isRevocable()`.
    pub(super) is_revocable: bool,
}

/// `PhabricatorTokensSettingsPanel`.
pub(crate) struct TemporaryTokensView {
    pub(super) tokens: Vec<TemporaryTokenView>,
}

/// `getTokenReadableTypeName()` of the `PhabricatorAuthTemporaryTokenType`
/// classes; the type itself for the others.
fn temporary_token_type_name(kind: &str) -> String {
    match kind {
        "login:onetime" => "One-Time Login Token",
        "login:password" => "Password Reset Token",
        "mfa.sync" => "MFA Sync Token",
        other => other,
    }
    .to_owned()
}

/// `PhabricatorTokensSettingsPanel`: the viewer's temporary tokens
/// (`withTokenResources(viewer)`, newest first), in the Phabricator style
/// only; the modern style has no page for them.
pub(super) async fn temporary_tokens<S: WebState>(
    panel: PanelRequest<'_, S>,
) -> Result<Response, PageError> {
    require_list(&panel, &[])?;
    if panel.style != Style::Phabricator {
        return Err(PageError::Fallback("the temporary tokens panel"));
    }
    let database = panel.state.database();
    let sql = format!(
        "SELECT id, tokenType, tokenExpires FROM {} WHERE tokenResource = ? ORDER BY id DESC",
        database.table("auth", "auth_temporarytoken")
    );
    let now = panel.state.now();
    let mut tokens = Vec::new();
    for row in phab_db::sqlx::query(&sql)
        .bind(panel.viewer.user.phid.as_str())
        .fetch_all(database.pool())
        .await
        .map_err(DbError::from)?
    {
        let kind = rows::text(&row, "tokenType")?;
        let expires = rows::int(&row, "tokenExpires")?;
        let is_live = expires >= now;
        tokens.push(TemporaryTokenView {
            id: rows::int(&row, "id")?,
            type_name: temporary_token_type_name(&kind),
            expires: is_live.then_some(expires),
            is_revocable: is_live && super::auth_actions::REVOCABLE_TYPES.contains(&kind.as_str()),
        });
    }
    panel
        .render(Content {
            temporary_tokens: Some(TemporaryTokensView { tokens }),
            ..Content::default()
        })
        .await
}

/// An SSH public key of the list.
pub(crate) struct SshKeyView {
    pub(super) id: i64,
    pub(super) name: String,
    pub(super) comment: String,
    pub(super) key_type: String,
    pub(super) created: i64,
}

/// `PhabricatorSSHKeysSettingsPanel`.
pub(crate) struct SshKeysView {
    pub(super) user_phid: String,
    pub(super) keys: Vec<SshKeyView>,
}

/// `PhabricatorSSHKeysSettingsPanel`: the user's active SSH public keys
/// (`PhabricatorAuthSSHKeyQuery`, newest first), in the Phabricator style
/// only; uploading and generating keys are PHP's. "Generate Keypair" is
/// disabled when PHP's host has no `ssh-keygen`
/// (`assertCanGenerateKeypair()`), which Rust can't see: PHP's image
/// installs no OpenSSH, and neither does Rust's; a host of Rust's with
/// `ssh-keygen` hands the panel to PHP.
pub(super) async fn ssh_keys<S: WebState>(
    panel: PanelRequest<'_, S>,
) -> Result<Response, PageError> {
    require_list(&panel, &[])?;
    if panel.style != Style::Phabricator {
        return Err(PageError::Fallback("the SSH keys panel"));
    }
    if crate::diffusion::manage::resolve_binary(panel.state.config(), "ssh-keygen").is_some() {
        return Err(PageError::Fallback("a binary PHP's host may lack"));
    }
    let database = panel.state.database();
    let sql = format!(
        "SELECT id, name, keyComment, keyType, dateCreated FROM {} \
         WHERE objectPHID = ? AND isActive = 1 ORDER BY id DESC",
        database.table("auth", "auth_sshkey")
    );
    let mut keys = Vec::new();
    for row in phab_db::sqlx::query(&sql)
        .bind(panel.user.phid.as_str())
        .fetch_all(database.pool())
        .await
        .map_err(DbError::from)?
    {
        keys.push(SshKeyView {
            id: rows::int(&row, "id")?,
            name: rows::text(&row, "name")?,
            comment: rows::opt_text(&row, "keyComment")?.unwrap_or_default(),
            key_type: rows::text(&row, "keyType")?,
            created: rows::int(&row, "dateCreated")?,
        });
    }
    let user_phid = panel.user.phid.as_str().to_owned();
    panel
        .render(Content {
            ssh_keys: Some(SshKeysView { user_phid, keys }),
            ..Content::default()
        })
        .await
}

/// `PhabricatorActivitySettingsPanel`: the viewer's activity logs, in
/// either style.
pub(super) async fn activity<S: WebState>(
    panel: PanelRequest<'_, S>,
) -> Result<Response, PageError> {
    require_list(&panel, &[])?;
    let logs = crate::people_logs::RelatedLogs::load(panel.state, panel.viewer).await?;
    if panel.style != Style::Phabricator {
        let rows = logs.modern_rows(panel.state, panel.viewer).await?;
        return panel
            .render(Content {
                activity_rows: Some(rows),
                ..Content::default()
            })
            .await;
    }
    panel
        .render(Content {
            activity: Some(logs),
            ..Content::default()
        })
        .await
}
