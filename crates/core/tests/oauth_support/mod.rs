#![allow(dead_code)]
//! Shared pieces of the OAuth tests: a fake client host serving metadata
//! documents over real TLS on 127.0.0.1, a fake sign-in gate, a recording
//! ApiToken link, and helpers to drive the engine's router.
//!
//! The fake host is reachable only through the SSRF guard's test override
//! (the `oauth-test-override` feature, which only the core's own tests
//! turn on): one exact loopback socket address, one extra trusted root, and
//! the name `cimd.test` answered from a fixed list instead of DNS.

use std::collections::HashMap;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::Router;
use axum::body::Body;
use axum::http::{HeaderMap, Request, StatusCode, header};
use rcgen::{BasicConstraints, CertificateParams, DnType, IsCa, Issuer, KeyPair, KeyUsagePurpose};
use rustls::pki_types::{PrivateKeyDer, PrivatePkcs8KeyDer};
use serde_json::{Value, json};
use teambrew_core::clock;
use teambrew_core::features::oauth::{
    self, ApiTokenLink, FetchPolicy, LinkedGrant, Member, OAuthConfig, OAuthEngine, Session, SignInGate,
};
use teambrew_core::service::{Actor, Change, Service, W, fields};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use tower::ServiceExt;

/// The name the fake client host answers to.
pub const HOST: &str = "cimd.test";
/// The server the engine runs for.
pub const ISSUER: &str = "https://plan.example.com";
pub const MCP: &str = "https://plan.example.com/mcp";

// ------------------------------------------------------------ certificates

/// A throwaway root and a leaf it signed for `names`.
pub struct TestTls {
    pub root_der: Vec<u8>,
    pub server: Arc<rustls::ServerConfig>,
}

pub fn test_tls(names: &[&str]) -> TestTls {
    let root_key = KeyPair::generate().unwrap();
    let mut root = CertificateParams::new(Vec::<String>::new()).unwrap();
    root.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
    root.distinguished_name.push(DnType::CommonName, "Teambrew OAuth test root");
    root.key_usages = vec![KeyUsagePurpose::KeyCertSign, KeyUsagePurpose::CrlSign, KeyUsagePurpose::DigitalSignature];
    let root_cert = root.self_signed(&root_key).unwrap();
    let issuer = Issuer::new(root, root_key);
    let leaf_key = KeyPair::generate().unwrap();
    let mut leaf = CertificateParams::new(names.iter().map(|s| s.to_string()).collect::<Vec<_>>()).unwrap();
    leaf.distinguished_name.push(DnType::CommonName, names[0]);
    let leaf_cert = leaf.signed_by(&leaf_key, &issuer).unwrap();
    let key = PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(leaf_key.serialize_der()));
    #[allow(deprecated)]
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let server = rustls::ServerConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .unwrap()
        .with_no_client_auth()
        .with_single_cert(vec![leaf_cert.der().clone()], key)
        .unwrap();
    TestTls { root_der: root_cert.der().to_vec(), server: Arc::new(server) }
}

// ---------------------------------------------------------- the fake host

/// One canned answer of the fake host.
#[derive(Clone, Debug)]
pub struct Reply {
    pub status: u16,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
    /// Send the body chunked, with no Content-Length.
    pub chunked: bool,
    /// Never answer.
    pub stall: bool,
}

impl Reply {
    pub fn json(body: impl Into<Vec<u8>>) -> Reply {
        Reply {
            status: 200,
            headers: vec![("Content-Type".into(), "application/json".into())],
            body: body.into(),
            chunked: false,
            stall: false,
        }
    }

    pub fn status(status: u16) -> Reply {
        Reply { status, headers: Vec::new(), body: Vec::new(), chunked: false, stall: false }
    }

    pub fn redirect(status: u16, location: &str) -> Reply {
        Reply { headers: vec![("Location".into(), location.into())], ..Reply::status(status) }
    }

    pub fn header(mut self, k: &str, v: &str) -> Reply {
        self.headers.retain(|(h, _)| !h.eq_ignore_ascii_case(k));
        self.headers.push((k.into(), v.into()));
        self
    }
}

/// A client's web host on 127.0.0.1, serving canned answers over TLS with a
/// certificate for `cimd.test` and 127.0.0.1 from a throwaway root.
pub struct FakeHost {
    pub addr: SocketAddr,
    pub root_der: Vec<u8>,
    routes: Arc<Mutex<HashMap<String, Reply>>>,
    /// The head of every request that arrived, in order.
    pub requests: Arc<Mutex<Vec<String>>>,
    /// Every TCP connection accepted, TLS or not.
    pub connections: Arc<AtomicUsize>,
}

async fn read_head<S: tokio::io::AsyncRead + Unpin>(s: &mut S) -> Option<String> {
    let mut buf = Vec::new();
    let mut b = [0u8; 1024];
    while !buf.windows(4).any(|w| w == b"\r\n\r\n") {
        let n = s.read(&mut b).await.ok()?;
        if n == 0 || buf.len() > 16 * 1024 {
            return None;
        }
        buf.extend_from_slice(&b[..n]);
    }
    Some(String::from_utf8_lossy(&buf).into_owned())
}

async fn answer<S: tokio::io::AsyncWrite + Unpin>(s: &mut S, r: &Reply) {
    if r.stall {
        tokio::time::sleep(Duration::from_secs(60)).await;
        return;
    }
    let mut head = format!("HTTP/1.1 {} Test\r\nConnection: close\r\n", r.status);
    for (k, v) in &r.headers {
        head.push_str(&format!("{k}: {v}\r\n"));
    }
    if r.chunked {
        head.push_str("Transfer-Encoding: chunked\r\n\r\n");
        let _ = s.write_all(head.as_bytes()).await;
        for c in r.body.chunks(1000) {
            let _ = s.write_all(format!("{:x}\r\n", c.len()).as_bytes()).await;
            let _ = s.write_all(c).await;
            let _ = s.write_all(b"\r\n").await;
        }
        let _ = s.write_all(b"0\r\n\r\n").await;
    } else {
        if !r.headers.iter().any(|(k, _)| k.eq_ignore_ascii_case("content-length")) {
            head.push_str(&format!("Content-Length: {}\r\n", r.body.len()));
        }
        head.push_str("\r\n");
        let _ = s.write_all(head.as_bytes()).await;
        let _ = s.write_all(&r.body).await;
    }
    let _ = s.flush().await;
    let _ = s.shutdown().await;
}

impl FakeHost {
    pub async fn start() -> FakeHost {
        let tls = test_tls(&[HOST, "127.0.0.1"]);
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
        let addr = listener.local_addr().unwrap();
        let routes: Arc<Mutex<HashMap<String, Reply>>> = Arc::default();
        let requests: Arc<Mutex<Vec<String>>> = Arc::default();
        let connections = Arc::new(AtomicUsize::new(0));
        let acceptor = tokio_rustls::TlsAcceptor::from(tls.server.clone());
        let (r2, q2, c2) = (routes.clone(), requests.clone(), connections.clone());
        tokio::spawn(async move {
            loop {
                let Ok((tcp, _)) = listener.accept().await else { return };
                c2.fetch_add(1, Ordering::SeqCst);
                let (acceptor, routes, requests) = (acceptor.clone(), r2.clone(), q2.clone());
                tokio::spawn(async move {
                    let Ok(mut s) = acceptor.accept(tcp).await else { return };
                    let Some(head) = read_head(&mut s).await else { return };
                    let path = head.split(' ').nth(1).unwrap_or("").to_string();
                    requests.lock().unwrap().push(head);
                    let reply = routes.lock().unwrap().get(&path).cloned().unwrap_or(Reply::status(404));
                    answer(&mut s, &reply).await;
                });
            }
        });
        FakeHost { addr, root_der: tls.root_der, routes, requests, connections }
    }

    pub fn serve(&self, path: &str, reply: Reply) {
        self.routes.lock().unwrap().insert(path.into(), reply);
    }

    /// https://cimd.test:<port><path>
    pub fn url(&self, path: &str) -> String {
        format!("https://{HOST}:{}{path}", self.addr.port())
    }

    /// The fetch policy that can reach this host, and nothing else private.
    pub fn policy(&self) -> FetchPolicy {
        FetchPolicy::with_test_override(self.addr, self.root_der.clone())
            .with_test_host(HOST, &[IpAddr::V4(Ipv4Addr::LOCALHOST)])
    }

    /// How many requests asked for `path`.
    pub fn hits(&self, path: &str) -> usize {
        self.requests.lock().unwrap().iter().filter(|h| h.split(' ').nth(1) == Some(path)).count()
    }

    pub fn request_count(&self) -> usize {
        self.requests.lock().unwrap().len()
    }
}

/// A plain TCP listener that only counts who connects: stands for a private
/// service an attacker would like the server to reach.
pub struct Canary {
    pub addr: SocketAddr,
    pub connections: Arc<AtomicUsize>,
}

impl Canary {
    pub async fn start() -> Canary {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
        let addr = listener.local_addr().unwrap();
        let connections = Arc::new(AtomicUsize::new(0));
        let c = connections.clone();
        tokio::spawn(async move {
            while let Ok((s, _)) = listener.accept().await {
                c.fetch_add(1, Ordering::SeqCst);
                drop(s);
            }
        });
        Canary { addr, connections }
    }

    pub fn count(&self) -> usize {
        self.connections.load(Ordering::SeqCst)
    }
}

// -------------------------------------------------------- client documents

/// A claude.ai-like web client: its document and its callback on its own origin.
pub fn web_client_doc(host: &FakeHost, path: &str) -> Value {
    json!({
        "client_id": host.url(path),
        "client_name": "Claude",
        "client_uri": host.url("/"),
        "redirect_uris": [host.url("/api/mcp/auth_callback")],
        "grant_types": ["authorization_code", "refresh_token", "urn:ietf:params:oauth:grant-type:jwt-bearer"],
        "response_types": ["code"],
        "token_endpoint_auth_method": "none"
    })
}

/// A Claude Code-like native client with loopback redirects on any port.
pub fn native_client_doc(host: &FakeHost, path: &str) -> Value {
    json!({
        "client_id": host.url(path),
        "client_name": "Claude Code",
        "redirect_uris": ["http://localhost/callback", "http://127.0.0.1/callback"],
        "grant_types": ["authorization_code", "refresh_token"],
        "response_types": ["code"],
        "application_type": "native",
        "token_endpoint_auth_method": "none"
    })
}

// ---------------------------------------------------------------- sign-in

/// Sign-in for tests: the cookie `sid=<user id>` is that member, signed in;
/// `sid=2fa` has a password but owes the second factor.
pub struct FakeGate;

impl SignInGate for FakeGate {
    fn session(&self, svc: &Service, headers: &HeaderMap) -> teambrew_core::Result<Session> {
        let sid = headers
            .get_all(header::COOKIE)
            .iter()
            .filter_map(|v| v.to_str().ok())
            .flat_map(|v| v.split(';'))
            .find_map(|c| c.trim().strip_prefix("sid=").map(str::to_string));
        let Some(sid) = sid else { return Ok(Session::SignedOut) };
        if sid == "2fa" {
            return Ok(Session::NeedsTwoFactor);
        }
        let name: Option<String> = svc.store().read(|c| {
            Ok(c.query_row(
                "SELECT name FROM user WHERE id = ?1 AND disabled = 0 AND deleted_at IS NULL",
                [&sid],
                |r| r.get(0),
            )
            .ok())
        })?;
        Ok(match name {
            Some(name) => Session::SignedIn(Member { user_id: sid, name }),
            None => Session::SignedOut,
        })
    }

    fn sign_in_url(&self, next: &str) -> String {
        format!("/signin?next={}", pct(next))
    }
}

/// An ApiToken link that writes nothing and remembers what it was told,
/// using the grant's id as the row id (as hooks.rs recommends).
#[derive(Default)]
pub struct RecordingLink {
    pub made: Mutex<Vec<LinkedGrant>>,
    pub revoked: Mutex<Vec<(String, String)>>,
}

impl ApiTokenLink for RecordingLink {
    fn grant_made(&self, _w: &mut W<'_>, grant: &LinkedGrant) -> teambrew_core::Result<Option<String>> {
        self.made.lock().unwrap().push(grant.clone());
        Ok(Some(grant.grant_id.clone()))
    }

    fn grant_revoked(&self, _w: &mut W<'_>, api_token_id: &str, reason: &str) -> teambrew_core::Result<()> {
        self.revoked.lock().unwrap().push((api_token_id.into(), reason.into()));
        Ok(())
    }
}

// -------------------------------------------------------------- workspace

/// Adds a member who can sign in, through the one write path.
pub fn add_member(svc: &Service, actor: &Actor, name: &str) -> String {
    let name = name.to_string();
    svc.command(actor, None, move |w| {
        let id = clock::new_id();
        let user = json!({ "name": name, "colour": "#CFE0D8", "timezone": "UTC" }).as_object().cloned().unwrap();
        let access = json!({ "role": "member", "can_sign_in": true, "disabled": false }).as_object().cloned().unwrap();
        let mut row = user.clone();
        row.extend(access.clone());
        fields::insert(
            w.tx,
            "user",
            &fields::logged_columns("user"),
            &row,
            &[
                ("id", id.clone().into()),
                ("workspace_id", w.workspace_id.clone().into()),
                ("created_at", w.at.clone().into()),
                ("updated_at", w.at.clone().into()),
            ],
        )?;
        w.event("user", &id, None, "created", &fields::created(fields::USER, &user))?;
        w.event("user_access", &id, None, "updated", &fields::created(fields::USER_ACCESS, &access))?;
        Ok(id)
    })
    .unwrap()
}

/// Disables a member, through the one write path.
pub fn disable(svc: &Service, actor: &Actor, user_id: &str) {
    let id = user_id.to_string();
    svc.command(actor, None, move |w| {
        let ch = [Change { field: "disabled".into(), old: json!(false), new: json!(true) }];
        fields::apply(w.tx, "user", fields::USER_ACCESS, &id, &ch, &w.at.clone())?;
        w.event("user_access", &id, None, "updated", &ch)?;
        Ok(())
    })
    .unwrap()
}

// ----------------------------------------------------------------- engine

pub struct Rig {
    pub ws: crate::common::Ws,
    pub svc: Arc<Service>,
    pub host: FakeHost,
    pub engine: Arc<OAuthEngine>,
    pub link: Arc<RecordingLink>,
    pub router: Router,
    /// The owner's id: a signed-in member.
    pub owner: String,
}

pub async fn rig() -> Rig {
    rig_with(|_| {}).await
}

/// A workspace, a fake client host serving a web and a native client, and
/// the engine for https://plan.example.com with the fake gate.
pub async fn rig_with(tune: impl FnOnce(&mut OAuthConfig)) -> Rig {
    rig_with_policy(tune, |p| p).await
}

/// As [`rig_with`], with the fetch policy changed too (more test names).
pub async fn rig_with_policy(
    tune: impl FnOnce(&mut OAuthConfig),
    policy: impl FnOnce(FetchPolicy) -> FetchPolicy,
) -> Rig {
    let ws = crate::common::workspace();
    let svc = Arc::new(Service::new(ws.svc.store_arc()));
    let host = FakeHost::start().await;
    host.serve("/claude.json", Reply::json(web_client_doc(&host, "/claude.json").to_string()));
    host.serve("/code.json", Reply::json(native_client_doc(&host, "/code.json").to_string()));
    let mut cfg = OAuthConfig::new(ISSUER).unwrap();
    tune(&mut cfg);
    let link = Arc::new(RecordingLink::default());
    let engine = OAuthEngine::new(
        cfg,
        oauth::fixed_service(svc.clone()),
        Arc::new(FakeGate),
        link.clone(),
        policy(host.policy()),
    )
    .unwrap();
    let router = oauth::routes::<()>(engine.clone());
    let owner = ws.owner.user_id.clone().unwrap();
    Rig { ws, svc, host, engine, link, router, owner }
}

// ------------------------------------------------------------------- HTTP

pub struct Resp {
    pub status: StatusCode,
    pub headers: HeaderMap,
    pub body: String,
}

impl Resp {
    pub fn json(&self) -> Value {
        serde_json::from_str(&self.body).unwrap_or_else(|e| panic!("not JSON ({e}): {}", self.body))
    }

    pub fn header(&self, name: &str) -> Option<String> {
        self.headers.get(name).map(|v| v.to_str().unwrap().to_string())
    }

    pub fn location(&self) -> String {
        self.header("location").unwrap_or_else(|| panic!("no Location: {} {}", self.status, self.body))
    }
}

pub async fn send(router: &Router, req: Request<Body>) -> Resp {
    let r = router.clone().oneshot(req).await.unwrap();
    let status = r.status();
    let headers = r.headers().clone();
    let body = axum::body::to_bytes(r.into_body(), 1 << 20).await.unwrap();
    Resp { status, headers, body: String::from_utf8_lossy(&body).into_owned() }
}

pub async fn get(router: &Router, uri: &str, cookie: Option<&str>) -> Resp {
    let mut b = Request::get(uri);
    if let Some(c) = cookie {
        b = b.header(header::COOKIE, c);
    }
    send(router, b.body(Body::empty()).unwrap()).await
}

pub async fn post_form(router: &Router, uri: &str, form: &[(&str, &str)], extra: &[(&str, &str)]) -> Resp {
    let body = form.iter().map(|(k, v)| format!("{k}={}", pct(v))).collect::<Vec<_>>().join("&");
    let mut b = Request::post(uri).header(header::CONTENT_TYPE, "application/x-www-form-urlencoded");
    for (k, v) in extra {
        b = b.header(*k, *v);
    }
    send(router, b.body(Body::from(body)).unwrap()).await
}

pub fn pct(s: &str) -> String {
    let mut out = String::new();
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.' | b'_' | b'~') {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

pub fn unpct(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' && i + 2 < b.len() {
            out.push(u8::from_str_radix(&s[i + 1..i + 3], 16).unwrap());
            i += 3;
        } else if b[i] == b'+' {
            out.push(b' ');
            i += 1;
        } else {
            out.push(b[i]);
            i += 1;
        }
    }
    String::from_utf8(out).unwrap()
}

/// The query parameters of a URL.
pub fn query_of(url: &str) -> HashMap<String, String> {
    let q = url.split_once('?').map(|x| x.1).unwrap_or("");
    q.split('&')
        .filter(|p| !p.is_empty())
        .map(|p| {
            let (k, v) = p.split_once('=').unwrap_or((p, ""));
            (unpct(k), unpct(v))
        })
        .collect()
}

// ------------------------------------------------------------------ flows

/// A PKCE pair: a verifier and its S256 challenge.
pub fn pkce() -> (String, String) {
    let verifier = format!("v{}", clock::new_id().replace('-', "")).repeat(2);
    let challenge = oauth::secrets::pkce_challenge(&verifier);
    (verifier, challenge)
}

/// The authorization request a client sends, as a path and query.
pub struct AuthRequest {
    pub client_id: String,
    pub redirect_uri: String,
    pub challenge: Option<String>,
    pub method: Option<String>,
    pub scope: Option<String>,
    pub state: Option<String>,
    pub resource: Option<String>,
    pub response_type: String,
}

impl AuthRequest {
    pub fn new(client_id: &str, redirect_uri: &str, challenge: &str) -> AuthRequest {
        AuthRequest {
            client_id: client_id.into(),
            redirect_uri: redirect_uri.into(),
            challenge: Some(challenge.into()),
            method: Some("S256".into()),
            scope: Some("read write".into()),
            state: Some("st-123".into()),
            resource: Some(MCP.into()),
            response_type: "code".into(),
        }
    }

    pub fn query(&self) -> String {
        let mut p: Vec<(&str, &str)> = vec![
            ("response_type", &self.response_type),
            ("client_id", &self.client_id),
            ("redirect_uri", &self.redirect_uri),
        ];
        for (k, v) in [
            ("code_challenge", &self.challenge),
            ("code_challenge_method", &self.method),
            ("scope", &self.scope),
            ("state", &self.state),
            ("resource", &self.resource),
        ] {
            if let Some(v) = v {
                p.push((k, v));
            }
        }
        p.iter().map(|(k, v)| format!("{k}={}", pct(v))).collect::<Vec<_>>().join("&")
    }

    pub fn consent_path(&self) -> String {
        format!("/oauth/consent?{}", self.query())
    }

    pub fn authorize_path(&self) -> String {
        format!("/oauth/authorize?{}", self.query())
    }
}

/// The consent page's single-use form id.
pub fn request_id(page: &str) -> String {
    let at = page.find("name=\"request\" value=\"").unwrap_or_else(|| panic!("no form id in: {page}"));
    let rest = &page[at + "name=\"request\" value=\"".len()..];
    rest[..rest.find('"').unwrap()].to_string()
}

/// What a browser sends with the consent form's POST. The pages say
/// `Referrer-Policy: same-origin`, under which a browser sends the page's
/// own origin, and Sec-Fetch-Site says the POST came from our own page.
/// (Under no-referrer it would send `Origin: null`: Fetch, "append a
/// request Origin header".)
pub const BROWSER_FORM_POST: &[(&str, &str)] = &[("origin", ISSUER), ("sec-fetch-site", "same-origin")];

/// Answers a consent page as the member with cookie `sid=<user>`, with the
/// headers a browser sends ([`BROWSER_FORM_POST`]).
pub async fn answer_consent(r: &Rig, user: &str, request: &str, decision: &str, write: bool) -> Resp {
    let mut form = vec![("request", request), ("decision", decision)];
    if write {
        form.push(("write", "yes"));
    }
    let cookie = format!("sid={user}");
    let mut extra = BROWSER_FORM_POST.to_vec();
    extra.push(("cookie", &cookie));
    post_form(&r.router, "/oauth/consent", &form, &extra).await
}

/// Signs `user` in through consent and returns the code on the redirect.
pub async fn get_code(r: &Rig, user: &str, req: &AuthRequest, write: bool) -> String {
    let page = get(&r.router, &req.consent_path(), Some(&format!("sid={user}"))).await;
    assert_eq!(page.status, StatusCode::OK, "{}", page.body);
    let id = request_id(&page.body);
    let back = answer_consent(r, user, &id, "allow", write).await;
    assert_eq!(back.status, StatusCode::SEE_OTHER, "{}", back.body);
    let q = query_of(&back.location());
    q.get("code").unwrap_or_else(|| panic!("no code in {}", back.location())).clone()
}

pub async fn redeem(r: &Rig, code: &str, client_id: &str, redirect_uri: &str, verifier: &str) -> Resp {
    post_form(
        &r.router,
        "/oauth/token",
        &[
            ("grant_type", "authorization_code"),
            ("code", code),
            ("client_id", client_id),
            ("redirect_uri", redirect_uri),
            ("code_verifier", verifier),
            ("resource", MCP),
        ],
        &[],
    )
    .await
}

pub async fn refresh(r: &Rig, refresh_token: &str, client_id: &str, scope: Option<&str>) -> Resp {
    let mut form = vec![
        ("grant_type", "refresh_token"),
        ("refresh_token", refresh_token),
        ("client_id", client_id),
        ("resource", MCP),
    ];
    if let Some(s) = scope {
        form.push(("scope", s));
    }
    post_form(&r.router, "/oauth/token", &form, &[]).await
}

/// The whole flow for `user` with the web client: tokens as JSON.
pub async fn connect(r: &Rig, user: &str, write: bool) -> Value {
    let client = r.host.url("/claude.json");
    let redirect = r.host.url("/api/mcp/auth_callback");
    let (verifier, challenge) = pkce();
    let req = AuthRequest::new(&client, &redirect, &challenge);
    let code = get_code(r, user, &req, write).await;
    let t = redeem(r, &code, &client, &redirect, &verifier).await;
    assert_eq!(t.status, StatusCode::OK, "{}", t.body);
    t.json()
}

/// Checks a bearer token as the /mcp layer would.
pub fn check(r: &Rig, token: &str) -> Result<oauth::AccessGrant, oauth::TokenRefusal> {
    r.svc.store().read(|c| r.engine.verify_access_token(c, token, MCP)).unwrap()
}

/// Every activity event, as text, for "never logs a secret" checks.
pub fn all_log_text(r: &Rig) -> String {
    r.svc
        .store()
        .read(|c| {
            let mut s = c.prepare(
                "SELECT coalesce(actor_id,'') || ' ' || via || ' ' || coalesce(agent,'') || ' ' || entity_type || ' ' ||
                        entity_id || ' ' || action || ' ' || changes FROM activity_event ORDER BY seq",
            )?;
            let rows = s.query_map([], |r| r.get::<_, String>(0))?.collect::<rusqlite::Result<Vec<_>>>()?;
            Ok(rows.join("\n"))
        })
        .unwrap()
}

/// api_token events: (actor, entity id, action, changes).
pub fn token_events(r: &Rig) -> Vec<(Option<String>, String, String, Value)> {
    r.svc
        .store()
        .read(|c| {
            let mut s = c.prepare(
                "SELECT actor_id, entity_id, action, changes FROM activity_event WHERE entity_type = 'api_token' ORDER BY seq",
            )?;
            let rows = s
                .query_map([], |r| {
                    Ok((r.get(0)?, r.get(1)?, r.get(2)?, serde_json::from_str(&r.get::<_, String>(3)?).unwrap()))
                })?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            Ok(rows)
        })
        .unwrap()
}
