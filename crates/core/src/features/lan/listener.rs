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

use std::collections::{BTreeSet, HashMap};
use std::net::{IpAddr, SocketAddr};
use std::os::fd::{AsFd, AsRawFd, OwnedFd};
use std::pin::Pin;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use std::task::{Context, Poll};
use std::time::Duration;

use axum::Router;
use axum::extract::{ConnectInfo, Request, State};
use axum::http::request::Parts;
use axum::http::{HeaderValue, StatusCode, header};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use axum::serve::{IncomingStream, Listener};
use rustls::ServerConfig;
use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};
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

async fn lan_guard(
    State(st): State<GuardState>,
    ConnectInfo(peer): ConnectInfo<PeerAddr>,
    req: Request,
    next: Next,
) -> Response {
    let (parts, body) = req.into_parts();
    if parts.headers.contains_key(crate::api::guard::SECRET_HEADER) {
        return refuse(StatusCode::BAD_REQUEST, "The launch secret is never accepted on the network.");
    }
    let host = parts.headers.get(header::HOST).and_then(|v| v.to_str().ok()).or(parts.uri.host()).unwrap_or("");
    if !st.hosts.allows(host) {
        return refuse(StatusCode::MISDIRECTED_REQUEST, "Unknown host name for this team.");
    }
    if let Some(tokens) = &st.hooks.tokens
        && parts
            .headers
            .get_all(header::AUTHORIZATION)
            .iter()
            .filter_map(|v| std::str::from_utf8(v.as_bytes()).ok())
            .filter_map(bearer_token)
            .any(|t| tokens.is_stdio(t))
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

/// The token of an `Authorization: Bearer` value. The scheme is matched in
/// any letter case and may be followed by any spaces or tabs (RFC 9110
/// 11.1), as the routes that read it allow, so the stdio refusal cannot be
/// stepped around by spelling.
pub fn bearer_token(value: &str) -> Option<&str> {
    let (scheme, rest) = value.trim_start().split_once([' ', '\t'])?;
    let token = rest.trim_matches([' ', '\t']);
    (scheme.eq_ignore_ascii_case("bearer") && !token.is_empty()).then_some(token)
}

/// Wraps a router in the LAN listener's own checks.
pub fn guard(router: Router, hooks: LanHooks, hosts: Arc<HostAllowlist>) -> Router {
    router.layer(axum::middleware::from_fn_with_state(GuardState { hooks, hosts }, lan_guard))
}

/// The open connections of one LAN listener, so a pause can cut them. Each
/// holds a duplicate of its socket's descriptor only while the connection
/// lives (the guard drops it), so a cut never touches a reused descriptor.
#[derive(Default)]
struct Conns {
    next: AtomicU64,
    open: Mutex<HashMap<u64, OwnedFd>>,
}

impl Conns {
    fn track(self: &Arc<Self>, s: &TcpStream) -> Option<ConnGuard> {
        let fd = s.as_fd().try_clone_to_owned().ok()?;
        let id = self.next.fetch_add(1, Ordering::Relaxed);
        self.open.lock().ok()?.insert(id, fd);
        Some(ConnGuard { id, conns: self.clone() })
    }

    /// Shuts every open connection down (both directions): each wakes with
    /// an error or end of file and closes, even mid-response.
    fn cut_all(&self) -> usize {
        let Ok(g) = self.open.lock() else { return 0 };
        for fd in g.values() {
            // SAFETY: fd is a descriptor we own (a dup); shutdown(2) acts on
            // the socket it refers to and does not close the descriptor.
            unsafe { libc::shutdown(fd.as_raw_fd(), libc::SHUT_RDWR) };
        }
        g.len()
    }

    fn count(&self) -> usize {
        self.open.lock().map(|g| g.len()).unwrap_or(0)
    }
}

struct ConnGuard {
    id: u64,
    conns: Arc<Conns>,
}

impl Drop for ConnGuard {
    fn drop(&mut self) {
        if let Ok(mut g) = self.conns.open.lock() {
            g.remove(&self.id);
        }
    }
}

/// One connection on the LAN listener: TLS over TCP, tracked so a pause
/// can cut it.
pub struct LanConn {
    inner: TlsStream<TcpStream>,
    _guard: Option<ConnGuard>,
}

impl AsyncRead for LanConn {
    fn poll_read(self: Pin<&mut Self>, cx: &mut Context<'_>, buf: &mut ReadBuf<'_>) -> Poll<std::io::Result<()>> {
        Pin::new(&mut self.get_mut().inner).poll_read(cx, buf)
    }
}

impl AsyncWrite for LanConn {
    fn poll_write(self: Pin<&mut Self>, cx: &mut Context<'_>, buf: &[u8]) -> Poll<std::io::Result<usize>> {
        Pin::new(&mut self.get_mut().inner).poll_write(cx, buf)
    }

    fn poll_flush(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<std::io::Result<()>> {
        Pin::new(&mut self.get_mut().inner).poll_flush(cx)
    }

    fn poll_shutdown(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<std::io::Result<()>> {
        Pin::new(&mut self.get_mut().inner).poll_shutdown(cx)
    }

    fn poll_write_vectored(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        bufs: &[std::io::IoSlice<'_>],
    ) -> Poll<std::io::Result<usize>> {
        Pin::new(&mut self.get_mut().inner).poll_write_vectored(cx, bufs)
    }

    fn is_write_vectored(&self) -> bool {
        self.inner.is_write_vectored()
    }
}

/// A TCP listener that hands out finished TLS streams. Handshakes run in
/// their own tasks (bounded, with a timeout), so a slow client never holds
/// up the accept loop.
pub struct TlsListener {
    rx: mpsc::Receiver<(LanConn, SocketAddr)>,
    local: SocketAddr,
    task: tokio::task::JoinHandle<()>,
}

impl TlsListener {
    fn new(tcp: TcpListener, config: Arc<ServerConfig>, conns: Arc<Conns>) -> std::io::Result<TlsListener> {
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
                let guard = conns.track(&tcp);
                let acceptor = acceptor.clone();
                let out = tx.clone();
                tokio::spawn(async move {
                    let _permit = permit;
                    if let Ok(Ok(tls)) = tokio::time::timeout(HANDSHAKE_TIMEOUT, acceptor.accept(tcp)).await {
                        let _ = out.send((LanConn { inner: tls, _guard: guard }, peer)).await;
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
    type Io = LanConn;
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

/// How long `stop` lets open requests finish before it cuts them.
pub const STOP_GRACE: Duration = Duration::from_secs(2);

/// The LAN listener on a set of addresses. [`stop`] closes every socket,
/// open connections included; dropping it does too.
///
/// [`stop`]: LanListener::stop
pub struct LanListener {
    addrs: Vec<SocketAddr>,
    stops: Vec<oneshot::Sender<()>>,
    tasks: Vec<tokio::task::JoinHandle<()>>,
    conns: Arc<Conns>,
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
        Self::bind_all(addrs, tls, router, hooks, hosts).await
    }

    /// For tests and the spike helper: like `start`, but on loopback only
    /// (which `start` refuses). Any other address is refused here too.
    #[doc(hidden)]
    pub async fn start_loopback(
        addrs: &[SocketAddr],
        tls: Arc<ServerConfig>,
        router: Router,
        hooks: LanHooks,
        hosts: Arc<HostAllowlist>,
    ) -> Result<LanListener> {
        if let Some(a) = addrs.iter().find(|a| !a.ip().is_loopback()) {
            return Err(Error::Refused(format!("start_loopback binds only loopback, not {a}")));
        }
        Self::bind_all(addrs, tls, router, hooks, hosts).await
    }

    async fn bind_all(
        addrs: &[SocketAddr],
        tls: Arc<ServerConfig>,
        router: Router,
        hooks: LanHooks,
        hosts: Arc<HostAllowlist>,
    ) -> Result<LanListener> {
        let app = guard(router, hooks, hosts);
        let conns = Arc::new(Conns::default());
        let mut l = LanListener { addrs: vec![], stops: vec![], tasks: vec![], conns: conns.clone() };
        for a in addrs {
            // On an error, dropping `l` closes what was bound already.
            let tcp = TcpListener::bind(a).await.map_err(|e| Error::Refused(format!("cannot listen on {a}: {e}")))?;
            let tl = TlsListener::new(tcp, tls.clone(), conns.clone())?;
            l.addrs.push(tl.local);
            let (stx, srx) = oneshot::channel::<()>();
            let svc = app.clone().into_make_service_with_connect_info::<PeerAddr>();
            l.tasks.push(tokio::spawn(async move {
                let _ = axum::serve(tl, svc)
                    .with_graceful_shutdown(async move {
                        let _ = srx.await;
                    })
                    .await;
            }));
            l.stops.push(stx);
        }
        Ok(l)
    }

    pub fn local_addrs(&self) -> &[SocketAddr] {
        &self.addrs
    }

    /// Connections open now.
    pub fn open_connections(&self) -> usize {
        self.conns.count()
    }

    /// Cuts every open connection at once (fencing, a lock), without
    /// closing the listening sockets.
    pub fn cut_connections(&self) -> usize {
        self.conns.cut_all()
    }

    /// Stops accepting, lets open requests finish for [`STOP_GRACE`], then
    /// cuts whatever is still open (a live stream, a slow download).
    pub async fn stop(mut self) {
        for s in self.stops.drain(..) {
            let _ = s.send(());
        }
        let tasks: Vec<_> = self.tasks.drain(..).collect();
        let deadline = tokio::time::Instant::now() + STOP_GRACE;
        while tasks.iter().any(|t| !t.is_finished()) && tokio::time::Instant::now() < deadline {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        self.conns.cut_all();
        let deadline = tokio::time::Instant::now() + STOP_GRACE;
        while tasks.iter().any(|t| !t.is_finished()) && tokio::time::Instant::now() < deadline {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        for t in tasks {
            t.abort();
        }
    }
}

impl Drop for LanListener {
    fn drop(&mut self) {
        for t in &self.tasks {
            t.abort();
        }
        self.conns.cut_all();
    }
}
