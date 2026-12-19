//! How the copy engine reaches an authority.
//!
//! Hook for L1 and the integration wave: an HTTPS transport built on
//! `features::lan::tls::client_for(team)` (pinned to the team's CA on a LAN,
//! webpki on a public server), whose [`Transport::hello`] answers only a
//! hello that `lan::hello::verify` accepted. The engine sends no token to an
//! address before its hello verified (SYNC.md, 6.1).
//!
//! [`InProcess`] runs the authority's router in this process, for tests and
//! for checking the protocol end to end without a network.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use axum::Router;
use axum::body::Body;
use tower::ServiceExt;

use crate::api::App;
use crate::features::sync_s1::authority;
use crate::features::sync_s1::protocol::{Hello, PROTOCOL_HEADER};

#[derive(Clone, Debug)]
pub struct Request {
    pub method: &'static str,
    pub path: String,
    pub token: Option<String>,
    pub protocol: u32,
    pub body: Option<Vec<u8>>,
}

impl Request {
    pub fn get(path: &str, token: Option<&str>, protocol: u32) -> Request {
        Request { method: "GET", path: path.into(), token: token.map(str::to_string), protocol, body: None }
    }

    pub fn post(path: &str, token: Option<&str>, protocol: u32, body: Vec<u8>) -> Request {
        Request { method: "POST", path: path.into(), token: token.map(str::to_string), protocol, body: Some(body) }
    }
}

#[derive(Clone, Debug)]
pub struct Response {
    pub status: u16,
    pub body: Vec<u8>,
}

/// The authority did not answer: no connection, a timeout, or a TLS or
/// hello check that failed. The copy stays readable.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Unreachable(pub String);

pub trait Transport: Send + Sync {
    /// A fresh hello from the authority, already verified by L1 (signature,
    /// address binding, instance key).
    fn hello(&self) -> Result<Hello, Unreachable>;

    fn send(&self, req: Request) -> Result<Response, Unreachable>;

    /// Sends a request whose answer is JSON Lines, giving each line to
    /// `on_line` as it arrives. Answers the status; a non-200 answer's body is
    /// given whole as one line. The default reads the whole body first.
    fn send_lines(
        &self,
        req: Request,
        on_line: &mut dyn FnMut(&[u8]) -> crate::Result<()>,
    ) -> Result<crate::Result<u16>, Unreachable> {
        let res = self.send(req)?;
        if res.status != 200 {
            return Ok(on_line(&res.body).map(|_| res.status));
        }
        for line in res.body.split(|b| *b == b'\n').filter(|l| !l.is_empty()) {
            if let Err(e) = on_line(line) {
                return Ok(Err(e));
            }
        }
        Ok(Ok(200))
    }

    /// The authority's host name or address, for "kept on `<name>`".
    fn kept_on(&self) -> String;
}

/// The authority's router, called in this process.
pub struct InProcess {
    app: Arc<App>,
    router: Router,
    rt: tokio::runtime::Runtime,
    offline: AtomicBool,
    name: String,
}

impl InProcess {
    pub fn new(app: Arc<App>, name: &str) -> InProcess {
        let router = Router::new().merge(authority::routes()).with_state(app.clone());
        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .expect("a runtime for the in-process transport");
        InProcess { app, router, rt, offline: AtomicBool::new(false), name: name.to_string() }
    }

    /// Plays a network that is down: every call fails to connect.
    pub fn set_offline(&self, offline: bool) {
        self.offline.store(offline, Ordering::SeqCst);
    }

    pub fn app(&self) -> &Arc<App> {
        &self.app
    }

    fn check_online(&self) -> Result<(), Unreachable> {
        if self.offline.load(Ordering::SeqCst) {
            return Err(Unreachable(format!("can't connect to {}", self.name)));
        }
        Ok(())
    }

    /// Runs a raw HTTP request against the authority's routes (tests use it
    /// to send what an older or a broken device would).
    pub fn raw(&self, req: axum::http::Request<Body>) -> (u16, Vec<u8>) {
        let router = self.router.clone();
        self.rt.block_on(async move {
            let res = router.oneshot(req).await.expect("the router answers");
            let status = res.status().as_u16();
            let body = axum::body::to_bytes(res.into_body(), usize::MAX).await.map(|b| b.to_vec()).unwrap_or_default();
            (status, body)
        })
    }
}

impl Transport for InProcess {
    fn hello(&self) -> Result<Hello, Unreachable> {
        self.check_online()?;
        let svc = self.app.service().ok_or_else(|| Unreachable("the host is updating".into()))?;
        svc.store().read(|c| authority::hello_fields(&self.app, c)).map_err(|e| Unreachable(e.to_string()))
    }

    fn send(&self, req: Request) -> Result<Response, Unreachable> {
        self.check_online()?;
        let mut b = axum::http::Request::builder().method(req.method).uri(&req.path);
        b = b.header(PROTOCOL_HEADER, req.protocol.to_string());
        if let Some(t) = &req.token {
            b = b.header(axum::http::header::AUTHORIZATION, format!("Bearer {t}"));
        }
        let body = match req.body {
            Some(bytes) => {
                b = b.header(axum::http::header::CONTENT_TYPE, "application/json");
                Body::from(bytes)
            }
            None => Body::empty(),
        };
        let (status, body) = self.raw(b.body(body).map_err(|e| Unreachable(e.to_string()))?);
        Ok(Response { status, body })
    }

    fn kept_on(&self) -> String {
        self.name.clone()
    }
}
