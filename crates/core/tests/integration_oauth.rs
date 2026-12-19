//! End-to-end OAuth 2.1 integration tests on a real team server in-process:
//! configured with a public https URL (`https://plan.example.com`), served on
//! loopback TCP (ports < 32768), driven from discovery through sign-in and
//! two-factor, consent, PKCE code exchange, and `/mcp` JSON-RPC calls logged
//! under the member's name with `via = mcp` (AI badge).

mod common;
mod oauth_support;

use std::collections::HashMap;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::sync::atomic::{AtomicU16, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use crewline_core::api::App;
use crewline_core::features::oauth::{self, FetchPolicy};
use crewline_core::features::server::config::{Input, ServerConfig};
use crewline_core::features::server::{crypto, serve};
use oauth_support::{HOST, Reply, pkce, test_tls};
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

const ISSUER: &str = "https://plan.example.com";
const MCP_URL: &str = "https://plan.example.com/mcp";
const PASSWORD: &str = "correct horse battery";

static NEXT_PORT: AtomicU16 = AtomicU16::new(19400);

/// Binds a free loopback port strictly below 32768.
async fn bind_low_port() -> TcpListener {
    for _ in 0..2000 {
        let p = NEXT_PORT.fetch_add(1, Ordering::Relaxed);
        let port = if p >= 31000 {
            NEXT_PORT.store(19400, Ordering::Relaxed);
            19400
        } else {
            p
        };
        if let Ok(l) = TcpListener::bind((Ipv4Addr::LOCALHOST, port)).await {
            return l;
        }
    }
    panic!("no free loopback port below 32768");
}

/// Fake CIMD client host over TLS on a loopback port < 32768.
struct CimdHost {
    addr: SocketAddr,
    root_der: Vec<u8>,
    routes: Arc<Mutex<HashMap<String, Reply>>>,
    hits: Arc<AtomicUsize>,
}

impl CimdHost {
    async fn start() -> CimdHost {
        let tls = test_tls(&[HOST, "127.0.0.1"]);
        let listener = bind_low_port().await;
        let addr = listener.local_addr().unwrap();
        assert!(addr.port() < 32768);
        let routes: Arc<Mutex<HashMap<String, Reply>>> = Arc::default();
        let hits = Arc::new(AtomicUsize::new(0));
        let acceptor = tokio_rustls::TlsAcceptor::from(tls.server.clone());
        let (r2, h2) = (routes.clone(), hits.clone());
        tokio::spawn(async move {
            loop {
                let Ok((tcp, _)) = listener.accept().await else { return };
                let (acceptor, routes, hits) = (acceptor.clone(), r2.clone(), h2.clone());
                tokio::spawn(async move {
                    let Ok(mut s) = acceptor.accept(tcp).await else { return };
                    let mut buf = Vec::new();
                    let mut b = [0u8; 1024];
                    while !buf.windows(4).any(|w| w == b"\r\n\r\n") {
                        let Ok(n) = s.read(&mut b).await else { return };
                        if n == 0 || buf.len() > 16 * 1024 {
                            return;
                        }
                        buf.extend_from_slice(&b[..n]);
                    }
                    let head = String::from_utf8_lossy(&buf);
                    let path = head.split(' ').nth(1).unwrap_or("").to_string();
                    hits.fetch_add(1, Ordering::SeqCst);
                    let reply = routes.lock().unwrap().get(&path).cloned().unwrap_or(Reply::status(404));
                    let mut resp = format!(
                        "HTTP/1.1 {} Test\r\nConnection: close\r\nContent-Length: {}\r\n",
                        reply.status,
                        reply.body.len()
                    );
                    for (k, v) in &reply.headers {
                        resp.push_str(&format!("{k}: {v}\r\n"));
                    }
                    resp.push_str("\r\n");
                    let _ = s.write_all(resp.as_bytes()).await;
                    let _ = s.write_all(&reply.body).await;
                    let _ = s.flush().await;
                    let _ = s.shutdown().await;
                });
            }
        });
        CimdHost { addr, root_der: tls.root_der, routes, hits }
    }

    fn serve(&self, path: &str, reply: Reply) {
        self.routes.lock().unwrap().insert(path.into(), reply);
    }

    fn url(&self, path: &str) -> String {
        format!("https://{HOST}:{}{path}", self.addr.port())
    }

    fn policy(&self) -> FetchPolicy {
        FetchPolicy::with_test_override(self.addr, self.root_der.clone())
            .with_test_host(HOST, &[IpAddr::V4(Ipv4Addr::LOCALHOST)])
    }

    fn hits(&self) -> usize {
        self.hits.load(Ordering::SeqCst)
    }

    fn serve_claude(&self, path: &str, redirect: &str) -> String {
        let id = self.url(path);
        let doc = json!({
            "client_id": id,
            "client_name": "Claude",
            "redirect_uris": [redirect],
            "grant_types": ["authorization_code", "refresh_token"],
            "response_types": ["code"],
            "token_endpoint_auth_method": "none",
        });
        self.serve(path, Reply::json(doc.to_string()));
        id
    }
}

struct HttpRes {
    status: u16,
    headers: Vec<(String, String)>,
    body: String,
}

impl HttpRes {
    fn header(&self, name: &str) -> Option<&str> {
        self.headers.iter().find(|(k, _)| k.eq_ignore_ascii_case(name)).map(|(_, v)| v.as_str())
    }

    fn json(&self) -> Value {
        serde_json::from_str(&self.body).unwrap_or_else(|e| panic!("not JSON ({e}): {}", self.body))
    }

    fn cookie(&self) -> Option<String> {
        self.headers.iter().filter(|(k, _)| k.eq_ignore_ascii_case("set-cookie")).find_map(|(_, v)| {
            let first = v.split(';').next()?;
            let (k, t) = first.split_once('=')?;
            (k.ends_with("crewline") && !t.is_empty()).then(|| t.to_string())
        })
    }
}

/// Real HTTP/1.1 request over TCP loopback (handles Content-Length and chunked).
async fn http_req(
    addr: SocketAddr,
    host: &str,
    method: &str,
    path: &str,
    headers: &[(&str, &str)],
    body: Option<&str>,
) -> HttpRes {
    let mut s = TcpStream::connect(addr).await.unwrap();
    let payload = body.unwrap_or("");
    let mut raw = format!("{method} {path} HTTP/1.1\r\nHost: {host}\r\nConnection: close\r\n");
    for (k, v) in headers {
        raw.push_str(&format!("{k}: {v}\r\n"));
    }
    if body.is_some() {
        raw.push_str(&format!("Content-Length: {}\r\n", payload.len()));
    }
    raw.push_str("\r\n");
    raw.push_str(payload);
    s.write_all(raw.as_bytes()).await.unwrap();
    let mut buf = Vec::new();
    s.read_to_end(&mut buf).await.unwrap();
    let split = buf.windows(4).position(|w| w == b"\r\n\r\n").expect("HTTP response head");
    let head = String::from_utf8_lossy(&buf[..split]);
    let mut lines = head.split("\r\n");
    let status: u16 = lines.next().unwrap().split_whitespace().nth(1).unwrap().parse().unwrap();
    let mut hdrs = Vec::new();
    for line in lines {
        if let Some((k, v)) = line.split_once(':') {
            hdrs.push((k.trim().to_string(), v.trim().to_string()));
        }
    }
    let raw_body = &buf[split + 4..];
    let is_chunked = hdrs
        .iter()
        .any(|(k, v)| k.eq_ignore_ascii_case("transfer-encoding") && v.to_ascii_lowercase().contains("chunked"));
    let body = if is_chunked { decode_chunked(raw_body) } else { String::from_utf8_lossy(raw_body).into_owned() };
    HttpRes { status, headers: hdrs, body }
}

fn decode_chunked(mut b: &[u8]) -> String {
    let mut out = Vec::new();
    while let Some(pos) = b.windows(2).position(|w| w == b"\r\n") {
        let size_s = std::str::from_utf8(&b[..pos]).unwrap().split(';').next().unwrap().trim();
        let size = usize::from_str_radix(size_s, 16).unwrap_or(0);
        b = &b[pos + 2..];
        if size == 0 || b.len() < size {
            break;
        }
        out.extend_from_slice(&b[..size]);
        b = &b[size..];
        if b.starts_with(b"\r\n") {
            b = &b[2..];
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

struct LiveServer {
    _dir: tempfile::TempDir,
    db_path: std::path::PathBuf,
    _app: Arc<App>,
    addr: SocketAddr,
    host: String,
    origin: String,
    cookie_name: String,
    setup_token: String,
    cimd: CimdHost,
}

impl LiveServer {
    async fn start_https() -> LiveServer {
        let cimd = CimdHost::start().await;
        let listener = bind_low_port().await;
        let addr = listener.local_addr().unwrap();
        assert!(addr.port() < 32768);
        let dir = tempfile::tempdir().unwrap();
        let cfg = ServerConfig::from_input(&Input {
            public_url: Some(ISSUER),
            bind: Some(&addr.to_string()),
            trusted_proxies: Some("127.0.0.1"),
            allow_insecure_http: false,
            backup_hour: None,
        })
        .unwrap();
        let app = serve::open_app_with_oauth_fetch(dir.path(), cfg.clone(), false, cimd.policy()).unwrap();
        let setup_token = serve::setup_token(dir.path(), false).unwrap();
        let router = serve::router(app.clone());
        tokio::spawn(async move {
            let _ = axum::serve(listener, router.into_make_service_with_connect_info::<SocketAddr>()).await;
        });
        let db_path = dir.path().join("crewline.db");
        LiveServer {
            _dir: dir,
            db_path,
            _app: app,
            addr,
            host: cfg.authority,
            origin: cfg.origin,
            cookie_name: "__Host-crewline".into(),
            setup_token,
            cimd,
        }
    }

    fn db(&self) -> rusqlite::Connection {
        rusqlite::Connection::open(&self.db_path).unwrap()
    }

    async fn get(&self, path: &str, cookie: Option<&str>, extra: &[(&str, &str)]) -> HttpRes {
        let mut h: Vec<(&str, String)> = extra.iter().map(|(k, v)| (*k, (*v).to_string())).collect();
        if let Some(c) = cookie {
            h.push(("Cookie", format!("{}={c}", self.cookie_name)));
        }
        let refs: Vec<(&str, &str)> = h.iter().map(|(k, v)| (*k, v.as_str())).collect();
        http_req(self.addr, &self.host, "GET", path, &refs, None).await
    }

    async fn post_json(&self, path: &str, cookie: Option<&str>, body: Value) -> HttpRes {
        let mut h = vec![("Content-Type", "application/json".to_string()), ("Origin", self.origin.clone())];
        if let Some(c) = cookie {
            h.push(("Cookie", format!("{}={c}", self.cookie_name)));
        }
        let refs: Vec<(&str, &str)> = h.iter().map(|(k, v)| (*k, v.as_str())).collect();
        http_req(self.addr, &self.host, "POST", path, &refs, Some(&body.to_string())).await
    }

    async fn post_form(
        &self,
        path: &str,
        cookie: Option<&str>,
        extra: &[(&str, &str)],
        fields: &[(&str, &str)],
    ) -> HttpRes {
        let mut h: Vec<(&str, String)> = vec![("Content-Type", "application/x-www-form-urlencoded".into())];
        for (k, v) in extra {
            h.push((*k, (*v).to_string()));
        }
        if let Some(c) = cookie {
            h.push(("Cookie", format!("{}={c}", self.cookie_name)));
        }
        let body = form_encode(fields);
        let refs: Vec<(&str, &str)> = h.iter().map(|(k, v)| (*k, v.as_str())).collect();
        http_req(self.addr, &self.host, "POST", path, &refs, Some(&body)).await
    }

    async fn mcp(&self, bearer: Option<&str>, body: Value) -> HttpRes {
        let mut h = vec![
            ("Accept", "application/json, text/event-stream".to_string()),
            ("Content-Type", "application/json".to_string()),
            ("MCP-Protocol-Version", "2026-07-28".to_string()),
        ];
        if let Some(m) = body.get("method").and_then(Value::as_str) {
            h.push(("Mcp-Method", m.to_string()));
        }
        if let Some(n) = body.pointer("/params/name").and_then(Value::as_str) {
            h.push(("Mcp-Name", n.to_string()));
        }
        if let Some(b) = bearer {
            h.push(("Authorization", format!("Bearer {b}")));
        }
        let refs: Vec<(&str, &str)> = h.iter().map(|(k, v)| (*k, v.as_str())).collect();
        http_req(self.addr, &self.host, "POST", "/mcp", &refs, Some(&body.to_string())).await
    }

    async fn setup_owner(&self) -> (String, String) {
        let r = self
            .post_json(
                "/api/server/setup/owner",
                None,
                json!({
                    "token": self.setup_token,
                    "name": "Asha Rao",
                    "email": "asha@example.com",
                    "password": PASSWORD,
                }),
            )
            .await;
        assert_eq!(r.status, 200, "{}", r.body);
        let cookie = r.cookie().expect("owner cookie");
        let me = self.get("/api/auth/me", Some(&cookie), &[]).await;
        assert_eq!(me.status, 200, "{}", me.body);
        let uid = me.json()["user"]["id"].as_str().unwrap().to_string();
        (cookie, uid)
    }

    async fn create_project(&self, cookie: &str, key: &str) -> String {
        let r = self
            .post_json("/api/projects", Some(cookie), json!({ "name": format!("Project {key}"), "key": key }))
            .await;
        assert_eq!(r.status, 200, "{}", r.body);
        r.json()["id"].as_str().unwrap().to_string()
    }

    async fn join_member(&self, owner: &str, name: &str, email: &str) -> (String, String) {
        let inv = self.post_json("/api/admin/invites", Some(owner), json!({ "role": "member", "email": email })).await;
        assert_eq!(inv.status, 200, "{}", inv.body);
        let token = inv.json()["link"].as_str().unwrap().split("#invite=").nth(1).unwrap().to_string();
        let acc = self
            .post_json(
                "/api/auth/invite/accept",
                None,
                json!({ "token": token, "name": name, "email": email, "password": PASSWORD }),
            )
            .await;
        assert_eq!(acc.status, 200, "{}", acc.body);
        let cookie = acc.cookie().expect("member cookie");
        let uid = acc.json()["user_id"].as_str().unwrap().to_string();
        (cookie, uid)
    }

    /// Drives OAuth consent + PKCE exchange for a signed-in member and returns
    /// `(access_token, refresh_token, grant_id)`.
    async fn oauth_connect(
        &self,
        cookie: &str,
        client_id: &str,
        redirect: &str,
        write: bool,
    ) -> (String, String, String) {
        let (verifier, challenge) = pkce();
        let query = form_encode(&[
            ("response_type", "code"),
            ("client_id", client_id),
            ("redirect_uri", redirect),
            ("code_challenge", &challenge),
            ("code_challenge_method", "S256"),
            ("scope", "read write"),
            ("resource", MCP_URL),
            ("state", "st-123"),
        ]);
        let page = self.get(&format!("/oauth/consent?{query}"), Some(cookie), &[]).await;
        assert_eq!(page.status, 200, "{}", page.body);
        let req_id = hidden_request(&page.body);
        let mut form = vec![("request", req_id.as_str()), ("decision", "allow")];
        if write {
            form.push(("write", "yes"));
        }
        let ans = self.post_form("/oauth/consent", Some(cookie), &[("Origin", ISSUER)], &form).await;
        assert_eq!(ans.status, 303, "{}", ans.body);
        let loc = ans.header("location").expect("redirect location");
        let code = query_param(loc, "code").expect("code in redirect");
        assert_eq!(query_param(loc, "state").as_deref(), Some("st-123"));
        assert_eq!(query_param(loc, "iss").as_deref(), Some(ISSUER));
        let tok = self
            .post_form(
                "/oauth/token",
                None,
                &[],
                &[
                    ("grant_type", "authorization_code"),
                    ("code", &code),
                    ("redirect_uri", redirect),
                    ("client_id", client_id),
                    ("code_verifier", &verifier),
                    ("resource", MCP_URL),
                ],
            )
            .await;
        assert_eq!(tok.status, 200, "{}", tok.body);
        let body = tok.json();
        let access = body["access_token"].as_str().unwrap().to_string();
        let refresh = body["refresh_token"].as_str().unwrap().to_string();
        let conns = self.get("/api/ai/connections", Some(cookie), &[]).await;
        assert_eq!(conns.status, 200, "{}", conns.body);
        let grant_id = conns.json()["connections"][0]["id"].as_str().unwrap().to_string();
        (access, refresh, grant_id)
    }
}

fn pct(s: &str) -> String {
    let mut out = String::new();
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

fn form_encode(fields: &[(&str, &str)]) -> String {
    fields.iter().map(|(k, v)| format!("{}={}", pct(k), pct(v))).collect::<Vec<_>>().join("&")
}

fn hidden_request(html: &str) -> String {
    let marker = "name=\"request\" value=\"";
    let rest = html.split_once(marker).expect("hidden request input").1;
    rest.split_once('"').unwrap().0.to_string()
}

fn pct_decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%'
            && i + 2 < b.len()
            && let Ok(v) = u8::from_str_radix(&s[i + 1..i + 3], 16)
        {
            out.push(v);
            i += 3;
            continue;
        }
        out.push(if b[i] == b'+' { b' ' } else { b[i] });
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn query_param(url: &str, name: &str) -> Option<String> {
    let q = url.split_once('?')?.1;
    for pair in q.split('&') {
        let (k, v) = pair.split_once('=')?;
        if k == name {
            return Some(pct_decode(v));
        }
    }
    None
}

fn mcp_call(id: i64, name: &str, arguments: Value) -> Value {
    json!({
        "jsonrpc": "2.0",
        "id": id,
        "method": "tools/call",
        "params": {
            "name": name,
            "arguments": arguments,
            "_meta": {
                "io.modelcontextprotocol/protocolVersion": "2026-07-28",
                "io.modelcontextprotocol/clientInfo": { "name": "claude-test", "version": "1" },
                "io.modelcontextprotocol/clientCapabilities": {}
            }
        }
    })
}

fn totp_now(secret_b32: &str) -> String {
    let secret = crypto::unbase32(secret_b32).unwrap();
    crypto::totp_at(&secret, crypto::totp_step(chrono::Utc::now().timestamp()))
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn full_flow_from_discovery_to_logged_mcp_write_with_two_factor() {
    let s = LiveServer::start_https().await;
    let (owner, _owner_id) = s.setup_owner().await;
    let _web = s.create_project(&owner, "WEB").await;
    let (ben_cookie, ben_id) = s.join_member(&owner, "Ben Novak", "ben@example.com").await;

    // Turn on two-factor for Ben so we verify SignInGate requires the second factor.
    let setup_2fa = s.post_json("/api/auth/two-factor/setup", Some(&ben_cookie), json!({})).await;
    assert_eq!(setup_2fa.status, 200, "{}", setup_2fa.body);
    let totp_secret = setup_2fa.json()["secret"].as_str().unwrap().to_string();
    let en =
        s.post_json("/api/auth/two-factor/enable", Some(&ben_cookie), json!({ "code": totp_now(&totp_secret) })).await;
    assert_eq!(en.status, 200, "{}", en.body);
    let recovery_code = en.json()["recovery_codes"][0].as_str().unwrap().to_string();

    // 1. Unauthenticated /mcp returns 401 with WWW-Authenticate pointing at resource metadata.
    let unauth = s.mcp(None, mcp_call(1, "list_projects", json!({}))).await;
    assert_eq!(unauth.status, 401, "{}", unauth.body);
    let www = unauth.header("www-authenticate").expect("WWW-Authenticate on 401");
    assert!(
        www.contains("resource_metadata=\"https://plan.example.com/.well-known/oauth-protected-resource/mcp\""),
        "{www}"
    );

    // 2. Discovery metadata documents.
    let prm = s.get("/.well-known/oauth-protected-resource/mcp", None, &[("Origin", "https://claude.ai")]).await;
    assert_eq!(prm.status, 200, "{}", prm.body);
    assert_eq!(prm.header("access-control-allow-origin"), Some("*"));
    assert_eq!(prm.header("cross-origin-resource-policy"), None);
    assert_eq!(prm.json()["resource"], MCP_URL);
    assert_eq!(prm.json()["authorization_servers"], json!([ISSUER]));

    let asm = s.get("/.well-known/oauth-authorization-server", None, &[]).await;
    assert_eq!(asm.status, 200, "{}", asm.body);
    assert_eq!(asm.json()["client_id_metadata_document_supported"], json!(true));
    assert!(asm.json().get("registration_endpoint").is_none());
    assert_eq!(asm.json()["token_endpoint_auth_methods_supported"], json!(["none"]));

    // 3. Connect facts report oauth: true.
    let connect = s.get("/api/ai/connect", Some(&ben_cookie), &[]).await;
    assert_eq!(connect.status, 200, "{}", connect.body);
    assert_eq!(connect.json()["oauth"], json!(true));
    assert_eq!(connect.json()["mcp_url"], json!(MCP_URL));

    // 4. Signed-out authorize hands over to consent; signed-out consent redirects to /signin?next=...
    //    No CIMD fetch happens before a full sign-in.
    let redirect = s.cimd.url("/callback");
    let client_id = s.cimd.serve_claude("/client.json", &redirect);
    let (verifier, challenge) = pkce();
    let query = form_encode(&[
        ("response_type", "code"),
        ("client_id", &client_id),
        ("redirect_uri", &redirect),
        ("code_challenge", &challenge),
        ("code_challenge_method", "S256"),
        ("scope", "read write"),
        ("resource", MCP_URL),
        ("state", "xyz"),
    ]);
    let hop = s.get(&format!("/oauth/authorize?{query}"), None, &[]).await;
    assert_eq!(hop.status, 200);
    assert!(hop.header("refresh").unwrap_or("").contains("/oauth/consent?"));
    assert_eq!(s.cimd.hits(), 0, "no fetch while signed out");

    let redir = s.get(&format!("/oauth/consent?{query}"), None, &[]).await;
    assert_eq!(redir.status, 303);
    let loc = redir.header("location").unwrap();
    assert!(loc.starts_with("/signin?next=%2Foauth%2Fconsent%3F"), "{loc}");
    assert_eq!(s.cimd.hits(), 0);

    // 5. Password-only session (2FA still owed) is NOT allowed to see consent.
    let pw = s.post_json("/api/auth/signin", None, json!({ "email": "ben@example.com", "password": PASSWORD })).await;
    assert_eq!(pw.status, 200, "{}", pw.body);
    assert_eq!(pw.json()["two_factor_required"], json!(true));
    let pending_cookie = pw.cookie().expect("2fa pending cookie");
    let blocked = s.get(&format!("/oauth/consent?{query}"), Some(&pending_cookie), &[]).await;
    assert_eq!(blocked.status, 303, "2FA owed must redirect to sign-in");
    assert_eq!(s.cimd.hits(), 0, "no fetch while 2FA is owed");

    // Complete 2FA (using a recovery code since the TOTP step was just used for enable) to get a full session cookie.
    let full = s.post_json("/api/auth/two-factor", Some(&pending_cookie), json!({ "code": recovery_code })).await;
    assert_eq!(full.status, 200, "{}", full.body);
    let full_cookie = full.cookie().unwrap_or(pending_cookie);

    // 6. Consent page renders with preserved CSP and Referrer-Policy: same-origin.
    let page = s.get(&format!("/oauth/consent?{query}"), Some(&full_cookie), &[]).await;
    assert_eq!(page.status, 200, "{}", page.body);
    assert_eq!(page.header("referrer-policy"), Some("same-origin"));
    let csp = page.header("content-security-policy").unwrap_or("");
    assert!(csp.contains(&format!("form-action 'self' https://{HOST}:{}", s.cimd.addr.port())), "{csp}");
    assert_eq!(s.cimd.hits(), 1);

    // 7. Submit Allow -> exchange code -> call /mcp to create a task.
    let req_id = hidden_request(&page.body);
    let allow = s
        .post_form(
            "/oauth/consent",
            Some(&full_cookie),
            &[("Origin", ISSUER)],
            &[("request", &req_id), ("decision", "allow"), ("write", "yes")],
        )
        .await;
    assert_eq!(allow.status, 303, "{}", allow.body);
    let back = allow.header("location").unwrap();
    let code = query_param(back, "code").expect("authorization code");
    assert_eq!(query_param(back, "iss").as_deref(), Some(ISSUER));

    let tok = s
        .post_form(
            "/oauth/token",
            None,
            &[],
            &[
                ("grant_type", "authorization_code"),
                ("code", &code),
                ("redirect_uri", &redirect),
                ("client_id", &client_id),
                ("code_verifier", &verifier),
                ("resource", MCP_URL),
            ],
        )
        .await;
    assert_eq!(tok.status, 200, "{}", tok.body);
    let access = tok.json()["access_token"].as_str().unwrap().to_string();
    let refresh = tok.json()["refresh_token"].as_str().unwrap().to_string();
    assert!(access.starts_with("crwo_"));
    assert!(refresh.starts_with("crwr_"));

    let created = s
        .mcp(
            Some(&access),
            mcp_call(2, "create_task", json!({ "project": "WEB", "title": "OAuth logged task", "assignee": "me" })),
        )
        .await;
    assert_eq!(created.status, 200, "{}", created.body);
    let text = created.json()["result"]["content"][0]["text"].as_str().unwrap().to_string();
    assert!(text.contains("WEB-1"), "{text}");

    // 8. Verify activity log: actor = Ben, via = mcp, agent = Claude (cimd.test), no secrets anywhere.
    let db = s.db();
    let (actor_id, via, agent): (Option<String>, String, Option<String>) = db
        .query_row(
            "SELECT actor_id, via, agent FROM activity_event WHERE entity_type = 'task' AND action = 'created' ORDER BY seq DESC LIMIT 1",
            [],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .unwrap();
    assert_eq!(actor_id.as_deref(), Some(ben_id.as_str()));
    assert_eq!(via, "mcp");
    assert_eq!(agent.as_deref(), Some(&format!("Claude ({HOST})") as &str));

    // ApiToken row is linked with source=oauth, channel=http, unusable token_hash.
    let (tok_id, src, chan, hash): (String, String, String, String) = db
        .query_row("SELECT id, source, channel, token_hash FROM api_token WHERE user_id = ?1", [&ben_id], |r| {
            Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?))
        })
        .unwrap();
    assert_eq!(src, "oauth");
    assert_eq!(chan, "http");
    assert_eq!(hash, format!("oauth:{tok_id}"));

    // No secret in activity_event.
    let events_dump: String =
        db.query_row("SELECT group_concat(changes, ' ') FROM activity_event", [], |r| r.get(0)).unwrap();
    for secret in [&access, &refresh, &code, &req_id] {
        assert!(!events_dump.contains(secret), "secret leaked in activity_event");
    }

    // 9. Personal HTTP tokens still work alongside OAuth on /mcp.
    let made = s
        .post_json(
            "/api/ai/tokens",
            Some(&full_cookie),
            json!({ "name": "Script token", "access": "read_write", "channel": "http" }),
        )
        .await;
    assert_eq!(made.status, 200, "{}", made.body);
    let personal = made.json()["secret"].as_str().unwrap().to_string();
    let list = s.mcp(Some(&personal), mcp_call(3, "list_projects", json!({}))).await;
    assert_eq!(list.status, 200, "{}", list.body);
    assert!(list.body.contains("WEB"), "{}", list.body);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn read_only_grant_gets_403_insufficient_scope() {
    let s = LiveServer::start_https().await;
    let (owner, _) = s.setup_owner().await;
    let _web = s.create_project(&owner, "WEB").await;
    let redirect = s.cimd.url("/cb");
    let client_id = s.cimd.serve_claude("/ro.json", &redirect);

    let (access, _, _) = s.oauth_connect(&owner, &client_id, &redirect, false).await;

    // Reads work.
    let read_res = s.mcp(Some(&access), mcp_call(1, "list_projects", json!({}))).await;
    assert_eq!(read_res.status, 200, "{}", read_res.body);
    assert!(read_res.body.contains("WEB"));

    // Writes get 403 with WWW-Authenticate: ... error="insufficient_scope" ...
    let write_res =
        s.mcp(Some(&access), mcp_call(2, "create_task", json!({ "project": "WEB", "title": "Should fail" }))).await;
    assert_eq!(write_res.status, 403, "{}", write_res.body);
    let www = write_res.header("www-authenticate").expect("WWW-Authenticate on 403");
    assert!(www.contains("insufficient_scope"), "{www}");
    assert!(www.contains("write"), "{www}");

    let count: i64 = s.db().query_row("SELECT count(*) FROM task", [], |r| r.get(0)).unwrap();
    assert_eq!(count, 0);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn revoking_one_member_cuts_off_only_that_member() {
    let s = LiveServer::start_https().await;
    let (owner, owner_id) = s.setup_owner().await;
    let _web = s.create_project(&owner, "WEB").await;
    let (ben, ben_id) = s.join_member(&owner, "Ben Novak", "ben@example.com").await;

    let redirect = s.cimd.url("/cb");
    let client_id = s.cimd.serve_claude("/team.json", &redirect);

    let (asha_tok, _, _asha_grant) = s.oauth_connect(&owner, &client_id, &redirect, true).await;
    let (ben_tok, ben_refresh, ben_grant) = s.oauth_connect(&ben, &client_id, &redirect, true).await;

    // Both write a task under their own identity.
    let r1 =
        s.mcp(Some(&asha_tok), mcp_call(1, "create_task", json!({ "project": "WEB", "title": "Asha task" }))).await;
    assert_eq!(r1.status, 200, "{}", r1.body);
    let r2 = s.mcp(Some(&ben_tok), mcp_call(2, "create_task", json!({ "project": "WEB", "title": "Ben task" }))).await;
    assert_eq!(r2.status, 200, "{}", r2.body);

    let actors: Vec<String> = {
        let db = s.db();
        let mut st = db
            .prepare(
                "SELECT actor_id FROM activity_event WHERE entity_type = 'task' AND action = 'created' ORDER BY seq",
            )
            .unwrap();
        st.query_map([], |r| r.get(0)).unwrap().map(|r| r.unwrap()).collect()
    };
    assert_eq!(actors, vec![owner_id, ben_id]);

    // Admin lists all connections and disconnects only Ben's.
    let all = s.get("/api/admin/connections", Some(&owner), &[]).await;
    assert_eq!(all.status, 200, "{}", all.body);
    assert_eq!(all.json()["connections"].as_array().unwrap().len(), 2);

    let disc = s.post_json(&format!("/api/admin/connections/{ben_grant}/disconnect"), Some(&owner), json!({})).await;
    assert_eq!(disc.status, 200, "{}", disc.body);

    // Ben is cut off immediately on /mcp and on /oauth/token refresh.
    let ben_call = s.mcp(Some(&ben_tok), mcp_call(3, "list_projects", json!({}))).await;
    assert_eq!(ben_call.status, 401, "{}", ben_call.body);
    assert!(ben_call.header("www-authenticate").unwrap_or("").contains("resource_metadata="));

    let ben_ref = s
        .post_form(
            "/oauth/token",
            None,
            &[],
            &[
                ("grant_type", "refresh_token"),
                ("refresh_token", &ben_refresh),
                ("client_id", &client_id),
                ("resource", MCP_URL),
            ],
        )
        .await;
    assert_eq!(ben_ref.status, 400, "{}", ben_ref.body);
    assert_eq!(ben_ref.json()["error"], "invalid_grant");

    // Asha keeps working.
    let asha_call = s.mcp(Some(&asha_tok), mcp_call(4, "list_projects", json!({}))).await;
    assert_eq!(asha_call.status, 200, "{}", asha_call.body);
    assert!(asha_call.body.contains("WEB"));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn disabling_a_member_and_revoke_all_cut_off_grants_immediately() {
    let s = LiveServer::start_https().await;
    let (owner, _) = s.setup_owner().await;
    let _web = s.create_project(&owner, "WEB").await;
    let (ben, ben_id) = s.join_member(&owner, "Ben Novak", "ben@example.com").await;

    let redirect = s.cimd.url("/cb");
    let client_id = s.cimd.serve_claude("/disable.json", &redirect);

    let (asha_tok, _, _) = s.oauth_connect(&owner, &client_id, &redirect, true).await;
    let (ben_tok, ben_refresh, ben_grant) = s.oauth_connect(&ben, &client_id, &redirect, true).await;

    // Disable Ben -> grant and api_token revoked immediately.
    let dis = s.post_json(&format!("/api/admin/users/{ben_id}/disable"), Some(&owner), json!({})).await;
    assert_eq!(dis.status, 200, "{}", dis.body);

    let ben_call = s.mcp(Some(&ben_tok), mcp_call(1, "list_projects", json!({}))).await;
    assert_eq!(ben_call.status, 401, "{}", ben_call.body);
    let ben_ref = s
        .post_form(
            "/oauth/token",
            None,
            &[],
            &[
                ("grant_type", "refresh_token"),
                ("refresh_token", &ben_refresh),
                ("client_id", &client_id),
                ("resource", MCP_URL),
            ],
        )
        .await;
    assert_eq!(ben_ref.status, 400, "{}", ben_ref.body);

    let (g_rev, t_rev): (Option<String>, Option<String>) = s
        .db()
        .query_row(
            "SELECT g.revoked_at, t.revoked_at FROM oauth_grant g JOIN api_token t ON t.id = g.api_token_id WHERE g.id = ?1",
            [&ben_grant],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .unwrap();
    assert!(g_rev.is_some() && t_rev.is_some(), "both grant and api_token rows marked revoked");

    // Asha still works until "Revoke every API token and calendar link".
    assert_eq!(s.mcp(Some(&asha_tok), mcp_call(2, "list_projects", json!({}))).await.status, 200);

    let rev_all = s.post_json("/api/admin/restore/revoke-tokens", Some(&owner), json!({})).await;
    assert_eq!(rev_all.status, 200, "{}", rev_all.body);
    assert_eq!(s.mcp(Some(&asha_tok), mcp_call(3, "list_projects", json!({}))).await.status, 401);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn no_oauth_on_plain_http_or_lan_host() {
    for (url, insecure) in [
        ("http://127.0.0.1:24101", false),
        ("https://192.168.1.25", false),
        ("https://crewline.local", false),
        ("http://plan.example.com", true),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let cfg = ServerConfig::from_input(&Input {
            public_url: Some(url),
            bind: Some("127.0.0.1:24101"),
            trusted_proxies: None,
            allow_insecure_http: insecure,
            backup_hour: None,
        })
        .unwrap();
        let app = serve::open_app(dir.path(), cfg.clone(), false).unwrap();
        assert!(oauth::engine(&app).is_none(), "OAuth must NOT run on {url}");
        let listener = bind_low_port().await;
        let addr = listener.local_addr().unwrap();
        let router = serve::router(app);
        tokio::spawn(async move {
            let _ = axum::serve(listener, router.into_make_service_with_connect_info::<SocketAddr>()).await;
        });
        let unauth = http_req(
            addr,
            &cfg.authority,
            "POST",
            "/mcp",
            &[("Accept", "application/json, text/event-stream"), ("Content-Type", "application/json")],
            Some("{}"),
        )
        .await;
        assert_eq!(unauth.status, 401);
        assert!(
            !unauth.header("www-authenticate").unwrap_or("").contains("resource_metadata="),
            "no OAuth discovery on {url}: {:?}",
            unauth.header("www-authenticate")
        );
        let asm = http_req(addr, &cfg.authority, "GET", "/.well-known/oauth-authorization-server", &[], None).await;
        assert!(!asm.body.contains("client_id_metadata_document_supported"), "no OAuth metadata served on {url}");
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn rate_limits_on_oauth_token_and_revoke_protect_anthropic_ranges() {
    let s = LiveServer::start_https().await;
    let (owner, _) = s.setup_owner().await;
    let redirect = s.cimd.url("/cb");
    let client_id = s.cimd.serve_claude("/rl.json", &redirect);
    let (_access, refresh, _) = s.oauth_connect(&owner, &client_id, &redirect, true).await;

    let bogus_refresh = format!("crwr_{}", "a".repeat(64));
    // 20 failed token checks from a normal client IP hit the per-address ban.
    for i in 0..20 {
        let r = s
            .post_form(
                "/oauth/token",
                None,
                &[("X-Forwarded-For", "203.0.113.42")],
                &[
                    ("grant_type", "refresh_token"),
                    ("refresh_token", &bogus_refresh),
                    ("client_id", &client_id),
                    ("resource", MCP_URL),
                ],
            )
            .await;
        assert_eq!(r.status, 400, "attempt {i}: {}", r.body);
    }
    // The 21st request (even on /oauth/revoke) is banned with 429 + Retry-After.
    let banned =
        s.post_form("/oauth/revoke", None, &[("X-Forwarded-For", "203.0.113.42")], &[("token", &bogus_refresh)]).await;
    assert_eq!(banned.status, 429, "{}", banned.body);
    assert!(banned.header("retry-after").is_some());

    // Anthropic connector range: failures never ban valid token operations.
    for _ in 0..25 {
        let r = s
            .post_form("/oauth/revoke", None, &[("X-Forwarded-For", "160.79.104.10")], &[("token", &bogus_refresh)])
            .await;
        assert_eq!(r.status, 200, "{}", r.body);
    }
    let ok_refresh = s
        .post_form(
            "/oauth/token",
            None,
            &[("X-Forwarded-For", "160.79.104.10")],
            &[
                ("grant_type", "refresh_token"),
                ("refresh_token", &refresh),
                ("client_id", &client_id),
                ("resource", MCP_URL),
            ],
        )
        .await;
    assert_eq!(ok_refresh.status, 200, "Anthropic range is never banned: {}", ok_refresh.body);
}
