//! The LAN listener (2.7 step 9, section 10): TLS only, bound only to
//! private addresses on an approved network's interface, serving a given
//! axum Router, and paused whenever the network is not an approved one.
//!
//! Its own checks, before any route: the request must not carry the
//! desktop launch-secret header, its Host must be one of the current
//! private IPs, `<hostname>.local` or the configured address, and a bearer
//! token whose channel is "stdio" is refused (D9). The sign-in rate limits
//! and the cap on concurrent password hashes are hooks the server slice
//! fills ([`LanHooks`]).

use std::collections::BTreeSet;
use std::net::{IpAddr, SocketAddr};
use std::sync::{Arc, RwLock};
use std::time::Duration;

use axum::Router;
use axum::extract::{ConnectInfo, Request, State};
use axum::http::request::Parts;
use axum::http::{HeaderValue, StatusCode, header};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use axum::serve::{IncomingStream, Listener};
use rustls::ServerConfig;
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{Semaphore, mpsc, oneshot};
use tokio_rustls::TlsAcceptor;
use tokio_rustls::server::TlsStream;

use super::net::is_private;
use crate::error::{Error, Result};

/// How long a client may take over the TLS handshake.
pub const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(10);
/// Handshakes in flight at once, per bound address.
pub const MAX_HANDSHAKES: usize = 64;
/// The default for the cap on concurrent password hashes on a desktop
/// host, which is a laptop (section 10). The server slice owns the hashing;
/// it takes a permit from [`LanHooks::hash_cap`] around each hash.
pub const DEFAULT_HASH_CAP: usize = 2;

/// Refuses any address sharing must never bind.
pub fn check_bind_ip(ip: IpAddr, allow_cgnat: bool) -> Result<()> {
    if is_private(ip, allow_cgnat) {
        return Ok(());
    }
    let why = super::net::left_out_reason(ip, allow_cgnat).unwrap_or("not private");
    Err(Error::Refused(format!("the LAN listener binds only private addresses; {ip} is {why}")))
}

/// The sign-in rate limits and any other per-request gate (server slice).
/// Return a response to refuse the request before it reaches a route.
pub trait RequestGate: Send + Sync + 'static {
    fn check(&self, parts: &Parts, peer: SocketAddr) -> Option<Response>;
}

/// Which channel an API token belongs to (ai slice; D9). The LAN listener
/// refuses "stdio" tokens, which work only through `crewline mcp`.
pub trait TokenChannels: Send + Sync + 'static {
    fn is_stdio(&self, bearer_token: &str) -> bool;
}

/// What other slices plug into the LAN listener.
#[derive(Clone)]
pub struct LanHooks {
    pub gate: Option<Arc<dyn RequestGate>>,
    pub tokens: Option<Arc<dyn TokenChannels>>,
    /// Permits for password hashing on this listener.
    pub hash_cap: Arc<Semaphore>,
}

impl Default for LanHooks {
    fn default() -> Self {
        LanHooks { gate: None, tokens: None, hash_cap: Arc::new(Semaphore::new(DEFAULT_HASH_CAP)) }
    }
}

/// The Host names the listener answers to, rebuilt on every change.
#[derive(Debug, Default)]
pub struct HostAllowlist {
    hosts: RwLock<BTreeSet<String>>,
}

impl HostAllowlist {
    pub fn new(hosts: impl IntoIterator<Item = String>) -> Arc<HostAllowlist> {
        let a = Arc::new(HostAllowlist::default());
        a.set(hosts);
        a
    }

    pub fn set(&self, hosts: impl IntoIterator<Item = String>) {
        let set = hosts.into_iter().map(|h| host_only(&h)).collect();
        if let Ok(mut g) = self.hosts.write() {
            *g = set;
        }
    }

    pub fn allows(&self, host_header: &str) -> bool {
        let h = host_only(host_header);
        self.hosts.read().map(|g| g.contains(&h)).unwrap_or(false)
    }

    pub fn list(&self) -> Vec<String> {
        self.hosts.read().map(|g| g.iter().cloned().collect()).unwrap_or_default()
    }
}

/// The host part of a Host header or address, lower-case, without port or
/// IPv6 brackets.
pub fn host_only(h: &str) -> String {
    let h = h.trim().to_ascii_lowercase();
    if let Some(rest) = h.strip_prefix('[') {
        return rest.split(']').next().unwrap_or("").to_string();
    }
    if h.matches(':').count() > 1 {
        return h; // a bare IPv6 address
    }
    h.split(':').next().unwrap_or("").trim_end_matches('.').to_string()
}

/// The peer address, from the TLS listener.
#[derive(Debug, Clone, Copy)]
pub struct PeerAddr(pub SocketAddr);

impl axum::extract::connect_info::Connected<IncomingStream<'_, TlsListener>> for PeerAddr {
    fn connect_info(stream: IncomingStream<'_, TlsListener>) -> Self {
        PeerAddr(*stream.remote_addr())
    }
}

#[derive(Clone)]
struct GuardState {
    hooks: LanHooks,
    hosts: Arc<HostAllowlist>,
}

fn refuse(status: StatusCode, msg: &'static str) -> Response {
    (status, [(header::CONTENT_TYPE, HeaderValue::from_static("text/plain; charset=utf-8"))], msg).into_response()
}

async fn lan_guard(State(st): State<GuardState>, ConnectInfo(peer): ConnectInfo<PeerAddr>, req: Request, next: Next) -> Response {
    let (parts, body) = req.into_parts();
    if parts.headers.contains_key(crate::api::guard::SECRET_HEADER) {
        return refuse(StatusCode::BAD_REQUEST, "The launch secret is never accepted on the network.");
    }
    let host = parts.headers.get(header::HOST).and_then(|v| v.to_str().ok()).or(parts.uri.host()).unwrap_or("");
    if !st.hosts.allows(host) {
        return refuse(StatusCode::MISDIRECTED_REQUEST, "Unknown host name for this team.");
    }
    if let Some(tokens) = &st.hooks.tokens
        && let Some(t) = parts.headers.get(header::AUTHORIZATION).and_then(|v| v.to_str().ok()).and_then(|v| v.strip_prefix("Bearer "))
        && tokens.is_stdio(t.trim())
    {
        return refuse(
            StatusCode::UNAUTHORIZED,
            "This token works only through crewline mcp on its own computer. Make an \"http\" token for the network.",
        );
    }
    if let Some(gate) = &st.hooks.gate
        && let Some(r) = gate.check(&parts, peer.0)
    {
        return r;
    }
    next.run(Request::from_parts(parts, body)).await
}

/// Wraps a router in the LAN listener's own checks.
pub fn guard(router: Router, hooks: LanHooks, hosts: Arc<HostAllowlist>) -> Router {
    router.layer(axum::middleware::from_fn_with_state(GuardState { hooks, hosts }, lan_guard))
}

/// A TCP listener that hands out finished TLS streams. Handshakes run in
/// their own tasks (bounded, with a timeout), so a slow client never holds
/// up the accept loop.
pub struct TlsListener {
    rx: mpsc::Receiver<(TlsStream<TcpStream>, SocketAddr)>,
    local: SocketAddr,
    task: tokio::task::JoinHandle<()>,
}

impl TlsListener {
    pub fn new(tcp: TcpListener, config: Arc<ServerConfig>) -> std::io::Result<TlsListener> {
        let local = tcp.local_addr()?;
        let (tx, rx) = mpsc::channel(32);
        let acceptor = TlsAcceptor::from(config);
        let permits = Arc::new(Semaphore::new(MAX_HANDSHAKES));
        let task = tokio::spawn(async move {
            loop {
                let Ok((tcp, peer)) = tcp.accept().await else {
                    tokio::time::sleep(Duration::from_millis(50)).await;
                    continue;
                };
                let Ok(permit) = permits.clone().try_acquire_owned() else { continue };
                let acceptor = acceptor.clone();
                let out = tx.clone();
                tokio::spawn(async move {
                    let _permit = permit;
                    if let Ok(Ok(tls)) = tokio::time::timeout(HANDSHAKE_TIMEOUT, acceptor.accept(tcp)).await {
                        let _ = out.send((tls, peer)).await;
                    }
                });
                if tx.is_closed() {
                    return;
                }
            }
        });
        Ok(TlsListener { rx, local, task })
    }
}

impl Drop for TlsListener {
    fn drop(&mut self) {
        self.task.abort();
    }
}

impl Listener for TlsListener {
    type Io = TlsStream<TcpStream>;
    type Addr = SocketAddr;

    async fn accept(&mut self) -> (Self::Io, Self::Addr) {
        match self.rx.recv().await {
            Some(x) => x,
            // The accept task ended: wait forever, as a closed listener would.
            None => std::future::pending().await,
        }
    }

    fn local_addr(&self) -> std::io::Result<Self::Addr> {
        Ok(self.local)
    }
}

/// The LAN listener on a set of addresses. Dropping it, or [`stop`], closes
/// every socket.
///
/// [`stop`]: LanListener::stop
pub struct LanListener {
    addrs: Vec<SocketAddr>,
    stops: Vec<oneshot::Sender<()>>,
    tasks: Vec<tokio::task::JoinHandle<()>>,
}

impl LanListener {
    /// Binds every address (each must be private) and serves `router`
    /// behind the LAN guard with TLS.
    pub async fn start(
        addrs: &[SocketAddr],
        allow_cgnat: bool,
        tls: Arc<ServerConfig>,
        router: Router,
        hooks: LanHooks,
        hosts: Arc<HostAllowlist>,
    ) -> Result<LanListener> {
        for a in addrs {
            check_bind_ip(a.ip(), allow_cgnat)?;
        }
        Self::start_unchecked(addrs, tls, router, hooks, hosts).await
    }

    /// Like `start` without the private-address check. Only for tests,
    /// which bind loopback.
    #[doc(hidden)]
    pub async fn start_unchecked(
        addrs: &[SocketAddr],
        tls: Arc<ServerConfig>,
        router: Router,
        hooks: LanHooks,
        hosts: Arc<HostAllowlist>,
    ) -> Result<LanListener> {
        let app = guard(router, hooks, hosts);
        let mut bound = Vec::new();
        let mut stops = Vec::new();
        let mut tasks = Vec::new();
        for a in addrs {
            let tcp = TcpListener::bind(a).await.map_err(|e| Error::Refused(format!("cannot listen on {a}: {e}")))?;
            let tl = TlsListener::new(tcp, tls.clone())?;
            bound.push(tl.local);
            let (stx, srx) = oneshot::channel::<()>();
            let svc = app.clone().into_make_service_with_connect_info::<PeerAddr>();
            tasks.push(tokio::spawn(async move {
                let _ = axum::serve(tl, svc)
                    .with_graceful_shutdown(async move {
                        let _ = srx.await;
                    })
                    .await;
            }));
            stops.push(stx);
        }
        Ok(LanListener { addrs: bound, stops, tasks })
    }

    pub fn local_addrs(&self) -> &[SocketAddr] {
        &self.addrs
    }

    /// Stops accepting and waits (briefly) for open requests to finish.
    pub async fn stop(mut self) {
        for s in self.stops.drain(..) {
            let _ = s.send(());
        }
        for t in self.tasks.drain(..) {
            let _ = tokio::time::timeout(Duration::from_secs(5), t).await;
        }
    }
}

impl Drop for LanListener {
    fn drop(&mut self) {
        for t in &self.tasks {
            t.abort();
        }
    }
}
