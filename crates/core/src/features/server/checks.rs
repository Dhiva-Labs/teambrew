//! Setup Step 4's checks (plan, 9.3) and the server lines `teambrew doctor`
//! adds: the address, HTTPS and its certificate, proxy headers, local disk,
//! the backup folder and the first backup.

use std::path::Path;

use serde::Serialize;

use super::{Runtime, Seen, setup_link, store};
use crate::config::Storage;
use crate::db;
use crate::ops::doctor::{Check, Level};

#[derive(Clone, Debug, Serialize)]
pub struct Item {
    pub name: &'static str,
    /// ok | warn | fail
    pub level: &'static str,
    pub detail: String,
}

fn item(name: &'static str, level: &'static str, detail: impl Into<String>) -> Item {
    Item { name, level, detail: detail.into() }
}

/// What the proxy check says about the last request seen.
pub fn proxy_item(seen: Option<&Seen>, https: bool) -> Item {
    match seen {
        None => item("Proxy headers", "warn", "No request seen yet."),
        Some(s) if s.had_forwarded_header && s.through_trusted_proxy => item(
            "Proxy headers",
            "ok",
            format!(
                "Client addresses come from a trusted proxy ({}); your address shows as {}.",
                s.peer.map(|p| p.to_string()).unwrap_or_default(),
                s.client.map(|p| p.to_string()).unwrap_or_default()
            ),
        ),
        Some(s) if s.had_forwarded_header => item(
            "Proxy headers",
            "warn",
            format!(
                "A proxy at {} sends X-Forwarded-For, but it is not in TEAMBREW_TRUSTED_PROXIES, so every \
                 client shows as the proxy and the sign-in limiter counts them together.",
                s.peer.map(|p| p.to_string()).unwrap_or_default()
            ),
        ),
        Some(s) if https => item(
            "Proxy headers",
            "warn",
            format!(
                "No forwarded address arrived, so clients show as {}. Behind a proxy, set it to send \
                 X-Forwarded-For and list it in TEAMBREW_TRUSTED_PROXIES.",
                s.client.map(|p| p.to_string()).unwrap_or_default()
            ),
        ),
        Some(s) => item(
            "Proxy headers",
            "ok",
            format!(
                "No proxy in front; clients connect directly ({}).",
                s.client.map(|p| p.to_string()).unwrap_or_default()
            ),
        ),
    }
}

pub fn disk_items(dir: &Path) -> Vec<Item> {
    let mut out = Vec::new();
    let st = Storage::inspect(dir);
    let fs = st.fs_type.clone().unwrap_or_else(|| "unknown".into());
    out.push(if st.network {
        item("Local disk", "fail", format!("The data is on a network drive ({fs}). Move it to a local disk."))
    } else {
        item("Local disk", "ok", format!("The data is on local disk ({fs})."))
    });
    let probe = dir.join("backups").join(".write-check");
    out.push(match std::fs::write(&probe, b"x").and_then(|_| std::fs::remove_file(&probe)) {
        Ok(()) => item("Backup folder", "ok", format!("{} is writable.", dir.join("backups").display())),
        Err(e) => item("Backup folder", "fail", format!("{} is not writable: {e}", dir.join("backups").display())),
    });
    out.push(match super::backups::last_backup_time(dir) {
        Some(t) => item("First backup", "ok", format!("The latest backup was written at {}.", super::auth::iso(t))),
        None => item("First backup", "warn", "No backup yet. The nightly job writes one; or run `teambrew backup`."),
    });
    out
}

/// Step 4: the checks, run from the server itself.
pub fn setup_checks(rt: &Runtime, dir: &Path, request_host: &str) -> Vec<Item> {
    let cfg = &rt.cfg;
    let mut out = vec![if request_host.eq_ignore_ascii_case(&cfg.authority) {
        item("Address", "ok", format!("You reached this page at {}, the public address.", cfg.public_url))
    } else {
        item("Address", "fail", format!("You reached this page at {request_host}, not {}.", cfg.public_url))
    }];
    out.push(if cfg.https {
        let r = setup_link::check(&cfg.public_url);
        match r.reached {
            Ok(setup_link::Certificate::PubliclyTrusted) => {
                item("HTTPS", "ok", "HTTPS is on, with a publicly trusted certificate.")
            }
            Ok(kind) => item("HTTPS", "warn", format!("HTTPS is on; the certificate is {}.", kind.describe())),
            Err(e) => item(
                "HTTPS",
                "warn",
                format!(
                    "HTTPS is on, but this server could not reach its own address to look at the certificate ({e})."
                ),
            ),
        }
    } else if cfg.insecure() {
        item(
            "HTTPS",
            "warn",
            "Plain http (TEAMBREW_ALLOW_INSECURE_HTTP): passwords and cookies cross the network unencrypted.",
        )
    } else {
        item("HTTPS", "ok", "Plain http on this machine only (loopback), which is allowed for one person here.")
    });
    let seen = rt.seen.lock().ok().and_then(|s| s.clone());
    out.push(proxy_item(seen.as_ref(), cfg.https));
    out.extend(disk_items(dir));
    out
}

/// The lines `teambrew doctor` adds for a server data folder.
pub fn doctor(dir: &Path) -> Vec<Check> {
    let level = |l: &str| match l {
        "ok" => Level::Ok,
        "warn" => Level::Warn,
        _ => Level::Fail,
    };
    let mut out = Vec::new();
    let Ok(conn) = db::connect_untrusted(&crate::ops::db_path(dir)) else { return out };
    let mode: Option<String> = conn.query_row("SELECT mode FROM instance LIMIT 1", [], |r| r.get(0)).ok();
    if mode.as_deref() != Some("server") {
        return out;
    }
    if let Ok(s) = store::setup_state(&conn) {
        out.push(Check {
            name: "setup",
            level: if s.owner_ready { Level::Ok } else { Level::Warn },
            detail: if !s.owner_ready {
                "no owner yet; run `teambrew setup-link` and open the link".into()
            } else if s.completed_at.is_none() {
                format!("the owner exists; setup is at step {} of 4", s.step)
            } else {
                "finished".into()
            },
        });
    }
    if let Ok(e) = store::epoch(&conn) {
        out.push(Check { name: "epoch", level: Level::Ok, detail: e.to_string() });
    }
    if let Ok(Some(url)) = store::setting(&conn, "public_url") {
        out.push(Check { name: "public address", level: Level::Ok, detail: url.as_str().unwrap_or("").to_string() });
    }
    match store::setting(&conn, "last_request") {
        Ok(Some(v)) => {
            let via = v["through_trusted_proxy"].as_bool().unwrap_or(false);
            let fwd = v["had_forwarded_header"].as_bool().unwrap_or(false);
            let client = v["client"].as_str().unwrap_or("unknown");
            let peer = v["peer"].as_str().unwrap_or("unknown");
            let (lvl, detail) = if fwd && via {
                (
                    "ok",
                    format!(
                        "the last client was {client}, forwarded by the trusted proxy {peer} (at {})",
                        v["at"].as_str().unwrap_or("")
                    ),
                )
            } else if fwd {
                ("warn", format!("a proxy at {peer} sends X-Forwarded-For but is not trusted; clients show as {peer}"))
            } else {
                ("ok", format!("the last client connected directly from {client}"))
            };
            out.push(Check { name: "client address", level: level(lvl), detail });
        }
        _ => out.push(Check { name: "client address", level: Level::Warn, detail: "no request seen yet".into() }),
    }
    let mail: Option<serde_json::Value> = store::setting(&conn, super::mail::SETTING).ok().flatten();
    out.push(Check {
        name: "email",
        level: if mail.is_some() { Level::Ok } else { Level::Warn },
        detail: match mail {
            Some(m) => format!("SMTP {}:{}", m["host"].as_str().unwrap_or(""), m["port"]),
            None => "not configured: invites are copy-paste links and there are no email digests".into(),
        },
    });
    out.push(match super::backups::last_backup_time(dir) {
        Some(t) if !super::backups::banner(chrono::Utc::now(), Some(t)) => {
            Check { name: "nightly backup", level: Level::Ok, detail: format!("latest at {}", super::auth::iso(t)) }
        }
        Some(t) => Check {
            name: "nightly backup",
            level: Level::Warn,
            detail: format!("no backup in 48 hours (latest {}); is the server running?", super::auth::iso(t)),
        },
        None => Check { name: "nightly backup", level: Level::Warn, detail: "none yet".into() },
    });
    out.push(match std::fs::metadata(super::secrets::path(dir)) {
        Ok(m) => match crate::platform::mode_of(&m) {
            Some(mode) => Check {
                name: "secrets file",
                level: if mode & 0o077 == 0 { Level::Ok } else { Level::Fail },
                detail: format!("{} ({mode:o})", super::secrets::path(dir).display()),
            },
            None => Check {
                name: "secrets file",
                level: Level::Ok,
                detail: format!("{} (permissions not checked on this system)", super::secrets::path(dir).display()),
            },
        },
        Err(_) => {
            Check { name: "secrets file", level: Level::Warn, detail: "none yet; the server makes it at start".into() }
        }
    });
    out
}
