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
            GErr::RateLimited => write!(f, "Google is slowing Teambrew down; it will try again"),
            GErr::Unreachable(m) => write!(f, "could not reach Google: {m}"),
            GErr::Other(m) => write!(f, "{m}"),
        }
    }
}

pub type GResult<T> = std::result::Result<T, GErr>;

/// What an incremental list of a calendar's events answered.
#[derive(Debug)]
pub enum Changes {
    /// The events (changed since the token, or all of them) and the token
    /// for the next list.
    Listed { items: Vec<Value>, next_sync: Option<String> },
    /// Google no longer takes the sync token (410 Gone).
    Expired,
}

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
            .user_agent("Teambrew")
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
        let url = self.ep.token.clone();
        self.token_call_at(&url, body)
    }

    fn token_call_at(&self, url: &str, body: String) -> GResult<Tokens> {
        let (status, v) = self.send("POST", url, None, Some(("application/x-www-form-urlencoded", body)))?;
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
        if let Some(relay) = &client.relay {
            // The relay adds the client secret; the verifier proves this
            // server started the flow.
            return self
                .token_call_at(&format!("{relay}/google/token"), form(&[("code", code), ("code_verifier", verifier)]));
        }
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
        if let Some(relay) = &client.relay {
            return self.token_call_at(&format!("{relay}/google/refresh"), form(&[("refresh_token", refresh_token)]));
        }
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

    /// Asks the Dhiva Labs relay to sign a state for this server: answers
    /// its client id, its redirect address and the signed state.
    pub fn relay_start(&self, relay: &str, server_url: &str, state: &str) -> GResult<(String, String, String)> {
        let (status, v) = self.send(
            "POST",
            &format!("{relay}/google/start"),
            None,
            Some(("application/x-www-form-urlencoded", form(&[("server_url", server_url), ("state", state)]))),
        )?;
        if !(200..300).contains(&status) {
            return Err(GErr::Other(format!(
                "the relay answered {status}: {}",
                v["error_description"].as_str().or(v["error"].as_str()).unwrap_or("no reason given")
            )));
        }
        let get =
            |k: &str| v[k].as_str().map(str::to_string).ok_or_else(|| GErr::Other(format!("the relay sent no {k}")));
        Ok((get("client_id")?, get("redirect_uri")?, get("state")?))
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

    /// Every event Teambrew tagged in the calendar (with this instance id).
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

    /// The calendar's events changed since `sync` (Google's sync token),
    /// cancelled ones included; with no token, every event there is now.
    /// Every page is read, and the token for the next list comes with the
    /// last one. A token Google no longer takes (410) answers `Expired`: list
    /// again without one. Google refuses a sync token together with a
    /// property filter, so nothing is filtered here.
    pub fn list_changes(&self, token: &str, cal: &str, sync: Option<&str>) -> GResult<Changes> {
        let mut items = Vec::new();
        let mut page: Option<String> = None;
        loop {
            let mut path = format!("/calendars/{}/events?maxResults=2500", enc(cal));
            match sync {
                Some(t) => path.push_str(&format!("&syncToken={}", enc(t))),
                None => path.push_str("&showDeleted=false"),
            }
            if let Some(p) = &page {
                path.push_str(&format!("&pageToken={}", enc(p)));
            }
            let url = format!("{}{}", self.ep.api, path);
            let (status, v) = self.send("GET", &url, Some(token), None)?;
            let v = match status {
                200..=299 => v,
                410 if sync.is_some() => return Ok(Changes::Expired),
                401 => return Err(GErr::Auth(v["error"]["message"].as_str().unwrap_or("unauthorised").to_string())),
                404 | 410 => return Err(GErr::NotFound),
                s => {
                    return Err(GErr::Other(format!(
                        "Google answered {s}: {}",
                        v["error"]["message"].as_str().unwrap_or("no reason given")
                    )));
                }
            };
            items.extend(v["items"].as_array().cloned().unwrap_or_default());
            match v["nextPageToken"].as_str() {
                Some(p) if !p.is_empty() => page = Some(p.to_string()),
                _ => {
                    return Ok(Changes::Listed { items, next_sync: v["nextSyncToken"].as_str().map(str::to_string) });
                }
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

// ---- Google Drive (only the files Teambrew made: the drive.file scope) ----

/// One file as Drive answers it (the fields Teambrew asks for).
#[derive(Debug, Clone, Default, serde::Serialize)]
pub struct DriveFile {
    pub id: String,
    pub name: String,
    pub web_view_link: Option<String>,
    pub size: Option<i64>,
    pub trashed: bool,
    pub created_time: Option<String>,
    pub app_properties: serde_json::Map<String, Value>,
}

/// A raw answer: status, headers (names in lower case) and body.
type Answer = (u16, Vec<(String, String)>, Vec<u8>);

pub const FOLDER_MIME: &str = "application/vnd.google-apps.folder";
const FILE_FIELDS: &str = "id,name,webViewLink,size,trashed,createdTime,appProperties";
/// Files above this go up in pieces (a resumable upload).
pub const RESUMABLE_ABOVE: u64 = 5 * 1024 * 1024;
/// A resumable upload's piece: a multiple of 256 KiB, as Drive needs.
pub const CHUNK: usize = 8 * 1024 * 1024;

impl DriveFile {
    fn of(v: &Value) -> DriveFile {
        DriveFile {
            id: v["id"].as_str().unwrap_or_default().to_string(),
            name: v["name"].as_str().unwrap_or_default().to_string(),
            web_view_link: v["webViewLink"].as_str().map(str::to_string),
            size: v["size"].as_str().and_then(|s| s.parse().ok()).or_else(|| v["size"].as_i64()),
            trashed: v["trashed"].as_bool().unwrap_or(false),
            created_time: v["createdTime"].as_str().map(str::to_string),
            app_properties: v["appProperties"].as_object().cloned().unwrap_or_default(),
        }
    }
}

/// A Drive query string literal: quotes and backslashes escaped.
pub fn q_lit(s: &str) -> String {
    format!("'{}'", s.replace('\\', "\\\\").replace('\'', "\\'"))
}

impl Google {
    /// One request with a byte body and the response's headers, retrying
    /// when Google slows down, like `send`.
    fn send_bytes(
        &self,
        method: &str,
        url: &str,
        bearer: &str,
        headers: &[(&str, String)],
        body: Option<&[u8]>,
    ) -> GResult<Answer> {
        let mut wait = self.timing.backoff;
        let mut attempt = 0;
        loop {
            attempt += 1;
            let res = match method {
                "GET" | "DELETE" => {
                    let mut rb = if method == "GET" { self.agent.get(url) } else { self.agent.delete(url) };
                    rb = rb.header("Authorization", format!("Bearer {bearer}"));
                    for (k, v) in headers {
                        rb = rb.header(*k, v.as_str());
                    }
                    rb.call()
                }
                m => {
                    let mut rb = match m {
                        "POST" => self.agent.post(url),
                        "PUT" => self.agent.put(url),
                        _ => self.agent.patch(url),
                    };
                    rb = rb.header("Authorization", format!("Bearer {bearer}"));
                    for (k, v) in headers {
                        rb = rb.header(*k, v.as_str());
                    }
                    match body {
                        Some(b) => rb.send(b),
                        None => rb.send_empty(),
                    }
                }
            };
            let mut res = res.map_err(|e| GErr::Unreachable(e.to_string()))?;
            let status = res.status().as_u16();
            let hs: Vec<(String, String)> = res
                .headers()
                .iter()
                .filter_map(|(k, v)| v.to_str().ok().map(|v| (k.as_str().to_ascii_lowercase(), v.to_string())))
                .collect();
            let bytes = res
                .body_mut()
                .with_config()
                .limit(64 * 1024 * 1024)
                .read_to_vec()
                .map_err(|e| GErr::Unreachable(e.to_string()))?;
            if status == 429 || status >= 500 || (status == 403 && rate_limited(&bytes)) {
                if attempt > self.timing.retries {
                    return Err(GErr::RateLimited);
                }
                std::thread::sleep(wait);
                wait = wait.saturating_mul(2).min(Duration::from_secs(64));
                continue;
            }
            return Ok((status, hs, bytes));
        }
    }

    fn drive_json(&self, method: &str, url: &str, token: &str, body: Option<Value>) -> GResult<Value> {
        let b = body.map(|b| b.to_string().into_bytes());
        let (status, _, bytes) = self.send_bytes(
            method,
            url,
            token,
            &[("Content-Type", "application/json; charset=UTF-8".into())],
            b.as_deref(),
        )?;
        drive_answer(status, &bytes)
    }

    /// Who is connected, and the room left in their Drive (`about`).
    pub fn drive_about(&self, token: &str) -> GResult<Value> {
        self.drive_json("GET", &format!("{}/about?fields=user(emailAddress),storageQuota", self.ep.drive), token, None)
    }

    pub fn drive_create_folder(
        &self,
        token: &str,
        name: &str,
        parent: Option<&str>,
        props: Value,
    ) -> GResult<DriveFile> {
        let mut meta = json!({ "name": name, "mimeType": FOLDER_MIME, "appProperties": props });
        if let Some(p) = parent {
            meta["parents"] = json!([p]);
        }
        let v = self.drive_json("POST", &format!("{}/files?fields={FILE_FIELDS}", self.ep.drive), token, Some(meta))?;
        Ok(DriveFile::of(&v))
    }

    pub fn drive_get(&self, token: &str, id: &str) -> GResult<DriveFile> {
        let v =
            self.drive_json("GET", &format!("{}/files/{}?fields={FILE_FIELDS}", self.ep.drive, enc(id)), token, None)?;
        Ok(DriveFile::of(&v))
    }

    /// Every file matching a Drive query (Teambrew's own files only, by the
    /// scope), newest name first is the caller's to sort.
    pub fn drive_list(&self, token: &str, q: &str) -> GResult<Vec<DriveFile>> {
        let mut out = Vec::new();
        let mut page: Option<String> = None;
        loop {
            let mut url = format!(
                "{}/files?q={}&pageSize=1000&spaces=drive&fields=nextPageToken,files({FILE_FIELDS})",
                self.ep.drive,
                enc(q)
            );
            if let Some(p) = &page {
                url.push_str(&format!("&pageToken={}", enc(p)));
            }
            let v = self.drive_json("GET", &url, token, None)?;
            out.extend(
                v["files"].as_array().map(|a| a.iter().map(DriveFile::of).collect::<Vec<_>>()).unwrap_or_default(),
            );
            match v["nextPageToken"].as_str() {
                Some(p) if !p.is_empty() => page = Some(p.to_string()),
                _ => return Ok(out),
            }
        }
    }

    /// Moves a file to Drive's trash, where the person can still get it
    /// back for 30 days. One already gone is fine.
    pub fn drive_trash(&self, token: &str, id: &str) -> GResult<()> {
        match self.drive_json(
            "PATCH",
            &format!("{}/files/{}?fields=id,trashed", self.ep.drive, enc(id)),
            token,
            Some(json!({ "trashed": true })),
        ) {
            Ok(_) | Err(GErr::NotFound) => Ok(()),
            Err(e) => Err(e),
        }
    }

    /// Uploads a small file in one request (multipart).
    pub fn drive_upload_small(&self, token: &str, meta: &Value, mime: &str, data: &[u8]) -> GResult<DriveFile> {
        let boundary = format!("teambrew-{}", super::util::new_secret().map_err(|e| GErr::Other(e.to_string()))?);
        let mut body = Vec::with_capacity(data.len() + 512);
        body.extend_from_slice(
            format!("--{boundary}\r\nContent-Type: application/json; charset=UTF-8\r\n\r\n{meta}\r\n--{boundary}\r\nContent-Type: {mime}\r\n\r\n")
                .as_bytes(),
        );
        body.extend_from_slice(data);
        body.extend_from_slice(format!("\r\n--{boundary}--\r\n").as_bytes());
        let (status, _, bytes) = self.send_bytes(
            "POST",
            &format!("{}/files?uploadType=multipart&fields={FILE_FIELDS}", self.ep.upload),
            token,
            &[("Content-Type", format!("multipart/related; boundary={boundary}"))],
            Some(&body),
        )?;
        Ok(DriveFile::of(&drive_answer(status, &bytes)?))
    }

    /// Uploads a file of any size from disk: in one request when small, else
    /// a resumable upload in 8 MiB pieces. The upload address Google gives
    /// must be on Google's own upload address, or the token is never sent to it.
    pub fn drive_upload_file(
        &self,
        token: &str,
        meta: &Value,
        mime: &str,
        path: &std::path::Path,
    ) -> GResult<DriveFile> {
        use std::io::Read;
        let io = |e: std::io::Error| GErr::Other(format!("could not read the file to upload: {e}"));
        let total = std::fs::metadata(path).map_err(io)?.len();
        if total <= RESUMABLE_ABOVE {
            let data = std::fs::read(path).map_err(io)?;
            return self.drive_upload_small(token, meta, mime, &data);
        }
        let (status, hs, bytes) = self.send_bytes(
            "POST",
            &format!("{}/files?uploadType=resumable&fields={FILE_FIELDS}", self.ep.upload),
            token,
            &[
                ("Content-Type", "application/json; charset=UTF-8".into()),
                ("X-Upload-Content-Type", mime.to_string()),
                ("X-Upload-Content-Length", total.to_string()),
            ],
            Some(meta.to_string().as_bytes()),
        )?;
        drive_answer(status, &bytes)?;
        let session = hs
            .iter()
            .find(|(k, _)| k == "location")
            .map(|(_, v)| v.clone())
            .ok_or_else(|| GErr::Other("Google gave no upload address".into()))?;
        if !session.starts_with(&format!("{}/", self.ep.upload))
            && !session.starts_with(&format!("{}?", self.ep.upload))
        {
            return Err(GErr::Other("Google's upload address is not on Google's upload server".into()));
        }
        let mut f = std::fs::File::open(path).map_err(io)?;
        let mut sent: u64 = 0;
        let mut buf = vec![0u8; CHUNK];
        loop {
            use std::io::Seek;
            f.seek(std::io::SeekFrom::Start(sent)).map_err(io)?;
            let mut n = 0;
            while n < CHUNK {
                let r = f.read(&mut buf[n..]).map_err(io)?;
                if r == 0 {
                    break;
                }
                n += r;
            }
            let end = sent + n as u64;
            let range = if n == 0 { format!("bytes */{total}") } else { format!("bytes {sent}-{}/{total}", end - 1) };
            let (status, hs, bytes) =
                self.send_bytes("PUT", &session, token, &[("Content-Range", range)], Some(&buf[..n]))?;
            match status {
                200 | 201 => return Ok(DriveFile::of(&drive_answer(status, &bytes)?)),
                308 => {
                    // Google says how much it has: carry on from there.
                    sent = hs
                        .iter()
                        .find(|(k, _)| k == "range")
                        .and_then(|(_, v)| v.rsplit('-').next()?.parse::<u64>().ok())
                        .map(|last| last + 1)
                        .unwrap_or(0);
                    if n == 0 && sent >= total {
                        return Err(GErr::Other("Drive did not finish the upload".into()));
                    }
                }
                s => return Err(drive_answer(s, &bytes).err().unwrap_or(GErr::Other(format!("Drive answered {s}")))),
            }
        }
    }

    /// Downloads a file's bytes to `dest`, refusing more than `limit` bytes.
    pub fn drive_download(&self, token: &str, id: &str, dest: &std::path::Path, limit: u64) -> GResult<u64> {
        let url = format!("{}/files/{}?alt=media", self.ep.drive, enc(id));
        let res = self
            .agent
            .get(&url)
            .header("Authorization", format!("Bearer {token}"))
            .call()
            .map_err(|e| GErr::Unreachable(e.to_string()))?;
        let status = res.status().as_u16();
        let mut body = res.into_body();
        if !(200..300).contains(&status) {
            let bytes = body.with_config().limit(1 << 20).read_to_vec().unwrap_or_default();
            return Err(drive_answer(status, &bytes).err().unwrap_or(GErr::Other(format!("Drive answered {status}"))));
        }
        let mut out = std::fs::File::create(dest).map_err(|e| GErr::Other(e.to_string()))?;
        let mut reader = body.with_config().limit(limit).reader();
        let n = std::io::copy(&mut reader, &mut out).map_err(|e| GErr::Unreachable(e.to_string()))?;
        out.sync_all().map_err(|e| GErr::Other(e.to_string()))?;
        Ok(n)
    }
}

fn rate_limited(bytes: &[u8]) -> bool {
    let v: Value = serde_json::from_slice(bytes).unwrap_or(Value::Null);
    v["error"]["errors"]
        .as_array()
        .is_some_and(|a| a.iter().any(|e| e["reason"].as_str().is_some_and(|r| r.contains("ateLimit"))))
}

/// Drive's answer as JSON, or the error it means.
fn drive_answer(status: u16, bytes: &[u8]) -> GResult<Value> {
    let v: Value = serde_json::from_slice(bytes).unwrap_or(Value::Null);
    match status {
        200..=299 => Ok(v),
        401 => Err(GErr::Auth(v["error"]["message"].as_str().unwrap_or("unauthorised").to_string())),
        404 | 410 => Err(GErr::NotFound),
        403 if v["error"]["errors"]
            .as_array()
            .is_some_and(|a| a.iter().any(|e| e["reason"] == "storageQuotaExceeded")) =>
        {
            Err(GErr::Other("Your Google Drive is full. Free some space in Drive, then try again.".into()))
        }
        403 if v["error"]["errors"].as_array().is_some_and(|a| {
            a.iter().any(|e| {
                matches!(e["reason"].as_str(), Some("insufficientPermissions" | "insufficientFilePermissions"))
            })
        }) =>
        {
            Err(GErr::Auth("Google Drive access was not allowed".into()))
        }
        s => Err(GErr::Other(format!(
            "Google Drive answered {s}: {}",
            v["error"]["message"].as_str().unwrap_or("no reason given")
        ))),
    }
}
