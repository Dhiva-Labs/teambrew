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
//!
//! Every peer is unauthenticated until it signs in, so the listener bounds
//! what one can hold ([`LanLimits`]): handshakes and open connections per
//! peer address and in total, a handshake timeout, and hyper's header-read
//! timeout, which also closes a connection that sends nothing after its
//! handshake or sits idle between requests. A socket over a limit is closed
//! at once. Each connection is one task, which a cut or `stop` ends, so no
//! connection is served that a pause cannot reach.
//!
//! Known limits: a peer with many addresses can still fill the totals
//! (they protect the process's descriptors, not every join), and a stalled
//! request body or a client that stops reading is bounded only by the caps;
//! there is no lifetime limit, because a live stream is legitimate.

use std::collections::{BTreeSet, HashMap};
use std::net::{IpAddr, SocketAddr};
use std::sync::{Arc, Mutex, RwLock};
use std::time::Duration;

use axum::Router;
use axum::extract::{ConnectInfo, Request, State};
use axum::http::request::Parts;
use axum::http::{HeaderValue, StatusCode, header};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use hyper::body::Incoming;
use hyper_util::rt::{TokioIo, TokioTimer};
use rustls::ServerConfig;
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{Semaphore, watch};
use tokio_rustls::TlsAcceptor;
use tower_service::Service;

use super::net::is_private;
use crate::error::{Error, Result};

/// How long a client may take over the TLS handshake.
pub const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(10);
/// How long a client may take to send a request's headers. The clock runs
/// whenever the connection waits for a request, so this also closes a
/// connection that is silent after its handshake or idle between requests.
pub const HEADER_READ_TIMEOUT: Duration = Duration::from_secs(15);
/// Handshakes in flight at once, in total.
pub const MAX_HANDSHAKES: usize = 64;
/// Handshakes in flight at once from one peer address.
pub const MAX_HANDSHAKES_PER_PEER: usize = 8;
/// Open connections from one peer address (a browser opens about six).
pub const MAX_CONNECTIONS_PER_PEER: usize = 32;
/// The most open connections in total; [`connection_cap`] may set fewer.
pub const MAX_CONNECTIONS: usize = 256;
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
    /// The connection limits; the defaults suit a desktop host.
    pub limits: LanLimits,
}

impl Default for LanHooks {
    fn default() -> Self {
        LanHooks {
            gate: None,
            tokens: None,
            hash_cap: Arc::new(Semaphore::new(DEFAULT_HASH_CAP)),
            limits: LanLimits::default(),
        }
    }
}

/// What one LAN listener lets its peers hold. Every count covers all the
/// listener's addresses; "per peer" is per source address. A connection is
/// counted from accept until it closes, its handshake included, and holds
/// one descriptor.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LanLimits {
    pub handshake_timeout: Duration,
    pub header_read_timeout: Duration,
    pub handshakes: usize,
    pub handshakes_per_peer: usize,
    pub connections: usize,
    pub connections_per_peer: usize,
}

impl Default for LanLimits {
    fn default() -> Self {
        LanLimits {
            handshake_timeout: HANDSHAKE_TIMEOUT,
            header_read_timeout: HEADER_READ_TIMEOUT,
            handshakes: MAX_HANDSHAKES,
            handshakes_per_peer: MAX_HANDSHAKES_PER_PEER,
            connections: connection_cap(),
            connections_per_peer: MAX_CONNECTIONS_PER_PEER,
        }
    }
}

/// The default total of open connections: a quarter of this process's
/// descriptor limit, between 16 and [`MAX_CONNECTIONS`]. The same process
/// serves the owner's window and holds the database, so the LAN must never
/// be able to run it out of descriptors.
pub fn connection_cap() -> usize {
    let mut r = libc::rlimit { rlim_cur: 0, rlim_max: 0 };
    // SAFETY: getrlimit only writes the struct it is given.
    let soft = if unsafe { libc::getrlimit(libc::RLIMIT_NOFILE, &mut r) } == 0 { r.rlim_cur } else { 1024 };
    usize::try_from(soft / 4).unwrap_or(usize::MAX).clamp(16, MAX_CONNECTIONS)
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

/// Extracts the explicit port from a Host header / authority, if any.
pub fn port_of(h: &str) -> Option<u16> {
    let h = h.trim();
    if let Some(rest) = h.strip_prefix('[') {
        let after = rest.split_once(']')?.1;
        return after.strip_prefix(':')?.parse::<u16>().ok();
    }
    if h.matches(':').count() == 1 {
        return h.rsplit_once(':')?.1.parse::<u16>().ok();
    }
    None
}

/// The peer address of a request on the LAN listener, in its extensions as
/// `ConnectInfo<PeerAddr>`.
#[derive(Debug, Clone, Copy)]
pub struct PeerAddr(pub SocketAddr);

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

/// The open connections of one LAN listener, counted per peer address,
/// and the signals that end them.
struct Conns {
    limits: LanLimits,
    counts: Mutex<Counts>,
    /// Bumped to cut every connection open now.
    cut: watch::Sender<u64>,
    /// Set by `stop`: accept nothing more, finish what is in flight.
    stopping: watch::Sender<bool>,
}

#[derive(Default)]
struct Counts {
    open: usize,
    handshakes: usize,
    peers: HashMap<IpAddr, PeerCount>,
}

#[derive(Debug, Default, Clone, Copy)]
struct PeerCount {
    open: usize,
    handshakes: usize,
}

impl Conns {
    fn new(limits: LanLimits) -> Arc<Conns> {
        Arc::new(Conns {
            limits,
            counts: Mutex::new(Counts::default()),
            cut: watch::Sender::new(0),
            stopping: watch::Sender::new(false),
        })
    }

    /// Counts a new socket from `peer` as open and in its handshake, or
    /// None when that would pass a limit (the caller closes the socket).
    fn admit(self: &Arc<Self>, peer: IpAddr) -> Option<Slot> {
        let peer = peer.to_canonical();
        let l = &self.limits;
        let mut c = self.counts.lock().ok()?;
        let p = c.peers.get(&peer).copied().unwrap_or_default();
        if c.open >= l.connections
            || c.handshakes >= l.handshakes
            || p.open >= l.connections_per_peer
            || p.handshakes >= l.handshakes_per_peer
        {
            return None;
        }
        c.open += 1;
        c.handshakes += 1;
        let e = c.peers.entry(peer).or_default();
        e.open += 1;
        e.handshakes += 1;
        Some(Slot { conns: self.clone(), peer, handshaking: true })
    }

    fn count(&self) -> usize {
        self.counts.lock().map(|c| c.open).unwrap_or(0)
    }

    /// Ends every connection open now, mid-handshake or mid-response, and
    /// returns how many there were.
    fn cut_all(&self) -> usize {
        let n = self.count();
        self.cut.send_modify(|g| *g = g.wrapping_add(1));
        n
    }
}

/// One admitted connection's place in the counts, given back on drop.
struct Slot {
    conns: Arc<Conns>,
    peer: IpAddr,
    handshaking: bool,
}

impl Slot {
    fn handshake_done(&mut self) {
        if std::mem::take(&mut self.handshaking)
            && let Ok(mut c) = self.conns.counts.lock()
        {
            c.handshakes = c.handshakes.saturating_sub(1);
            if let Some(p) = c.peers.get_mut(&self.peer) {
                p.handshakes = p.handshakes.saturating_sub(1);
            }
        }
    }
}

impl Drop for Slot {
    fn drop(&mut self) {
        self.handshake_done();
        if let Ok(mut c) = self.conns.counts.lock() {
            c.open = c.open.saturating_sub(1);
            if let Some(p) = c.peers.get_mut(&self.peer) {
                p.open = p.open.saturating_sub(1);
                if p.open == 0 {
                    c.peers.remove(&self.peer);
                }
            }
        }
    }
}

/// Accepts on one address until `stop`. Each socket within the limits gets
/// its own task; one over a limit is closed at once.
fn accept_loop(tcp: TcpListener, acceptor: TlsAcceptor, app: Router, conns: Arc<Conns>) -> tokio::task::JoinHandle<()> {
    let mut stopping = conns.stopping.subscribe();
    tokio::spawn(async move {
        loop {
            let accepted = tokio::select! {
                r = tcp.accept() => r,
                _ = async { let _ = stopping.wait_for(|s| *s).await; } => return,
            };
            let Ok((sock, peer)) = accepted else {
                // Out of descriptors and the like: back off, then try again.
                tokio::time::sleep(Duration::from_millis(50)).await;
                continue;
            };
            // Subscribed before it is counted, so a cut that counts it ends it.
            let cut = conns.cut.subscribe();
            let Some(slot) = conns.admit(peer.ip()) else { continue };
            let stopping = conns.stopping.subscribe();
            tokio::spawn(serve_conn(sock, peer, acceptor.clone(), app.clone(), slot, cut, stopping));
        }
    })
}

/// One connection: the TLS handshake within its timeout, then HTTP/1.1
/// with hyper's header-read timeout, until the client closes, `stop` lets
/// it finish, or a cut ends it. Ending the task closes the socket. No
/// upgrades are served, so the socket never leaves this task and a cut
/// always reaches it.
async fn serve_conn(
    tcp: TcpStream,
    peer: SocketAddr,
    acceptor: TlsAcceptor,
    app: Router,
    mut slot: Slot,
    mut cut: watch::Receiver<u64>,
    mut stopping: watch::Receiver<bool>,
) {
    let limits = slot.conns.limits;
    let work = async move {
        let Ok(Ok(tls)) = tokio::time::timeout(limits.handshake_timeout, acceptor.accept(tcp)).await else {
            return;
        };
        slot.handshake_done();
        if std::env::var_os("CREWLINE_TLS_DEBUG").is_some() {
            // Which key exchange this connection used (docs/SECURITY-PQ.md):
            // never keys, only the group's name.
            let group = tls.get_ref().1.negotiated_key_exchange_group().map(|g| format!("{:?}", g.name()));
            eprintln!("crewline: tls from {peer}: key exchange {}", group.as_deref().unwrap_or("unknown"));
        }
        let svc = hyper::service::service_fn(move |mut req: hyper::Request<Incoming>| {
            req.extensions_mut().insert(ConnectInfo(PeerAddr(peer)));
            app.clone().call(req)
        });
        let mut builder = hyper::server::conn::http1::Builder::new();
        builder.timer(TokioTimer::new()).header_read_timeout(limits.header_read_timeout);
        let conn = builder.serve_connection(TokioIo::new(tls), svc);
        let mut conn = std::pin::pin!(conn);
        tokio::select! {
            _ = conn.as_mut() => return,
            _ = async { let _ = stopping.wait_for(|s| *s).await; } => conn.as_mut().graceful_shutdown(),
        }
        let _ = conn.await;
    };
    tokio::select! {
        _ = work => {}
        _ = cut.changed() => {}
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
        let conns = Conns::new(hooks.limits);
        let app = guard(router, hooks, hosts);
        let acceptor = TlsAcceptor::from(tls);
        let mut l = LanListener { addrs: vec![], tasks: vec![], conns: conns.clone() };
        for a in addrs {
            // On an error, dropping `l` closes what was bound already.
            let tcp = TcpListener::bind(a).await.map_err(|e| Error::Refused(format!("cannot listen on {a}: {e}")))?;
            l.addrs.push(tcp.local_addr()?);
            l.tasks.push(accept_loop(tcp, acceptor.clone(), app.clone(), conns.clone()));
        }
        Ok(l)
    }

    pub fn local_addrs(&self) -> &[SocketAddr] {
        &self.addrs
    }

    /// Connections open now, those still in their handshake included.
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
        self.conns.stopping.send_replace(true);
        for mut t in self.tasks.drain(..) {
            // Each accept task returns at once, closing its socket.
            if tokio::time::timeout(STOP_GRACE, &mut t).await.is_err() {
                t.abort();
            }
        }
        self.wait_closed().await;
        self.conns.cut_all();
        self.wait_closed().await;
    }

    async fn wait_closed(&self) {
        let deadline = tokio::time::Instant::now() + STOP_GRACE;
        while self.conns.count() > 0 && tokio::time::Instant::now() < deadline {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }
}

impl Drop for LanListener {
    fn drop(&mut self) {
        self.conns.stopping.send_replace(true);
        for t in &self.tasks {
            t.abort();
        }
        self.conns.cut_all();
    }
}
