#![allow(dead_code)]
//! Helpers for the server slice's integration tests (crates/core/tests/server_*.rs):
//! a team server on a temporary data folder, called through its router
//! exactly as the network would, with Host, Origin, cookies and a peer address.

use std::net::SocketAddr;
use std::sync::Arc;

use axum::Router;
use axum::body::{Body, to_bytes};
use axum::extract::ConnectInfo;
use axum::http::{HeaderMap, Method, Request, StatusCode, header};
use crewline_core::api::App;
use crewline_core::features::server::config::ServerConfig;
use crewline_core::features::server::{crypto, serve};
use serde_json::{Value, json};
use tower::ServiceExt;

pub const PORT: u16 = 27101;
pub const PASSWORD: &str = "correct horse battery";

pub struct Srv {
    pub dir: tempfile::TempDir,
    pub app: Arc<App>,
    pub router: Router,
    pub cfg: ServerConfig,
}

pub struct Reply {
    pub status: StatusCode,
    pub body: Value,
    pub headers: HeaderMap,
}

impl Reply {
    /// The session token a Set-Cookie header carries, if any.
    pub fn cookie(&self) -> Option<String> {
        self.headers.get_all(header::SET_COOKIE).iter().filter_map(|v| v.to_str().ok()).find_map(|v| {
            let first = v.split(';').next()?;
            let (k, t) = first.split_once('=')?;
            (k.ends_with("crewline") && !t.is_empty()).then(|| t.to_string())
        })
    }

    pub fn error(&self) -> String {
        self.body["error"].as_str().unwrap_or("").to_string()
    }
}

/// How a request is sent.
#[derive(Clone, Default)]
pub struct Opts {
    pub cookie: Option<String>,
    pub host: Option<String>,
    pub origin: Option<Option<String>>,
    pub peer: Option<SocketAddr>,
    pub headers: Vec<(String, String)>,
}

pub fn server() -> Srv {
    server_with(ServerConfig::loopback(PORT))
}

pub fn server_with(cfg: ServerConfig) -> Srv {
    let dir = tempfile::tempdir().unwrap();
    let app = serve::open_app(dir.path(), cfg.clone(), false).unwrap();
    serve::setup_token(dir.path(), false).unwrap();
    let router = serve::router(app.clone());
    Srv { dir, app, router, cfg }
}

impl Srv {
    pub fn setup_token(&self) -> String {
        serve::read_setup_token(self.dir.path()).unwrap()
    }

    pub async fn send(&self, method: Method, path: &str, body: Option<Value>, o: &Opts) -> Reply {
        let mut b = Request::builder()
            .method(method.clone())
            .uri(path)
            .header(header::HOST, o.host.clone().unwrap_or_else(|| self.cfg.authority.clone()));
        let origin = match &o.origin {
            Some(x) => x.clone(),
            None if method != Method::GET => Some(self.cfg.origin.clone()),
            None => None,
        };
        if let Some(org) = origin {
            b = b.header(header::ORIGIN, org);
        }
        if let Some(c) = &o.cookie {
            b = b.header(header::COOKIE, format!("crewline={c}"));
        }
        for (k, v) in &o.headers {
            b = b.header(k.as_str(), v.as_str());
        }
        let body = match body {
            Some(v) => {
                b = b.header(header::CONTENT_TYPE, "application/json");
                Body::from(v.to_string())
            }
            None => Body::empty(),
        };
        self.reply(b.body(body).unwrap(), o.peer).await
    }

    /// Sends `body` as JSON text exactly as given, for bodies `Value` can't hold.
    pub async fn send_raw(&self, method: Method, path: &str, body: &str, cookie: Option<&str>) -> Reply {
        let mut b = Request::builder()
            .method(method)
            .uri(path)
            .header(header::HOST, self.cfg.authority.clone())
            .header(header::ORIGIN, self.cfg.origin.clone())
            .header(header::CONTENT_TYPE, "application/json");
        if let Some(c) = cookie {
            b = b.header(header::COOKIE, format!("crewline={c}"));
        }
        self.reply(b.body(Body::from(body.to_string())).unwrap(), None).await
    }

    /// Sends a built request from a peer, as the network would.
    pub async fn reply(&self, mut req: Request<Body>, peer: Option<SocketAddr>) -> Reply {
        req.extensions_mut().insert(ConnectInfo(peer.unwrap_or_else(|| "127.0.0.1:50000".parse().unwrap())));
        let res = self.router.clone().oneshot(req).await.unwrap();
        let status = res.status();
        let headers = res.headers().clone();
        let bytes = to_bytes(res.into_body(), 64 << 20).await.unwrap();
        let body = serde_json::from_slice(&bytes).unwrap_or(Value::String(String::from_utf8_lossy(&bytes).into()));
        Reply { status, body, headers }
    }

    pub async fn get(&self, path: &str, cookie: Option<&str>) -> Reply {
        self.send(Method::GET, path, None, &Opts { cookie: cookie.map(str::to_string), ..Default::default() }).await
    }

    pub async fn post(&self, path: &str, cookie: Option<&str>, body: Value) -> Reply {
        self.send(Method::POST, path, Some(body), &Opts { cookie: cookie.map(str::to_string), ..Default::default() })
            .await
    }

    pub async fn call(&self, method: Method, path: &str, cookie: Option<&str>, body: Option<Value>) -> Reply {
        self.send(method, path, body, &Opts { cookie: cookie.map(str::to_string), ..Default::default() }).await
    }

    /// Creates the owner through setup Step 1 and answers their cookie.
    pub async fn owner(&self) -> String {
        let r = self
            .post(
                "/api/server/setup/owner",
                None,
                json!({ "token": self.setup_token(), "name": "Asha Rao", "email": "asha@example.com", "password": PASSWORD }),
            )
            .await;
        assert_eq!(r.status, StatusCode::OK, "{:?}", r.body);
        r.cookie().expect("a session cookie")
    }

    /// A project, made by `cookie`: its id.
    pub async fn project(&self, cookie: &str, key: &str) -> String {
        let r = self.post("/api/projects", Some(cookie), json!({ "name": format!("Project {key}"), "key": key })).await;
        assert_eq!(r.status, StatusCode::OK, "{:?}", r.body);
        r.body["id"].as_str().unwrap().to_string()
    }

    /// An invite link's token, made by `cookie`.
    pub async fn invite(&self, cookie: &str, body: Value) -> String {
        let r = self.post("/api/admin/invites", Some(cookie), body).await;
        assert_eq!(r.status, StatusCode::OK, "{:?}", r.body);
        let link = r.body["link"].as_str().unwrap();
        link.split("#invite=").nth(1).unwrap().to_string()
    }

    /// Someone who joins by invite: answers their cookie.
    pub async fn join(&self, owner: &str, email: &str, role: &str, projects: Value) -> String {
        let token = self.invite(owner, json!({ "role": role, "email": email, "projects": projects })).await;
        let r = self
            .post(
                "/api/auth/invite/accept",
                None,
                json!({ "token": token, "name": email.split('@').next().unwrap(), "email": email, "password": PASSWORD }),
            )
            .await;
        assert_eq!(r.status, StatusCode::OK, "{:?}", r.body);
        r.cookie().unwrap()
    }

    pub async fn signin(&self, email: &str, password: &str) -> Reply {
        self.post("/api/auth/signin", None, json!({ "email": email, "password": password })).await
    }

    pub fn db(&self) -> rusqlite::Connection {
        rusqlite::Connection::open(self.dir.path().join("crewline.db")).unwrap()
    }

    pub async fn me(&self, cookie: &str) -> Value {
        self.get("/api/auth/me", Some(cookie)).await.body
    }
}

/// The current TOTP code for a base32 secret.
pub fn totp_now(secret_b32: &str) -> String {
    let secret = crypto::unbase32(secret_b32).unwrap();
    crypto::totp_at(&secret, crypto::totp_step(chrono::Utc::now().timestamp()))
}
