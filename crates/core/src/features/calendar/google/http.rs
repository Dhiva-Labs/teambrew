//! Calls to Google: OAuth (token exchange, refresh, revoke) and the
//! Calendar API (calendars and events). Blocking, run on worker threads.
//! A request Google slows down (429, 403 rate limits, 5xx) is retried with
//! doubling backoff.

use std::time::Duration;

use serde_json::{Value, json};

use super::{Client, Endpoints, Timing};

#[derive(Debug)]
pub enum GErr {
    /// The token was refused (revoked, expired, blocked): reconnect.
    Auth(String),
    /// The calendar or event is not there.
    NotFound,
    /// The event id exists already (also after a deletion).
    Conflict,
    /// Still slowed down after every retry.
    RateLimited,
    /// No answer at all: the network is down, or Google can't be reached.
    Unreachable(String),
    Other(String),
}

impl GErr {
    /// Google gave no real answer (no connection, or still slowed down after
    /// every retry), so trying again later may work.
    pub fn is_unreachable(&self) -> bool {
        matches!(self, GErr::Unreachable(_) | GErr::RateLimited)
    }
}

impl std::fmt::Display for GErr {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            GErr::Auth(m) => write!(f, "Google refused the connection ({m})"),
            GErr::NotFound => write!(f, "not found at Google"),
            GErr::Conflict => write!(f, "already at Google"),
            GErr::RateLimited => write!(f, "Google is slowing Crewline down; it will try again"),
            GErr::Unreachable(m) => write!(f, "could not reach Google: {m}"),
            GErr::Other(m) => write!(f, "{m}"),
        }
    }
}

pub type GResult<T> = std::result::Result<T, GErr>;

pub struct Google {
    pub ep: Endpoints,
    timing: Timing,
    agent: ureq::Agent,
}

/// application/x-www-form-urlencoded, for one key or value.
pub fn enc(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => out.push(b as char),
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

pub fn form(pairs: &[(&str, &str)]) -> String {
    pairs.iter().map(|(k, v)| format!("{}={}", enc(k), enc(v))).collect::<Vec<_>>().join("&")
}

/// What Google's token endpoint answered.
#[derive(Debug, Clone)]
pub struct Tokens {
    pub access_token: String,
    pub expires_in: u64,
    pub refresh_token: Option<String>,
    pub scope: String,
    pub id_token: Option<String>,
}

impl Google {
    pub fn new(ep: Endpoints, timing: Timing) -> Google {
        let agent: ureq::Agent = ureq::Agent::config_builder()
            .http_status_as_error(false)
            .timeout_global(Some(Duration::from_secs(30)))
            .max_redirects(0)
            .user_agent("Crewline")
            .build()
            .into();
        Google { ep, timing, agent }
    }

    /// Sends one request, retrying when Google slows down.
    fn send(
        &self,
        method: &str,
        url: &str,
        bearer: Option<&str>,
        body: Option<(&str, String)>,
    ) -> GResult<(u16, Value)> {
        let mut wait = self.timing.backoff;
        let mut attempt = 0;
        loop {
            attempt += 1;
            let res = match (method, &body) {
                ("GET", _) => with_auth(self.agent.get(url), bearer).call(),
                ("DELETE", _) => with_auth(self.agent.delete(url), bearer).call(),
                (m, Some((ct, b))) => {
                    let rb = match m {
                        "POST" => self.agent.post(url),
                        "PUT" => self.agent.put(url),
                        _ => self.agent.patch(url),
                    };
                    with_auth(rb, bearer).header("Content-Type", *ct).send(b.as_str())
                }
                (m, None) => {
                    let rb = match m {
                        "POST" => self.agent.post(url),
                        "PUT" => self.agent.put(url),
                        _ => self.agent.patch(url),
                    };
                    with_auth(rb, bearer).send_empty()
                }
            };
            let mut res = res.map_err(|e| GErr::Unreachable(e.to_string()))?;
            let status = res.status().as_u16();
            let text = res.body_mut().read_to_string().unwrap_or_default();
            let v: Value = serde_json::from_str(&text).unwrap_or(Value::Null);
            let slowed = status == 429
                || status >= 500
                || (status == 403
                    && v["error"]["errors"].as_array().is_some_and(|a| {
                        a.iter().any(|e| e["reason"].as_str().is_some_and(|r| r.contains("ateLimit")))
                    }));
            if slowed {
                if attempt > self.timing.retries {
                    return Err(GErr::RateLimited);
                }
                std::thread::sleep(wait);
                wait = wait.saturating_mul(2).min(Duration::from_secs(64));
                continue;
            }
            return Ok((status, v));
        }
    }

    fn api(&self, method: &str, path: &str, token: &str, body: Option<Value>) -> GResult<Value> {
        let url = format!("{}{}", self.ep.api, path);
        let (status, v) = self.send(method, &url, Some(token), body.map(|b| ("application/json", b.to_string())))?;
        match status {
            200..=299 => Ok(v),
            401 => Err(GErr::Auth(v["error"]["message"].as_str().unwrap_or("unauthorised").to_string())),
            404 | 410 => Err(GErr::NotFound),
            409 => Err(GErr::Conflict),
            s => Err(GErr::Other(format!(
                "Google answered {s}: {}",
                v["error"]["message"].as_str().unwrap_or("no reason given")
            ))),
        }
    }

    fn token_call(&self, body: String) -> GResult<Tokens> {
        let (status, v) = self.send("POST", &self.ep.token, None, Some(("application/x-www-form-urlencoded", body)))?;
        if !(200..300).contains(&status) {
            let err = v["error"].as_str().unwrap_or("error");
            let desc = v["error_description"].as_str().unwrap_or("");
            return Err(match err {
                "invalid_grant" | "unauthorized_client" | "invalid_client" | "admin_policy_enforced" => {
                    GErr::Auth(format!("{err} {desc}").trim().to_string())
                }
                _ => GErr::Other(format!("Google's token endpoint answered {status}: {err} {desc}")),
            });
        }
        Ok(Tokens {
            access_token: v["access_token"].as_str().unwrap_or_default().to_string(),
            expires_in: v["expires_in"].as_u64().unwrap_or(3600),
            refresh_token: v["refresh_token"].as_str().map(str::to_string),
            scope: v["scope"].as_str().unwrap_or_default().to_string(),
            id_token: v["id_token"].as_str().map(str::to_string),
        })
    }

    /// Exchanges the code from Google's reply, with the PKCE verifier.
    pub fn exchange(&self, client: &Client, code: &str, verifier: &str, redirect_uri: &str) -> GResult<Tokens> {
        let mut pairs = vec![
            ("grant_type", "authorization_code"),
            ("code", code),
            ("code_verifier", verifier),
            ("redirect_uri", redirect_uri),
            ("client_id", client.client_id.as_str()),
        ];
        if let Some(s) = &client.secret {
            pairs.push(("client_secret", s.as_str()));
        }
        self.token_call(form(&pairs))
    }

    pub fn refresh(&self, client: &Client, refresh_token: &str) -> GResult<Tokens> {
        let mut pairs = vec![
            ("grant_type", "refresh_token"),
            ("refresh_token", refresh_token),
            ("client_id", client.client_id.as_str()),
        ];
        if let Some(s) = &client.secret {
            pairs.push(("client_secret", s.as_str()));
        }
        self.token_call(form(&pairs))
    }

    /// Revokes a token at Google. Best effort: an already dead token is fine.
    pub fn revoke(&self, token: &str) -> GResult<()> {
        let (status, _) = self.send(
            "POST",
            &self.ep.revoke,
            None,
            Some(("application/x-www-form-urlencoded", form(&[("token", token)]))),
        )?;
        match status {
            200..=299 | 400 => Ok(()),
            s => Err(GErr::Other(format!("Google's revoke answered {s}"))),
        }
    }

    // ---- Calendars ----

    pub fn create_calendar(&self, token: &str, summary: &str, description: &str, tz: &str) -> GResult<String> {
        let v = self.api(
            "POST",
            "/calendars",
            token,
            Some(json!({ "summary": summary, "description": description, "timeZone": tz })),
        )?;
        v["id"].as_str().map(str::to_string).ok_or_else(|| GErr::Other("Google made no calendar id".into()))
    }

    pub fn get_calendar(&self, token: &str, id: &str) -> GResult<Value> {
        self.api("GET", &format!("/calendars/{}", enc(id)), token, None)
    }

    pub fn patch_calendar(&self, token: &str, id: &str, summary: &str, description: &str) -> GResult<()> {
        self.api(
            "PATCH",
            &format!("/calendars/{}", enc(id)),
            token,
            Some(json!({ "summary": summary, "description": description })),
        )
        .map(|_| ())
    }

    // ---- Events ----

    /// Every event Crewline tagged in the calendar (with this instance id).
    pub fn list_tagged(&self, token: &str, cal: &str, instance_id: &str) -> GResult<Vec<Value>> {
        let mut out = Vec::new();
        let mut page: Option<String> = None;
        loop {
            let mut path = format!(
                "/calendars/{}/events?maxResults=2500&showDeleted=false&privateExtendedProperty={}",
                enc(cal),
                enc(&format!("crewline_instance={instance_id}"))
            );
            if let Some(p) = &page {
                path.push_str(&format!("&pageToken={}", enc(p)));
            }
            let v = self.api("GET", &path, token, None)?;
            out.extend(v["items"].as_array().cloned().unwrap_or_default());
            match v["nextPageToken"].as_str() {
                Some(p) if !p.is_empty() => page = Some(p.to_string()),
                _ => return Ok(out),
            }
        }
    }

    /// Inserts an event with its fixed id; returns its etag.
    pub fn insert_event(&self, token: &str, cal: &str, body: &Value) -> GResult<Option<String>> {
        let v = self.api("POST", &format!("/calendars/{}/events", enc(cal)), token, Some(body.clone()))?;
        Ok(v["etag"].as_str().map(str::to_string))
    }

    /// Replaces an event (also one deleted in Google, by sending it back as
    /// confirmed); returns its etag.
    pub fn update_event(&self, token: &str, cal: &str, event_id: &str, body: &Value) -> GResult<Option<String>> {
        let v =
            self.api("PUT", &format!("/calendars/{}/events/{}", enc(cal), enc(event_id)), token, Some(body.clone()))?;
        Ok(v["etag"].as_str().map(str::to_string))
    }

    /// Deletes an event; one already gone is fine.
    pub fn delete_event(&self, token: &str, cal: &str, event_id: &str) -> GResult<()> {
        match self.api("DELETE", &format!("/calendars/{}/events/{}", enc(cal), enc(event_id)), token, None) {
            Ok(_) | Err(GErr::NotFound) => Ok(()),
            Err(e) => Err(e),
        }
    }
}

fn with_auth<B>(rb: ureq::RequestBuilder<B>, bearer: Option<&str>) -> ureq::RequestBuilder<B> {
    match bearer {
        Some(t) => rb.header("Authorization", format!("Bearer {t}")),
        None => rb,
    }
}

/// The claims of an ID token received straight from Google's token
/// endpoint over TLS (OpenID Connect 3.1.3.7 lets a client skip the
/// signature check then). Only used to show "Connected as <address>" and
/// for the domain check.
pub fn id_claims(id_token: &str) -> Option<Value> {
    let payload = id_token.split('.').nth(1)?;
    let bytes = super::util::b64url_decode(payload)?;
    serde_json::from_slice(&bytes).ok()
}
