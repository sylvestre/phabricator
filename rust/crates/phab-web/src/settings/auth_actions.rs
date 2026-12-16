//! Two account actions of the settings panels, made as PHP's controllers
//! make them: revoking temporary tokens (`/auth/token/revoke/<id|all>/`,
//! `PhabricatorAuthRevokeTokenController`, from the "Temporary Tokens"
//! panel) and unlinking an external account (`/auth/unlink/<id>/`,
//! `PhabricatorAuthUnlinkController`, from the "External Accounts" panel).
//!
//! Both are security boundaries, ported check for check (see
//! `rust/SECURITY_REVIEW.md`):
//!
//! - a revocation only finds the viewer's own tokens
//!   (`withTokenResources(viewer)`), keeps those which are revocable
//!   (one-time login and password reset links which haven't expired), and
//!   expires them (`revokeToken()`: `tokenExpires` one second in the past)
//!   on a dialog post with a valid CSRF token (`isDialogFormPost()`);
//! - an unlink only finds an account the viewer may edit (their own: its
//!   `CAN_EDIT` policy is no one, with the automatic capability of its
//!   user), refuses permanent links (`shouldAllowAccountUnlink()`) and the
//!   viewer's last account usable for login, then on a dialog post deletes
//!   the account (`delete()`), and on any other request (a `GET`
//!   included, as Mozilla's controller does) asks for a high security
//!   token (`requireHighSecurityToken()`, workflow
//!   `account.unlink(<PHID>)`) and unlinks it (`unlinkAccount()`); both
//!   end the viewer's other sessions (`terminateLoginSessions()`, every
//!   session but the request's).
//!
//! Their dialogs are Rust's in the modern style; viewers in the
//! Phabricator style get PHP's. Left to PHP (`421`), before anything is
//! written: workflow (Ajax) requests, posts with an invalid CSRF token,
//! the high security prompt (factors outside high security), accounts of
//! other users (PHP's policy exception), accounts of providers Rust doesn't
//! know, and read-only installs.

use std::sync::Arc;

use axum::body::Bytes;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, Method, Uri};
use axum::response::Response;
use phab_auth::Outcome;
use phab_auth::provider::{self, ProviderKind};
use phab_core::Phid;
use phab_db::rows;

use super::dialog::{self, Dialog};
use super::panel_uri;
use crate::error::PageError;
use crate::login::request::LoginRequest;
use crate::state::WebState;
use crate::viewer::WebUser;

/// The token types whose tokens may be revoked (`isTokenRevocable()`):
/// `PhabricatorAuthOneTimeLoginTemporaryTokenType` and
/// `PhabricatorAuthPasswordResetTemporaryTokenType`.
pub(super) const REVOCABLE_TYPES: [&str; 2] = ["login:onetime", "login:password"];

/// `PhabricatorAuthApplication`.
const APPLICATION: &str = "PhabricatorAuthApplication";

/// What both actions check first: the application, and workflow requests,
/// whose dialogs PHP draws.
async fn begin<S: WebState>(
    state: &S,
    viewer: &WebUser,
    request: &LoginRequest,
) -> Result<(), PageError> {
    viewer.require_application(state, APPLICATION).await?;
    if request.exists("__ajax__") || request.exists("__wflow__") {
        return Err(PageError::Fallback("a workflow request"));
    }
    Ok(())
}

/// The IDs of the viewer's revocable tokens the route names: one ID, or
/// `all`. Anything else names no token (`withIDs()` finds none).
async fn revocable_tokens<S: WebState>(
    state: &S,
    viewer: &WebUser,
    id: &str,
) -> Result<Vec<(i64, String)>, PageError> {
    let only: Option<i64> = if id == "all" {
        None
    } else if !id.is_empty() && id.len() < 18 && id.bytes().all(|byte| byte.is_ascii_digit()) {
        Some(
            id.parse()
                .map_err(|_| PageError::Fallback("unusual token IDs"))?,
        )
    } else {
        return Ok(Vec::new());
    };
    let database = state.database();
    let sql = format!(
        "SELECT id, tokenType, tokenExpires, properties FROM {} WHERE tokenResource = ?{} \
         ORDER BY id DESC",
        database.table("auth", "auth_temporarytoken"),
        if only.is_some() { " AND id = ?" } else { "" }
    );
    let mut query = phab_db::sqlx::query(&sql).bind(viewer.user.phid.as_str());
    if let Some(id) = only {
        query = query.bind(id);
    }
    let now = state.now();
    let mut ids = Vec::new();
    for row in query
        .fetch_all(database.pool())
        .await
        .map_err(phab_db::DbError::from)?
    {
        // `isRevocable()`: not expired (`tokenExpires < time()`), and of
        // a revocable type.
        let expires = rows::int(&row, "tokenExpires")?;
        let kind = rows::text(&row, "tokenType")?;
        if expires >= now && REVOCABLE_TYPES.contains(&kind.as_str()) {
            // Lisk saves the properties as it decoded them: `{}` becomes
            // `[]`.
            let properties = phab_core::php::json_encode(&phab_core::php::round_trip(&rows::json(
                &row,
                "properties",
            )?));
            ids.push((rows::int(&row, "id")?, properties));
        }
    }
    Ok(ids)
}

/// `GET|POST /auth/token/revoke/<id|all>/`.
pub(crate) async fn revoke_token<S: WebState>(
    State(state): State<Arc<S>>,
    viewer: WebUser,
    Path(id): Path<String>,
    method: Method,
    uri: Uri,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, PageError> {
    let state = state.as_ref();
    let request = LoginRequest::new(method, uri, headers, &body);
    begin(state, &viewer, &request).await?;
    let tokens = revocable_tokens(state, &viewer, &id).await?;
    let panel = panel_uri(&viewer.user.user_name, "tokens");
    if tokens.is_empty() {
        let dialog = Dialog::new("No Matching Tokens")
            .paragraph("There are no matching tokens to revoke.")
            .paragraph(
                "(Some types of token can not be revoked, and you can not revoke tokens which \
                 have already expired.)",
            )
            .cancel(panel, "Cancel");
        return Ok(crate::style::unwritten(
            dialog
                .render_in(
                    state,
                    &viewer,
                    request,
                    crate::login::phabricator::auth_controller,
                )
                .await?,
        ));
    }
    if dialog::in_controller(
        dialog::is_dialog_form_post(state, &viewer, &request),
        crate::login::phabricator::auth_controller,
    )? {
        dialog::require_writable(state)?;
        // `revokeToken()`: Lisk saves every column, only the expiry
        // changed (and the properties, as PHP encodes them again).
        let database = state.database();
        let sql = format!(
            "UPDATE {} SET tokenExpires = ?, properties = ? WHERE id = ?",
            database.table("auth", "auth_temporarytoken")
        );
        for (id, properties) in &tokens {
            phab_db::sqlx::query(&sql)
                .bind(state.now() - 1)
                .bind(properties)
                .bind(id)
                .execute(database.pool())
                .await
                .map_err(phab_db::DbError::from)?;
        }
        return Ok(request.redirect(state.config(), &panel));
    }
    let (title, short, text) = if id == "all" {
        (
            "Revoke Tokens?",
            "Revoke Tokens",
            "Really revoke all tokens? Among other temporary authorizations, this will disable \
             any outstanding password reset or account recovery links.",
        )
    } else {
        (
            "Revoke Token?",
            "Revoke Token",
            "Really revoke this token? Any temporary authorization it enables will be disabled.",
        )
    };
    let dialog = Dialog::new(title)
        .short_title(short)
        .paragraph(text)
        .submit("Revoke")
        .cancel(panel, "Cancel");
    Ok(crate::style::unwritten(
        dialog
            .render_in(
                state,
                &viewer,
                request,
                crate::login::phabricator::auth_controller,
            )
            .await?,
    ))
}

/// An external account, with what the unlink checks.
struct Account {
    id: i64,
    phid: String,
    user_phid: Option<String>,
    config_phid: String,
}

async fn load_account<S: WebState>(state: &S, id: i64) -> Result<Option<Account>, PageError> {
    let database = state.database();
    let sql = format!(
        "SELECT id, phid, userPHID, providerConfigPHID FROM {} WHERE id = ?",
        database.table("user", "user_externalaccount")
    );
    let Some(row) = phab_db::sqlx::query(&sql)
        .bind(id)
        .fetch_optional(database.pool())
        .await
        .map_err(phab_db::DbError::from)?
    else {
        return Ok(None);
    };
    Ok(Some(Account {
        id: rows::int(&row, "id")?,
        phid: rows::text(&row, "phid")?,
        user_phid: rows::opt_text(&row, "userPHID")?,
        config_phid: rows::text(&row, "providerConfigPHID")?,
    }))
}

/// The viewer's accounts' provider configurations
/// (`withUserPHIDs(viewer)`), which say which are usable for login.
async fn viewer_account_configs<S: WebState>(
    state: &S,
    viewer: &WebUser,
) -> Result<Vec<String>, PageError> {
    let database = state.database();
    let sql = format!(
        "SELECT providerConfigPHID FROM {} WHERE userPHID = ?",
        database.table("user", "user_externalaccount")
    );
    phab_db::sqlx::query(&sql)
        .bind(viewer.user.phid.as_str())
        .fetch_all(database.pool())
        .await
        .map_err(phab_db::DbError::from)?
        .iter()
        .map(|row| Ok(rows::text(row, "providerConfigPHID")?))
        .collect()
}

/// `GET|POST /auth/unlink/<id>/`.
pub(crate) async fn unlink<S: WebState>(
    State(state): State<Arc<S>>,
    viewer: WebUser,
    Path(id): Path<String>,
    method: Method,
    uri: Uri,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, PageError> {
    let state = state.as_ref();
    let request = LoginRequest::new(method, uri, headers, &body);
    begin(state, &viewer, &request).await?;
    // The route's `\d+`.
    if id.is_empty() || id.len() >= 18 || !id.bytes().all(|byte| byte.is_ascii_digit()) {
        return Err(PageError::Fallback("a route PHP doesn't have"));
    }
    let id: i64 = id.parse().map_err(|_| PageError::NotFound)?;
    let Some(account) = load_account(state, id).await? else {
        return Err(PageError::NotFound);
    };
    // `requireCapabilities(CAN_VIEW, CAN_EDIT)`: only the account's user
    // may edit it; others get PHP's policy exception.
    if account.user_phid.as_deref() != Some(viewer.user.phid.as_str()) {
        return Err(PageError::Fallback("external accounts of other users"));
    }
    let providers = match provider::load_providers(state.database()).await? {
        Outcome::Done(providers) => providers,
        Outcome::Unsupported(reason) => return Err(PageError::Fallback(reason)),
    };
    // The query drops accounts without a provider configuration; Rust
    // leaves the providers it doesn't know to PHP.
    let Some(config) = provider::by_phid(&providers, &Phid::new(account.config_phid.as_str()))
    else {
        return Err(PageError::Fallback(
            "accounts of providers Rust doesn't know",
        ));
    };
    let done = "/settings/panel/external/";
    // `shouldAllowAccountUnlink()`: passwords never; others as configured.
    let allows_unlink = config.kind != ProviderKind::Password && config.allow_unlink;
    if !allows_unlink {
        let dialog = Dialog::new("Permanent Account Link")
            .child(format!(
                "You can not unlink this account because the administrator has configured \
                 this server to make links to \"{}\" accounts permanent.",
                config.kind.name()
            ))
            .cancel(done, "Cancel");
        return Ok(crate::style::unwritten(
            dialog
                .render_in(
                    state,
                    &viewer,
                    request,
                    crate::login::phabricator::auth_controller,
                )
                .await?,
        ));
    }
    // `isUsableForLogin()`: an enabled provider which allows login.
    let usable = |config_phid: &str| {
        provider::by_phid(&providers, &Phid::new(config_phid))
            .is_some_and(|config| config.is_enabled && config.allow_login)
    };
    if usable(&account.config_phid) {
        let others = viewer_account_configs(state, &viewer).await?;
        if others
            .iter()
            .any(|phid| provider::by_phid(&providers, &Phid::new(phid.as_str())).is_none())
        {
            return Err(PageError::Fallback(
                "accounts of providers Rust doesn't know",
            ));
        }
        let valid = others.iter().filter(|phid| usable(phid)).count();
        if valid < 2 {
            // `new AphrontDialogView()`: no submit URI.
            let dialog = Dialog::new("Last Valid Account")
                .bare()
                .child(
                    "You can not unlink this account because you have no other valid login \
                     accounts. If you removed it, you would be unable to log in. Add another \
                     authentication method before removing this one.",
                )
                .cancel(done, "Cancel");
            return Ok(crate::style::unwritten(
                dialog
                    .render_in(
                        state,
                        &viewer,
                        request,
                        crate::login::phabricator::auth_controller,
                    )
                    .await?,
            ));
        }
    }
    unlink_account(state, &viewer, &request, &account).await?;
    Ok(request.redirect(state.config(), done))
}

/// Deletes (dialog posts) or unlinks (other requests, after the high
/// security token) the viewer's `account`, then ends the viewer's other
/// sessions.
async fn unlink_account<S: WebState>(
    state: &S,
    viewer: &WebUser,
    request: &LoginRequest,
    account: &Account,
) -> Result<(), PageError> {
    let database = state.database();
    if dialog::in_controller(
        dialog::is_dialog_form_post(state, viewer, request),
        crate::login::phabricator::auth_controller,
    )? {
        dialog::require_writable(state)?;
        // `$account->delete()`: the row alone.
        let sql = format!(
            "DELETE FROM {} WHERE id = ?",
            database.table("user", "user_externalaccount")
        );
        phab_db::sqlx::query(&sql)
            .bind(account.id)
            .execute(database.pool())
            .await
            .map_err(phab_db::DbError::from)?;
    } else {
        // A post must carry a valid CSRF token (PHP throws otherwise);
        // a `GET` goes on, as in PHP.
        // PHP's write guard checks it after the high security prompt,
        // which may come first: an invalid token is left to PHP.
        if request.is_post() && !crate::workflow::has_valid_csrf(state, viewer, request)? {
            return Err(PageError::Fallback("an invalid CSRF token"));
        }
        let workflow_key = format!("account.unlink({})", account.phid);
        dialog::require_granted_high_security_token(state, viewer, request, &workflow_key).await?;
        dialog::require_writable(state)?;
        // `unlinkAccount()`: the account saved without its user and
        // identifying information.
        let sql = format!(
            "UPDATE {} SET userPHID = NULL, displayName = NULL, username = NULL, \
             realName = NULL, email = NULL, emailVerified = 0, profileImagePHID = NULL, \
             accountURI = NULL, properties = '[]', dateModified = ? WHERE id = ?",
            database.table("user", "user_externalaccount")
        );
        phab_db::sqlx::query(&sql)
            .bind(state.now())
            .bind(account.id)
            .execute(database.pool())
            .await
            .map_err(phab_db::DbError::from)?;
    }
    // `terminateLoginSessions($viewer, <the request's session>)`.
    let sql = format!(
        "DELETE FROM {} WHERE userPHID = ? AND id != ?",
        database.table("user", "phabricator_session")
    );
    phab_db::sqlx::query(&sql)
        .bind(viewer.user.phid.as_str())
        .bind(viewer.session.id)
        .execute(database.pool())
        .await
        .map_err(phab_db::DbError::from)?;
    Ok(())
}
