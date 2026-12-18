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
    /// "Pause sharing" (2.6); only `resume` ends it.
    PausedOwner,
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
    PauseOwner,
}

/// The pure part of the runner.
pub fn decide(snap: &NetworkSnapshot, cfg: &RunnerConfig, owner_paused: bool) -> Decision {
    if owner_paused {
        return Decision::PauseOwner;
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
    Stop,
}

/// The running sharing loop.
pub struct LanRunner {
    status: watch::Receiver<SharingStatus>,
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
        let (ctx, mut crx) = mpsc::channel(8);
        let hosts = HostAllowlist::new(Vec::<String>::new());
        let hosts2 = hosts.clone();
        let task = tokio::spawn(async move {
            let (snap_rx, mut events, watcher) = super::net::watch_network(source, cfg.poll);
            let mut cfg = cfg;
            let mut paused = owner_paused;
            let mut current: Option<(Vec<SocketAddr>, LanListener)> = None;
            let mut snap = snap_rx.borrow().clone();
            loop {
                let d = decide(&snap, &cfg, paused);
                let status = apply(&d, &cfg, &tls, &router, &hooks, &hosts2, &mut current).await;
                let _ = stx.send(status);
                tokio::select! {
                    ev = events.recv() => match ev {
                        Some(ev) => snap = ev.snapshot,
                        None => break,
                    },
                    c = crx.recv() => match c {
                        Some(Cmd::Pause) => paused = true,
                        Some(Cmd::Resume) => paused = false,
                        Some(Cmd::Approve(n)) => {
                            if !cfg.approved.contains(&n) {
                                cfg.approved.push(n);
                            }
                        }
                        Some(Cmd::Stop) | None => break,
                    },
                }
            }
            if let Some((_, l)) = current.take() {
                l.stop().await;
            }
            watcher.abort();
            let _ = stx.send(SharingStatus::Stopped);
        });
        LanRunner { status: srx, cmd: ctx, hosts, task }
    }

    pub fn status(&self) -> watch::Receiver<SharingStatus> {
        self.status.clone()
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
        Decision::PauseOwner | Decision::PauseNetwork { .. } => {
            if let Some((_, l)) = current.take() {
                l.stop().await;
            }
            hosts.set(Vec::<String>::new());
            match d {
                Decision::PauseNetwork { network } => SharingStatus::PausedNetwork { network: network.clone() },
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
