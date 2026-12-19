//! `crewline serve --desktop`: the program the desktop window starts.
//!
//! - The window writes a per-launch secret as the first line of stdin, never
//!   on the command line or in a file, where other OS users could read it.
//! - It listens on 127.0.0.1 only, and prints one JSON line on stdout when
//!   ready: {"event":"ready","url":...,"state":"ready"|"recovery"}.
//! - It exits when stdin closes, so a window that crashes or is killed
//!   leaves nothing running (plan, 2.1).

use std::io::{BufRead, Read, Write};
use std::net::{Ipv4Addr, SocketAddr};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use serde_json::json;
use tokio::net::TcpListener;

use super::{App, Mode, Recovery, router};
use crate::config::{self, Storage};
use crate::error::{Error, Result};
use crate::ops::{self, DataLock, RunInfo, upgrade};
use crate::service::Service;

pub struct Options {
    pub data_dir: PathBuf,
    pub port: Option<u16>,
    pub allow_network_fs: bool,
}

/// Prints one protocol line for the window.
pub fn emit(v: serde_json::Value) {
    let mut out = std::io::stdout().lock();
    let _ = writeln!(out, "{v}");
    let _ = out.flush();
}

/// Reads the launch secret: the first line of stdin, 64 hex characters.
fn read_secret() -> Result<String> {
    let mut line = String::new();
    std::io::stdin().lock().take(256).read_line(&mut line)?;
    let s = line.trim();
    if s.len() != 64 || !s.chars().all(|c| c.is_ascii_hexdigit()) {
        return Err(Error::Refused(
            "serve --desktop expects the launch secret (64 hex characters) as the first line of stdin".into(),
        ));
    }
    Ok(s.to_ascii_lowercase())
}

pub async fn run(opts: Options) -> Result<()> {
    // When this desktop folder holds an active desktop-hosted workspace
    // (<data>/hosted/crewline.db), launch the two-listener hosted runtime.
    if crate::features::lan::host::is_hosted(&opts.data_dir) {
        return crate::features::lan::hosted::run(crate::features::lan::hosted::HostedOptions {
            data_dir: opts.data_dir,
            port: opts.port,
            lan_port: None,
            allow_network_fs: opts.allow_network_fs,
        })
        .await;
    }
    let dir = opts.data_dir.clone();
    config::prepare_data_dir(&dir)?;
    let storage = Storage::inspect(&dir);
    storage.refuse_network(&dir, opts.allow_network_fs)?;
    let lock = Arc::new(DataLock::try_acquire(&dir)?);
    let secret = tokio::task::spawn_blocking(read_secret).await.map_err(|e| Error::Refused(e.to_string()))??;

    let lock2 = lock.clone();
    let opened = tokio::task::spawn_blocking(move || upgrade::open_desktop(&lock2))
        .await
        .map_err(|e| Error::Refused(e.to_string()))??;
    let (mode, state) = match opened {
        upgrade::Opened::Ready { store, upgraded } => {
            if let Some((from, to)) = upgraded {
                eprintln!("crewline: upgraded the workspace from schema {from} to {to}; snapshot kept in snapshots/");
            }
            let svc = Service::new(Arc::new(store));
            if let Err(e) = svc.prune_receipts() {
                eprintln!("crewline: could not prune op receipts: {e}");
            }
            (Mode::Normal(Arc::new(svc)), "ready")
        }
        upgrade::Opened::Newer { file, program, offers } => {
            eprintln!("crewline: the workspace is from a newer Crewline (schema {file}); serving the restore offer");
            (
                Mode::Recovery(Recovery { reason: "newer_schema", file_schema: file, program_schema: program, offers }),
                "recovery",
            )
        }
    };

    // Reuse the last port when free, so the window's own storage (theme)
    // stays with the same origin across launches.
    let last = std::fs::read_to_string(dir.join("last-port")).ok().and_then(|s| s.trim().parse::<u16>().ok());
    let mut listener = None;
    for port in [opts.port, last, Some(0)].into_iter().flatten() {
        if let Ok(l) = TcpListener::bind(SocketAddr::from((Ipv4Addr::LOCALHOST, port))).await {
            listener = Some(l);
            break;
        }
        if opts.port == Some(port) {
            return Err(Error::Refused(format!("port {port} on 127.0.0.1 is in use")));
        }
    }
    let listener = listener.ok_or_else(|| Error::Refused("could not listen on 127.0.0.1".into()))?;
    let port = listener.local_addr()?.port();
    let _ = std::fs::write(dir.join("last-port"), port.to_string());
    ops::write_run_info(
        &dir,
        &RunInfo { pid: std::process::id(), port, started_at: crate::clock::now(), version: upgrade::VERSION.into() },
    )?;

    let app = Arc::new(App::new(mode, port, secret, lock.clone(), storage));
    crate::features::calendar::start(&app);
    // The desktop scheduler (release_ops): today's backup and the reminders
    // missed while the app was closed at once, then every few minutes.
    crate::features::release_ops::wiring::start_desktop(&app);
    // S1 offline copies: tidy half-built copies and resume enabled workers.
    crate::features::sync_s1::wiring::start_desktop(&app);
    let (stop_tx, stop_rx) = tokio::sync::watch::channel(false);

    // Keep reading stdin; when it closes, the window is gone.
    let stdin_stop = stop_tx.clone();
    std::thread::spawn(move || {
        let mut sink = [0u8; 256];
        let mut stdin = std::io::stdin().lock();
        loop {
            match stdin.read(&mut sink) {
                Ok(0) | Err(_) => break,
                Ok(_) => {}
            }
        }
        let _ = stdin_stop.send(true);
    });
    let sig_stop = stop_tx.clone();
    tokio::spawn(async move {
        let mut term = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()).ok();
        tokio::select! {
            _ = tokio::signal::ctrl_c() => {},
            _ = async { if let Some(t) = term.as_mut() { t.recv().await; } else { std::future::pending::<()>().await } } => {},
        }
        let _ = sig_stop.send(true);
    });

    emit(json!({ "event": "ready", "url": format!("http://127.0.0.1:{port}/"), "port": port, "state": state }));

    let mut wait = stop_rx.clone();
    let exit_dir = dir.clone();
    let shutdown = async move {
        let _ = wait.wait_for(|stop| *stop).await;
        // Open live streams would hold a graceful shutdown forever.
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_secs(2)).await;
            ops::remove_run_info(&exit_dir);
            std::process::exit(0);
        });
    };
    axum::serve(listener, router(app)).with_graceful_shutdown(shutdown).await?;
    ops::remove_run_info(&dir);
    drop(lock);
    Ok(())
}
