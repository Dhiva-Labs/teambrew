//! The seams between the engine and the rest of Teambrew. The engine owns
//! none of these; the integration wave fills them (docs/OAUTH.md, "Hooks").
//!
//! - [`SignInGate`]: the server slice's sign-in and two-factor. The consent
//!   page never asks for a password itself.
//! - [`ApiTokenLink`]: the ai slice's `api_token` table. A grant can be
//!   mapped to an ApiToken row (source oauth, channel http) so the tokens
//!   panel lists it and revoking it there cuts the grant.
//! - [`ServiceFn`]: where the engine finds the open workspace.

use std::sync::Arc;

use axum::http::HeaderMap;

use crate::error::Result;
use crate::service::{Service, W};

/// A member signed in to this server, as the consent page acts for them.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Member {
    pub user_id: String,
    pub name: String,
}

/// Who the browser on a consent request is.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Session {
    /// No session: send the browser to sign in.
    SignedOut,
    /// Signed in with a password but the second factor is still owed. The
    /// consent page treats it as signed out, and sends the browser back to
    /// the sign-in page to finish.
    NeedsTwoFactor,
    /// Fully signed in, two-factor included where the person has it, and
    /// an active (not disabled, not deleted) member.
    SignedIn(Member),
}

/// Teambrew's own sign-in, as the server slice provides it.
pub trait SignInGate: Send + Sync + 'static {
    /// Who the request's session belongs to. Runs on a blocking thread, so
    /// it may read the database through `svc`.
    fn session(&self, svc: &Service, headers: &HeaderMap) -> Result<Session>;

    /// The sign-in page to send a browser to, coming back to `next` (a path
    /// on this server, starting with "/oauth/consent?") once signed in.
    /// The sign-in page must accept only same-origin paths as `next`.
    fn sign_in_url(&self, next: &str) -> String;
}

/// The grant an ApiToken row is made for.
#[derive(Clone, Debug)]
pub struct LinkedGrant {
    pub grant_id: String,
    pub user_id: String,
    /// "Claude (claude.ai)".
    pub name: String,
    /// read_only | read_write.
    pub access: String,
    /// Always "http": an OAuth token is a network credential (D9).
    pub channel: &'static str,
    /// Always "oauth".
    pub source: &'static str,
    /// The /mcp URL the tokens are bound to.
    pub resource: String,
}

/// The ai slice's api_token table, seen from the engine. Both calls run
/// inside the engine's own command, in the same transaction.
///
/// The engine logs the grant and its revocation itself (entity type
/// api_token, entity id the grant's id, with `api_token_id` among the
/// changes), so an implementation must write its row without logging
/// another event for the same change. Give the row the grant's id as its
/// own id (`grant.grant_id`): then the grant's events are that row's
/// history, under the same entity id as every other api_token event. The row it makes must never accept a
/// bearer token on its own (store an unusable token_hash, such as
/// "oauth:" and the grant id): OAuth access tokens are checked by
/// [`super::OAuthEngine::verify_access_token`], which knows their expiry
/// and their audience.
pub trait ApiTokenLink: Send + Sync + 'static {
    /// A grant was made: make its ApiToken row and return the row's id, or
    /// None to leave the grant unlinked.
    fn grant_made(&self, w: &mut W<'_>, grant: &LinkedGrant) -> Result<Option<String>>;

    /// A linked grant was revoked: mark its ApiToken row revoked.
    fn grant_revoked(&self, w: &mut W<'_>, api_token_id: &str, reason: &str) -> Result<()>;
}

/// No ApiToken rows: the default until the integration wave links the ai
/// slice's table.
pub struct NoLink;

impl ApiTokenLink for NoLink {
    fn grant_made(&self, _w: &mut W<'_>, _grant: &LinkedGrant) -> Result<Option<String>> {
        Ok(None)
    }

    fn grant_revoked(&self, _w: &mut W<'_>, _api_token_id: &str, _reason: &str) -> Result<()> {
        Ok(())
    }
}

/// Where the engine finds the open workspace's service: `app.service()` on
/// a server (it is None while the app is in recovery).
pub type ServiceFn = Arc<dyn Fn() -> Option<Arc<Service>> + Send + Sync>;

/// A [`ServiceFn`] for a service that never changes (tests, tools).
pub fn fixed_service(svc: Arc<Service>) -> ServiceFn {
    Arc::new(move || Some(svc.clone()))
}
