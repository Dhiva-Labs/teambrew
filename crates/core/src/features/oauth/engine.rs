//! The engine: its settings, its hooks, the client metadata cache, the
//! discovery documents, and the access-token check the /mcp layer calls.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use rusqlite::{Connection, OptionalExtension};
use serde::Serialize;
use serde_json::{Value, json};
use tokio::sync::Semaphore;

use super::cimd::{self, ClientMetadata};
use super::config::{Level, OAuthConfig};
use super::hooks::{ApiTokenLink, ServiceFn, SignInGate};
use super::secrets::{self, ACCESS_PREFIX};
use super::service;
use super::ssrf::{self, FetchError, FetchPolicy};
use super::url::WebUrl;
use crate::clock;
use crate::error::Result;
use crate::service::{Actor, Service, Via};

/// How many metadata documents are fetched at once, at most.
const FETCHES_AT_ONCE: usize = 4;
/// How many client documents are kept in memory.
const CACHE_ENTRIES: usize = 256;

/// The OAuth 2.1 authorization server for one Teambrew server.
pub struct OAuthEngine {
    cfg: OAuthConfig,
    services: ServiceFn,
    pub(super) gate: Arc<dyn SignInGate>,
    pub(super) link: Arc<dyn ApiTokenLink>,
    fetch: FetchPolicy,
    clients: Mutex<HashMap<String, (Instant, Arc<ClientMetadata>)>>,
    fetches: Semaphore,
    used: Mutex<HashMap<String, Instant>>,
}

impl OAuthEngine {
    /// Makes the engine. Refused unless `cfg` names an https origin on a
    /// public name or address (D9): checked again here, so a hand-built
    /// config cannot slip past [`OAuthConfig::new`].
    pub fn new(
        cfg: OAuthConfig,
        services: ServiceFn,
        gate: Arc<dyn SignInGate>,
        link: Arc<dyn ApiTokenLink>,
        fetch: FetchPolicy,
    ) -> Result<Arc<OAuthEngine>> {
        let checked = OAuthConfig::new(&cfg.issuer)?;
        if checked.issuer != cfg.issuer || checked.mcp_url != cfg.mcp_url {
            return Err(crate::Error::Refused(
                "OAuth for /mcp needs the issuer to be the server's public https origin, and the resource its /mcp."
                    .into(),
            ));
        }
        Ok(Arc::new(OAuthEngine {
            cfg,
            services,
            gate,
            link,
            fetch,
            clients: Mutex::new(HashMap::new()),
            fetches: Semaphore::new(FETCHES_AT_ONCE),
            used: Mutex::new(HashMap::new()),
        }))
    }

    pub fn config(&self) -> &OAuthConfig {
        &self.cfg
    }

    /// The open workspace, or None while the app is in recovery.
    pub fn service(&self) -> Option<Arc<Service>> {
        (self.services)()
    }

    /// The client a client id names: from the cache, or fetched through
    /// the SSRF guard and checked. Errors are fit to show on the consent
    /// error page. Failed fetches and bad documents are never cached.
    pub async fn client(&self, url: &WebUrl) -> std::result::Result<Arc<ClientMetadata>, String> {
        let host = url.host_text();
        if let Some(hosts) = &self.cfg.client_hosts
            && !hosts.iter().any(|h| h.eq_ignore_ascii_case(&host))
        {
            return Err(format!("This server does not accept apps from {host}."));
        }
        if let Some(m) = self.cached(url.as_str()) {
            return Ok(m);
        }
        let _slot = self.fetches.acquire().await.map_err(|_| "The server is shutting down.".to_string())?;
        if let Some(m) = self.cached(url.as_str()) {
            return Ok(m);
        }
        let fetched = ssrf::fetch(&self.fetch, url).await.map_err(|e| fetch_error_text(&host, url, &e))?;
        let meta = Arc::new(
            cimd::parse_document(url, &fetched.body)
                .map_err(|e| format!("The app's description at {host} was refused: {e}."))?,
        );
        if let Some(ttl) = fetched.cache_for {
            let mut c = self.clients.lock().unwrap_or_else(|e| e.into_inner());
            if c.len() >= CACHE_ENTRIES {
                let now = Instant::now();
                c.retain(|_, (until, _)| *until > now);
                if c.len() >= CACHE_ENTRIES {
                    c.clear();
                }
            }
            c.insert(url.as_str().to_string(), (Instant::now() + ttl, meta.clone()));
        }
        Ok(meta)
    }

    fn cached(&self, client_id: &str) -> Option<Arc<ClientMetadata>> {
        let c = self.clients.lock().unwrap_or_else(|e| e.into_inner());
        c.get(client_id).filter(|(until, _)| *until > Instant::now()).map(|(_, m)| m.clone())
    }

    /// Protected resource metadata (RFC 9728) for /mcp. `resource` equals
    /// the connector URL exactly, and the only authorization server is this
    /// one (Claude uses the first entry only).
    pub fn protected_resource_metadata(&self) -> Value {
        json!({
            "resource": self.cfg.mcp_url,
            "authorization_servers": [self.cfg.issuer],
            "scopes_supported": ["read", "write"],
            "bearer_methods_supported": ["header"],
            "resource_name": "Teambrew",
        })
    }

    /// Authorization server metadata (RFC 8414). No registration_endpoint:
    /// clients identify with a metadata document (CIMD) and are public
    /// ("none"), which is what Claude needs to pick CIMD over DCR.
    pub fn authorization_server_metadata(&self) -> Value {
        json!({
            "issuer": self.cfg.issuer,
            "authorization_endpoint": self.cfg.authorization_endpoint(),
            "token_endpoint": self.cfg.token_endpoint(),
            "revocation_endpoint": self.cfg.revocation_endpoint(),
            "response_types_supported": ["code"],
            "response_modes_supported": ["query"],
            "grant_types_supported": ["authorization_code", "refresh_token"],
            "code_challenge_methods_supported": ["S256"],
            "token_endpoint_auth_methods_supported": ["none"],
            "revocation_endpoint_auth_methods_supported": ["none"],
            "scopes_supported": ["read", "write"],
            "client_id_metadata_document_supported": true,
            "authorization_response_iss_parameter_supported": true,
        })
    }

    /// The WWW-Authenticate value for a 401 from /mcp: Claude starts
    /// sign-in only from a 401 that points at the resource metadata. With a
    /// refusal, the token that came was not accepted (`invalid_token`).
    pub fn www_authenticate(&self, refusal: Option<&TokenRefusal>) -> String {
        let mut s = format!("Bearer resource_metadata=\"{}\", scope=\"read write\"", self.cfg.resource_metadata_url());
        if let Some(r) = refusal {
            s.push_str(&format!(", error=\"invalid_token\", error_description=\"{}\"", r.message()));
        }
        s
    }

    /// The WWW-Authenticate value for a 403 when a read-only connection
    /// tries to change something: Claude can ask the member to grant
    /// changes too (MCP step-up authorization).
    pub fn insufficient_scope(&self) -> String {
        format!(
            "Bearer error=\"insufficient_scope\", scope=\"read write\", resource_metadata=\"{}\", \
             error_description=\"This connection can only read; connect again and allow changes.\"",
            self.cfg.resource_metadata_url()
        )
    }

    /// Checks a bearer token that came to `resource` (the URL /mcp was
    /// reached at: pass `config().mcp_url` when the listener serves only
    /// this address). A token is accepted only if it is a live OAuth access
    /// token of a live grant for exactly this resource, held by an active
    /// member. Run it on the read pool.
    pub fn verify_access_token(
        &self,
        conn: &Connection,
        bearer: &str,
        resource: &str,
    ) -> Result<std::result::Result<AccessGrant, TokenRefusal>> {
        if !secrets::well_formed(bearer, ACCESS_PREFIX) {
            return Ok(Err(TokenRefusal::Unknown));
        }
        if !self.cfg.is_our_resource(resource) {
            return Ok(Err(TokenRefusal::WrongResource));
        }
        #[allow(clippy::type_complexity)]
        let row: Option<(
            String,
            String,
            String,
            String,
            String,
            String,
            Option<String>,
            String,
            String,
            Option<String>,
            bool,
            Option<String>,
        )> = conn
            .query_row(
                "SELECT g.id, g.user_id, u.name, g.name, t.scope, g.client_id, g.api_token_id, g.resource,
                        t.expires_at, g.revoked_at, u.disabled, u.deleted_at
                 FROM oauth_token t JOIN oauth_grant g ON g.id = t.grant_id JOIN user u ON u.id = g.user_id
                 WHERE t.token_hash = ?1 AND t.kind = 'access'",
                [secrets::hash(bearer)],
                |r| {
                    Ok((
                        r.get(0)?,
                        r.get(1)?,
                        r.get(2)?,
                        r.get(3)?,
                        r.get(4)?,
                        r.get(5)?,
                        r.get(6)?,
                        r.get(7)?,
                        r.get(8)?,
                        r.get(9)?,
                        r.get(10)?,
                        r.get(11)?,
                    ))
                },
            )
            .optional()?;
        let Some((
            grant_id,
            user_id,
            user_name,
            name,
            scope,
            client_id,
            api_token_id,
            bound,
            expires_at,
            revoked_at,
            disabled,
            deleted_at,
        )) = row
        else {
            return Ok(Err(TokenRefusal::Unknown));
        };
        if revoked_at.is_some() {
            return Ok(Err(TokenRefusal::Revoked));
        }
        if expires_at.as_str() <= clock::now().as_str() {
            return Ok(Err(TokenRefusal::Expired));
        }
        if bound != self.cfg.mcp_url {
            return Ok(Err(TokenRefusal::WrongResource));
        }
        if disabled || deleted_at.is_some() {
            return Ok(Err(TokenRefusal::MemberInactive));
        }
        let level = Level::from_scope(&scope).unwrap_or(Level::Read);
        Ok(Ok(AccessGrant {
            grant_id,
            user_id,
            user_name,
            name,
            access: level.access(),
            scope: level.scope(),
            client_id,
            api_token_id,
        }))
    }

    /// Notes that a grant was used, at most once a minute per grant. Not
    /// logged. Call it on a blocking thread after a request was served.
    pub fn note_used(&self, svc: &Service, grant_id: &str) {
        {
            let mut seen = self.used.lock().unwrap_or_else(|e| e.into_inner());
            if seen.get(grant_id).is_some_and(|t| t.elapsed() < Duration::from_secs(60)) {
                return;
            }
            if seen.len() > 10_000 {
                seen.clear();
            }
            seen.insert(grant_id.to_string(), Instant::now());
        }
        let system = Actor { user_id: None, via: Via::System, agent: None };
        let id = grant_id.to_string();
        if let Err(e) = svc.command(&system, None, |w| service::note_used(w, &id)) {
            eprintln!("teambrew: could not note a connection's last use: {e}");
        }
    }
}

/// What the consent error page says about a failed fetch. Anything that
/// happened below HTTP (the address a name resolved to, DNS, connecting,
/// TLS, a timeout, an answer that was not HTTP) gets one sentence, so a
/// signed-in member cannot use the page to map the server's network: which
/// names resolve to private addresses, or which ports answer. The detail
/// goes to the server's log. An HTTP answer (a status, a redirect, the
/// wrong media type, too big) is shown, since the client's developer needs
/// it and it says only what that public host answered.
fn fetch_error_text(host: &str, url: &WebUrl, e: &FetchError) -> String {
    match e {
        FetchError::Redirect(_) | FetchError::Status(_) | FetchError::ContentType(_) | FetchError::TooLarge => {
            format!("Teambrew could not read the app's description at {host}: {e}.")
        }
        FetchError::NotHttps
        | FetchError::PrivateName(_)
        | FetchError::PrivateAddress(_)
        | FetchError::Dns(_)
        | FetchError::Connect(_)
        | FetchError::Tls(_)
        | FetchError::Http(_)
        | FetchError::Timeout => {
            eprintln!("teambrew: oauth: could not fetch the client metadata document {}: {e}", url.as_str());
            format!("Teambrew could not reach the app's description at {host}.")
        }
    }
}

/// Why an access token was not accepted. Every one is a 401 with
/// `invalid_token`, so the client signs in again.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TokenRefusal {
    Unknown,
    Expired,
    Revoked,
    WrongResource,
    MemberInactive,
}

impl TokenRefusal {
    pub fn message(&self) -> &'static str {
        match self {
            TokenRefusal::Unknown => "The access token is not valid.",
            TokenRefusal::Expired => "The access token has expired.",
            TokenRefusal::Revoked => "This connection was revoked.",
            TokenRefusal::WrongResource => "The access token is for another server.",
            TokenRefusal::MemberInactive => "The member this connection belongs to is not active.",
        }
    }
}

/// An access token that passed, and whose it is.
#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
pub struct AccessGrant {
    pub grant_id: String,
    pub user_id: String,
    pub user_name: String,
    /// "Claude (claude.ai)": logged as the agent of every change.
    pub name: String,
    /// read_only | read_write, as an ApiToken's access.
    pub access: &'static str,
    /// "read" or "read write".
    pub scope: &'static str,
    pub client_id: String,
    /// The ApiToken row the grant maps to, once linked.
    pub api_token_id: Option<String>,
}

impl AccessGrant {
    /// The actor its changes are logged as: the member, with the
    /// connection's name as the agent, so History shows the AI badge.
    pub fn actor(&self, via: Via) -> Actor {
        Actor { user_id: Some(self.user_id.clone()), via, agent: Some(self.name.clone()) }
    }

    pub fn can_write(&self) -> bool {
        self.access == "read_write"
    }
}

/// One connection, for the Connect Claude screen and the admin page.
#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
pub struct GrantView {
    pub id: String,
    pub user_id: String,
    pub name: String,
    pub client_id: String,
    pub client_host: String,
    pub access: String,
    pub created_at: String,
    pub last_used_at: Option<String>,
    pub revoked_at: Option<String>,
    pub revoked_reason: Option<String>,
    pub api_token_id: Option<String>,
}

/// Connections, newest first: one member's, or everyone's.
pub fn list_grants(conn: &Connection, user_id: Option<&str>) -> Result<Vec<GrantView>> {
    let mut stmt = conn.prepare(
        "SELECT id, user_id, name, client_id, client_host, access, created_at, last_used_at, revoked_at, revoked_reason, api_token_id
         FROM oauth_grant WHERE (?1 IS NULL OR user_id = ?1) ORDER BY created_at DESC",
    )?;
    let rows = stmt
        .query_map([user_id], |r| {
            Ok(GrantView {
                id: r.get(0)?,
                user_id: r.get(1)?,
                name: r.get(2)?,
                client_id: r.get(3)?,
                client_host: r.get(4)?,
                access: r.get(5)?,
                created_at: r.get(6)?,
                last_used_at: r.get(7)?,
                revoked_at: r.get(8)?,
                revoked_reason: r.get(9)?,
                api_token_id: r.get(10)?,
            })
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(rows)
}

#[cfg(test)]
mod tests {
    use std::net::IpAddr;

    use super::*;

    #[test]
    fn the_error_page_says_one_thing_for_whatever_happened_below_http() {
        let url = WebUrl::parse("https://db.example.com:5432/x.json").unwrap();
        let plain = "Teambrew could not reach the app's description at db.example.com.";
        for e in [
            FetchError::NotHttps,
            FetchError::PrivateName("db.corp".into()),
            FetchError::PrivateAddress("10.20.0.5".parse::<IpAddr>().unwrap()),
            FetchError::Dns("no such host".into()),
            FetchError::Connect("connection refused".into()),
            FetchError::Tls("invalid peer certificate".into()),
            FetchError::Http("invalid HTTP version".into()),
            FetchError::Timeout,
        ] {
            assert_eq!(fetch_error_text("db.example.com", &url, &e), plain, "{e:?}");
        }
        // What the public host answered over HTTP is shown.
        for (e, shown) in [
            (FetchError::Status(404), "status 404"),
            (FetchError::Redirect(302), "redirect (302)"),
            (FetchError::ContentType("text/html".into()), "text/html"),
            (FetchError::TooLarge, "larger than"),
        ] {
            let text = fetch_error_text("db.example.com", &url, &e);
            assert!(text.contains(shown), "{text}");
            assert!(text.starts_with("Teambrew could not read the app's description at db.example.com: "), "{text}");
        }
    }
}
