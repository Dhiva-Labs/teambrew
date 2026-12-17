//! Client ID Metadata Documents (draft-ietf-oauth-client-id-metadata-document,
//! MCP 2025-11-25): a client's id is the https URL of a JSON document that
//! describes it. There is no dynamic client registration and no client
//! table: the engine fetches the document (through [`super::ssrf`]),
//! checks it, and keeps it in memory for a while.
//!
//! Checks, after the strict URL rules in [`super::url::check_client_id`]:
//! - the document is a JSON object whose `client_id` equals the URL it was
//!   fetched from, by simple string comparison
//! - `redirect_uris` is a non-empty list of https or loopback-http URIs
//! - it is a public client: `token_endpoint_auth_method` is absent or
//!   "none", and there is no `client_secret` or `client_secret_expires_at`
//! - `grant_types`, when given, include "authorization_code", and
//!   `response_types`, when given, include "code" (other grant types, such
//!   as claude.ai's jwt-bearer, are tolerated here and refused at /token)
//! - unknown fields are ignored

use serde_json::Value;

use super::url::{WebUrl, check_redirect_uri};

/// At most this many redirect URIs are read from a document.
pub const MAX_REDIRECT_URIS: usize = 20;
/// A longer client_name is cut to this many characters.
pub const MAX_CLIENT_NAME: usize = 60;

/// A client, as its metadata document describes it.
#[derive(Clone, Debug)]
pub struct ClientMetadata {
    /// The document's URL, exactly as the client sends it.
    pub client_id: String,
    /// The host of the client id: who is asking, as the consent page and
    /// the log name it. The document's own name is self-asserted.
    pub client_host: String,
    /// The origin of the client id, for the same-origin redirect rule.
    pub client_origin: String,
    /// client_name, cleaned; None when the document has none.
    pub client_name: Option<String>,
    pub redirect_uris: Vec<WebUrl>,
}

impl ClientMetadata {
    /// The name a grant gets, and the agent its changes are logged with:
    /// "Claude (claude.ai)", or the host alone.
    pub fn display_name(&self) -> String {
        match &self.client_name {
            Some(n) => format!("{n} ({})", self.client_host),
            None => self.client_host.clone(),
        }
    }
}

fn clean_name(s: &str) -> Option<String> {
    let t: String = s.chars().filter(|c| !c.is_control()).collect::<String>().split_whitespace().collect::<Vec<_>>().join(" ");
    if t.is_empty() {
        return None;
    }
    Some(t.chars().take(MAX_CLIENT_NAME).collect())
}

/// Reads and checks a fetched document for the client id `url`.
pub fn parse_document(url: &WebUrl, body: &[u8]) -> Result<ClientMetadata, String> {
    let v: Value = serde_json::from_slice(body).map_err(|_| "the client's metadata document is not valid JSON".to_string())?;
    let obj = v.as_object().ok_or("the client's metadata document is not a JSON object")?;
    match obj.get("client_id").and_then(Value::as_str) {
        Some(id) if id == url.as_str() => {}
        Some(_) => return Err("the document's client_id is not the address it was fetched from".into()),
        None => return Err("the document has no client_id".into()),
    }
    if obj.contains_key("client_secret") || obj.contains_key("client_secret_expires_at") {
        return Err("the document carries a client secret, which a metadata document must not".into());
    }
    match obj.get("token_endpoint_auth_method") {
        None => {}
        Some(Value::String(m)) if m == "none" => {}
        Some(_) => {
            return Err("this server takes public clients only (token_endpoint_auth_method \"none\")".into());
        }
    }
    let list_has = |key: &str, want: &str| -> Result<(), String> {
        match obj.get(key) {
            None => Ok(()),
            Some(Value::Array(a)) if a.iter().any(|x| x.as_str() == Some(want)) => Ok(()),
            Some(Value::Array(_)) => Err(format!("the document's {key} does not include \"{want}\"")),
            Some(_) => Err(format!("the document's {key} is not a list")),
        }
    };
    list_has("grant_types", "authorization_code")?;
    list_has("response_types", "code")?;
    let uris = obj
        .get("redirect_uris")
        .and_then(Value::as_array)
        .ok_or("the document has no redirect_uris list")?;
    if uris.is_empty() {
        return Err("the document's redirect_uris list is empty".into());
    }
    if uris.len() > MAX_REDIRECT_URIS {
        return Err(format!("the document lists more than {MAX_REDIRECT_URIS} redirect URIs"));
    }
    let mut redirect_uris = Vec::with_capacity(uris.len());
    for u in uris {
        let s = u.as_str().ok_or("a redirect URI in the document is not a string")?;
        redirect_uris.push(check_redirect_uri(s).map_err(|e| format!("the document lists a bad redirect URI: {e}"))?);
    }
    let client_name = match obj.get("client_name") {
        None | Some(Value::Null) => None,
        Some(Value::String(s)) => clean_name(s),
        Some(_) => return Err("the document's client_name is not text".into()),
    };
    Ok(ClientMetadata {
        client_id: url.as_str().to_string(),
        client_host: url.host_text(),
        client_origin: url.origin(),
        client_name,
        redirect_uris,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::features::oauth::url::check_client_id;

    /// The two documents Claude publishes, as fetched on 2026-12-18.
    const CLAUDE: &str = r#"{"client_id":"https://claude.ai/oauth/mcp-oauth-client-metadata","client_name":"Claude","client_uri":"https://claude.ai","redirect_uris":["https://claude.ai/api/mcp/auth_callback"],"grant_types":["authorization_code","refresh_token","urn:ietf:params:oauth:grant-type:jwt-bearer"],"response_types":["code"],"token_endpoint_auth_method":"none"}"#;
    const CLAUDE_CODE: &str = r#"{"client_id":"https://claude.ai/oauth/claude-code-client-metadata","client_name":"Claude Code","client_uri":"https://claude.ai","redirect_uris":["http://localhost/callback","http://127.0.0.1/callback"],"grant_types":["authorization_code","refresh_token"],"response_types":["code"],"application_type":"native","token_endpoint_auth_method":"none"}"#;

    #[test]
    fn claude_documents_pass() {
        let u = check_client_id("https://claude.ai/oauth/mcp-oauth-client-metadata").unwrap();
        let m = parse_document(&u, CLAUDE.as_bytes()).unwrap();
        assert_eq!(m.display_name(), "Claude (claude.ai)");
        assert_eq!(m.redirect_uris.len(), 1);
        let u = check_client_id("https://claude.ai/oauth/claude-code-client-metadata").unwrap();
        let m = parse_document(&u, CLAUDE_CODE.as_bytes()).unwrap();
        assert_eq!(m.display_name(), "Claude Code (claude.ai)");
        assert!(m.redirect_uris.iter().all(WebUrl::is_loopback_http));
    }

    #[test]
    fn bad_documents_are_refused() {
        let u = check_client_id("https://claude.ai/oauth/mcp-oauth-client-metadata").unwrap();
        let with = |patch: &str| {
            let mut v: Value = serde_json::from_str(CLAUDE).unwrap();
            let p: Value = serde_json::from_str(patch).unwrap();
            for (k, x) in p.as_object().unwrap() {
                if x.is_null() {
                    v.as_object_mut().unwrap().remove(k);
                } else {
                    v[k] = x.clone();
                }
            }
            parse_document(&u, v.to_string().as_bytes())
        };
        assert!(with(r#"{"client_id": "https://claude.ai/oauth/other"}"#).is_err());
        assert!(with(r#"{"client_id": "https://claude.ai/oauth/mcp-oauth-client-metadata/"}"#).is_err());
        assert!(with(r#"{"client_id": null}"#).is_err());
        assert!(with(r#"{"client_secret": "s"}"#).is_err());
        assert!(with(r#"{"token_endpoint_auth_method": "client_secret_basic"}"#).is_err());
        assert!(with(r#"{"token_endpoint_auth_method": "private_key_jwt"}"#).is_err());
        assert!(with(r#"{"redirect_uris": []}"#).is_err());
        assert!(with(r#"{"redirect_uris": null}"#).is_err());
        assert!(with(r#"{"redirect_uris": ["http://evil.example/cb"]}"#).is_err());
        assert!(with(r#"{"redirect_uris": ["javascript:alert(1)"]}"#).is_err());
        assert!(with(r#"{"grant_types": ["client_credentials"]}"#).is_err());
        assert!(with(r#"{"response_types": ["token"]}"#).is_err());
        assert!(with(r#"{"client_name": 7}"#).is_err());
        assert!(with(r#"{"token_endpoint_auth_method": null, "grant_types": null, "client_name": null}"#).is_ok());
        assert!(parse_document(&u, b"[1]").is_err());
        assert!(parse_document(&u, b"not json").is_err());
        let m = with(r#"{"client_name": "  Claude\u0007  <b>x</b>  "}"#).unwrap();
        assert_eq!(m.client_name.as_deref(), Some("Claude <b>x</b>"));
    }
}
