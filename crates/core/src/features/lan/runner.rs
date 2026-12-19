//! Runs the LAN listener for as long as sharing is on (2.7): it watches the
//! network, binds the approved network's private addresses, reissues the
//! leaf when the addresses change, and pauses on any other network. Back on
//! an approved network it resumes by itself; a pause the owner chose waits
//! for `resume`.

use std::net::{IpAddr, SocketAddr};
use std::sync::Arc;
use std::time::Duration;

use axum::Router;
use serde::Serialize;
use tokio::sync::{mpsc, watch};

use super::listener::{HostAllowlist, LanHooks, LanListener};
use super::net::{ApprovedNetwork, NetSource, NetworkSnapshot, ShareOptions};
use super::tls::TlsManager;

/// What the Sharing panel's status line reads from.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum SharingStatus {
    Starting,
    Sharing {
        addrs: Vec<SocketAddr>,
        names: Vec<String>,
    },
    /// Not an approved network: "You're on a different network. Share here too?"
    PausedNetwork {
        network: Option<ApprovedNetwork>,
    },
    /// Active network is marked Public (Windows Public profile): refused.
    PausedPublicNetwork {
        message: String,
    },
    /// "Pause sharing" (2.6); only `resume` ends it.
    PausedOwner,
    /// Retired mode after "Move this team to a server" or "Make this local
    /// only again": answers only the signed hello / notice page until the
    /// owner chooses "Stop answering".
    Retired {
        reason: String,
        addrs: Vec<SocketAddr>,
    },
    /// Binding failed (port taken, address gone); retried at the next change.
    Failed {
        error: String,
    },
    Stopped,
}

/// What the runner needs that the share conversion and settings provide.
#[derive(Debug, Clone)]
pub struct RunnerConfig {
    pub port: u16,
    pub share: ShareOptions,
    pub approved: Vec<ApprovedNetwork>,
    /// `<hostname>.local`, added to the leaf and the Host allowlist.
    pub local_name: Option<String>,
    /// The configured address's host (a LAN box's public_url), if any.
    pub extra_hosts: Vec<String>,
    /// How often to look at the network.
    pub poll: Duration,
    /// Tests only: bind this loopback address (port 0) instead of each
    /// shareable one. Anything but loopback is refused.
    #[doc(hidden)]
    pub test_bind: Option<IpAddr>,
}

impl Default for RunnerConfig {
    fn default() -> Self {
        RunnerConfig {
            port: super::DEFAULT_PORT,
            share: ShareOptions::default(),
            approved: vec![],
            local_name: None,
            extra_hosts: vec![],
            poll: Duration::from_secs(2),
            test_bind: None,
        }
    }
}

/// What to do for one look at the network.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Decision {
    Serve { addrs: Vec<SocketAddr>, names: Vec<String> },
    PauseNetwork { network: Option<ApprovedNetwork> },
    PausePublicNetwork,
    PauseOwner,
}

/// The pure part of the runner.
pub fn decide(snap: &NetworkSnapshot, cfg: &RunnerConfig, owner_paused: bool) -> Decision {
    decide_with_profile(snap, cfg, owner_paused, false)
}

/// [`decide`], also checking whether the OS marks the network as Public.
pub fn decide_with_profile(
    snap: &NetworkSnapshot,
    cfg: &RunnerConfig,
    owner_paused: bool,
    public_network: bool,
) -> Decision {
    if owner_paused {
        return Decision::PauseOwner;
    }
    if public_network {
        return Decision::PausePublicNetwork;
    }
    let ips = snap.shareable(&cfg.approved, &cfg.share);
    if ips.is_empty() {
        return Decision::PauseNetwork { network: snap.current_network() };
    }
    let mut names: Vec<String> = ips.iter().map(|(_, ip)| ip.to_string()).collect();
    names.extend(cfg.local_name.iter().cloned());
    let addrs = ips.iter().map(|(_, ip)| SocketAddr::new(*ip, cfg.port)).collect();
    Decision::Serve { addrs, names: super::tls::normalise_names(&names) }
}

enum Cmd {
    Pause,
    Resume,
    Approve(ApprovedNetwork),
    RemoveApproved(std::net::Ipv4Addr, String),
    SetShareOptions(ShareOptions),
    Retire(Router, String),
    CutConnections,
    Stop,
}

/// The running sharing loop.
pub struct LanRunner {
    status: watch::Receiver<SharingStatus>,
    snapshot: watch::Receiver<NetworkSnapshot>,
    cmd: mpsc::Sender<Cmd>,
    hosts: Arc<HostAllowlist>,
    task: tokio::task::JoinHandle<()>,
}

impl LanRunner {
    /// Starts sharing. `router` is what the LAN listener serves (wave 2:
    /// the server-mode API behind sign-in); `owner_paused` is the stored
    /// "Pause sharing".
    pub fn spawn(
        cfg: RunnerConfig,
        tls: Arc<TlsManager>,
        router: Router,
        hooks: LanHooks,
        source: Arc<dyn NetSource>,
        owner_paused: bool,
    ) -> LanRunner {
        let (stx, srx) = watch::channel(SharingStatus::Starting);
        let (ctx, mut crx) = mpsc::channel(16);
        let hosts = HostAllowlist::new(Vec::<String>::new());
        let hosts2 = hosts.clone();
        let (snap_rx, mut events, watcher) = super::net::watch_network(source.clone(), cfg.poll);
        let snap_rx_out = snap_rx.clone();
        let task = tokio::spawn(async move {
            let mut cfg = cfg;
            let mut paused = owner_paused;
            let mut active_router = router;
            let mut retired_reason: Option<String> = None;
            let mut current: Option<(Vec<SocketAddr>, LanListener)> = None;
            let mut snap = snap_rx.borrow().clone();
            let mut profile_tick = tokio::time::interval(cfg.poll);
            profile_tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
            let mut last_public = source.is_public_network();
            loop {
                let d = decide_with_profile(&snap, &cfg, paused, last_public);
                let mut status = apply(&d, &cfg, &tls, &active_router, &hooks, &hosts2, &mut current).await;
                if let Some(reason) = &retired_reason
                    && let SharingStatus::Sharing { addrs, .. } = status
                {
                    status = SharingStatus::Retired { reason: reason.clone(), addrs };
                }
                let _ = stx.send(status);
                tokio::select! {
                    ev = events.recv() => match ev {
                        Some(ev) => {
                            snap = ev.snapshot;
                            last_public = source.is_public_network();
                        }
                        None => break,
                    },
                    _ = profile_tick.tick() => {
                        let now_public = source.is_public_network();
                        if now_public == last_public {
                            continue;
                        }
                        last_public = now_public;
                    }
                    c = crx.recv() => match c {
                        Some(Cmd::Pause) => paused = true,
                        Some(Cmd::Resume) => paused = false,
                        Some(Cmd::Approve(n)) => {
                            if !cfg.approved.iter().any(|a| a.gateway_ip == n.gateway_ip && a.gateway_mac.eq_ignore_ascii_case(&n.gateway_mac)) {
                                cfg.approved.push(n);
                            }
                        }
                        Some(Cmd::RemoveApproved(ip, mac)) => {
                            cfg.approved.retain(|a| !(a.gateway_ip == ip && a.gateway_mac.eq_ignore_ascii_case(&mac)));
                        }
                        Some(Cmd::SetShareOptions(opts)) => {
                            cfg.share = opts;
                        }
                        Some(Cmd::Retire(r, reason)) => {
                            // Tear down the normal listener so every existing session is cut
                            // and the new retired router serves on the same addresses.
                            if let Some((_, l)) = current.take() {
                                l.stop().await;
                            }
                            active_router = r;
                            retired_reason = Some(reason);
                            paused = false;
                        }
                        Some(Cmd::CutConnections) => {
                            if let Some((_, l)) = current.as_ref() {
                                l.cut_connections();
                            }
                            continue;
                        }
                        Some(Cmd::Stop) | None => break,
                    },
                }
            }
            if let Some((_, l)) = current.take() {
                l.stop().await;
            }
            hosts2.set(Vec::<String>::new());
            watcher.abort();
            let _ = stx.send(SharingStatus::Stopped);
        });
        LanRunner { status: srx, snapshot: snap_rx_out, cmd: ctx, hosts, task }
    }

    pub fn status(&self) -> watch::Receiver<SharingStatus> {
        self.status.clone()
    }

    pub fn snapshot(&self) -> NetworkSnapshot {
        self.snapshot.borrow().clone()
    }

    /// The live Host allowlist shared with the LAN listener.
    pub fn host_allowlist(&self) -> Arc<HostAllowlist> {
        self.hosts.clone()
    }

    /// The Host names the listener answers to now.
    pub fn hosts(&self) -> Vec<String> {
        self.hosts.list()
    }

    /// "Pause sharing": closes the listener until `resume`.
    pub async fn pause(&self) {
        let _ = self.cmd.send(Cmd::Pause).await;
    }

    pub async fn resume(&self) {
        let _ = self.cmd.send(Cmd::Resume).await;
    }

    /// "Share here too": approve the current network (wave 2 stores it in
    /// `instance.approved_networks` first).
    pub async fn approve(&self, n: ApprovedNetwork) {
        let _ = self.cmd.send(Cmd::Approve(n)).await;
    }

    pub async fn remove_approved(&self, gateway_ip: std::net::Ipv4Addr, gateway_mac: String) {
        let _ = self.cmd.send(Cmd::RemoveApproved(gateway_ip, gateway_mac)).await;
    }

    pub async fn set_share_options(&self, opts: ShareOptions) {
        let _ = self.cmd.send(Cmd::SetShareOptions(opts)).await;
    }

    /// Switches to retired mode (serving only the signed hello / notice page).
    pub async fn retire(&self, router: Router, reason: String) {
        let _ = self.cmd.send(Cmd::Retire(router, reason)).await;
    }

    /// Cuts all open LAN connections immediately (fencing, lock).
    pub async fn cut_connections(&self) {
        let _ = self.cmd.send(Cmd::CutConnections).await;
    }

    /// Stops sharing without consuming self (when held behind Arc/Mutex).
    pub async fn request_stop(&self) {
        let _ = self.cmd.send(Cmd::Stop).await;
    }

    /// Stops sharing and waits for the listener to close.
    pub async fn stop(self) {
        let _ = self.cmd.send(Cmd::Stop).await;
        let _ = self.task.await;
    }
}

async fn apply(
    d: &Decision,
    cfg: &RunnerConfig,
    tls: &Arc<TlsManager>,
    router: &Router,
    hooks: &LanHooks,
    hosts: &Arc<HostAllowlist>,
    current: &mut Option<(Vec<SocketAddr>, LanListener)>,
) -> SharingStatus {
    match d {
        Decision::PauseOwner | Decision::PauseNetwork { .. } | Decision::PausePublicNetwork => {
            if let Some((_, l)) = current.take() {
                l.stop().await;
            }
            hosts.set(Vec::<String>::new());
            match d {
                Decision::PauseNetwork { network } => SharingStatus::PausedNetwork { network: network.clone() },
                Decision::PausePublicNetwork => {
                    SharingStatus::PausedPublicNetwork { message: super::net::PUBLIC_NETWORK_MESSAGE.into() }
                }
                _ => SharingStatus::PausedOwner,
            }
        }
        Decision::Serve { addrs, names } => {
            if let Err(e) = tls.ensure_leaf(names) {
                return SharingStatus::Failed { error: e.to_string() };
            }
            let mut allow: Vec<String> = names.clone();
            allow.extend(cfg.extra_hosts.iter().cloned());
            hosts.set(allow);
            if current.as_ref().is_some_and(|(a, _)| a == addrs) {
                let bound = current.as_ref().map(|(_, l)| l.local_addrs().to_vec()).unwrap_or_default();
                return SharingStatus::Sharing { addrs: bound, names: names.clone() };
            }
            if let Some((_, l)) = current.take() {
                l.stop().await;
            }
            let started = match cfg.test_bind {
                Some(ip) => {
                    LanListener::start_loopback(
                        &[SocketAddr::new(ip, 0)],
                        tls.server_config(),
                        router.clone(),
                        hooks.clone(),
                        hosts.clone(),
                    )
                    .await
                }
                None => {
                    LanListener::start(
                        addrs,
                        cfg.share.allow_cgnat,
                        tls.server_config(),
                        router.clone(),
                        hooks.clone(),
                        hosts.clone(),
                    )
                    .await
                }
            };
            match started {
                Ok(l) => {
                    let bound = l.local_addrs().to_vec();
                    *current = Some((addrs.clone(), l));
                    SharingStatus::Sharing { addrs: bound, names: names.clone() }
                }
                Err(e) => SharingStatus::Failed { error: e.to_string() },
            }
        }
    }
}
