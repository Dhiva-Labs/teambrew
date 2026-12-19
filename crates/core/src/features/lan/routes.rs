//! HTTP routes for the LAN host engine, all under `/api/lan/...`:
//! - `GET  /api/lan/status`: Sharing panel data (status, IPs, `.local`, port,
//!   QR SVGs, CA fingerprint, approved networks, left-out interfaces,
//!   backups, firewall/public-network guidance, warnings, retired status)
//! - `GET  /api/lan/ca.pem`: Download team CA certificate (PEM)
//! - `GET  /api/lan/local-only-impact`: Teammates who lose access
//! - `GET  /api/lan/exports/{name}`: Download sealed archive or separate copy
//! - `POST /api/lan/share`: Convert local desktop workspace into desktop host
//! - `POST /api/lan/pause` / `POST /api/lan/resume`: Pause / resume sharing
//! - `POST /api/lan/networks/approve` / `DELETE /api/lan/networks`: Manage approved networks
//! - `POST /api/lan/options`: Share options (CGNAT, extra interfaces, advertise name)
//! - `POST /api/lan/invite`: Create a LAN invite link + QR code carrying CA pin
//! - `POST /api/lan/move-to-server`: Seal host, sign moved-to notice, write sealed archive, retire listener
//! - `POST /api/lan/make-local`: Convert back to local-only desktop, retire listener
//! - `POST /api/lan/separate-copy`: Fork a new local desktop copy
//! - `POST /api/lan/stop-answering`: Close retired LAN listener
//! - `POST /api/lan/backup`: Run a host backup now
//! - `POST /api/lan/backup/off-machine`: Configure off-machine backup folder & passphrase
//! - `POST /api/lan/restore-host`: Restore a host backup archive onto this desktop
//! - `POST /api/lan/fence`: Open cryptographic self-fencing endpoint (D17)
//! - `POST /api/lan/claim-host`: "This computer is the host" (2.7)

use std::net::Ipv4Addr;
use std::path::PathBuf;
use std::sync::Arc;

use axum::Json;
use axum::Router;
use axum::body::Body;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, get, post};
use chrono::{Duration, Utc};
use serde::Deserialize;
use serde_json::{Value, json};

use super::backup::{
    BackupTrigger, HostRestoreChoice, configure_off_machine, generate_passphrase, host_backup_status,
    restore_host_archive, run_host_backup,
};
use super::host::{
    FORK_PREFIX, FenceResult, SEALED_PREFIX, ShareInput, apply_fence, claim_host, hosted_dir, is_lan_box,
    local_only_impact, make_local_only, seal_for_server_move, separate_local_copy, share_on_network,
};
use super::hosted::{HostRuntime, open_hosted_pair};
use super::identity::SignedHello;
use super::join::{InviteLink, address_url, qr_svg};
use super::listener::LanLimits;
use super::net::{ApprovedNetwork, FIREWALL_MESSAGE, ShareOptions, SystemNet};
use super::runner::SharingStatus;
use super::service as lan_svc;
use crate::api::handlers::{ApiError, ApiResult, blocking, command, read, service, to_json};
use crate::api::{App, AppKind, CurrentActor, Mode};
use crate::error::{Error, invalid};
use crate::features::server::roles::WsRole;
use crate::features::server::{auth, crypto, service as sservice, store as sstore};
use crate::service::Service;

pub fn api_routes() -> Router<Arc<App>> {
    Router::new()
        .route("/api/lan/status", get(status))
        .route("/api/lan/ca.pem", get(download_ca))
        .route("/api/lan/local-only-impact", get(local_impact))
        .route("/api/lan/exports/{name}", get(download_export))
        .route("/api/lan/share", post(share))
        .route("/api/lan/pause", post(pause))
        .route("/api/lan/resume", post(resume))
        .route("/api/lan/networks/approve", post(approve_network))
        .route("/api/lan/networks", delete(remove_network))
        .route("/api/lan/options", post(update_options))
        .route("/api/lan/invite", post(create_lan_invite))
        .route("/api/lan/move-to-server", post(move_to_server))
        .route("/api/lan/make-local", post(make_local))
        .route("/api/lan/separate-copy", post(separate_copy))
        .route("/api/lan/stop-answering", post(stop_answering))
        .route("/api/lan/backup", post(backup_now))
        .route("/api/lan/backup/off-machine", post(set_off_machine))
        .route("/api/lan/backup/passphrase", get(new_passphrase))
        .route("/api/lan/restore-host", post(restore_host))
        .route("/api/lan/fence", post(fence))
        .route("/api/lan/claim-host", post(claim))
        .merge(super::join_routes::routes())
}

fn require_desktop(app: &App) -> Result<(), ApiError> {
    if app.kind != AppKind::Desktop {
        return Err(ApiError(Error::NotFound("route")));
    }
    Ok(())
}

fn require_host(app: &App) -> Result<Arc<HostRuntime>, ApiError> {
    app.slices.lan.host().ok_or_else(|| ApiError(Error::NotFound("desktop host")))
}

/// `GET /api/lan/ca.pem`: downloads the team CA certificate (PEM).
async fn download_ca(State(app): State<Arc<App>>) -> Result<Response, ApiError> {
    let pem = app.slices.lan.ca_pem().ok_or_else(|| ApiError(Error::NotFound("team CA")))?;
    Ok((
        StatusCode::OK,
        [
            (header::CONTENT_TYPE, "application/x-pem-file".to_string()),
            (header::CONTENT_DISPOSITION, "attachment; filename=\"crewline-team-ca.pem\"".to_string()),
            (header::CACHE_CONTROL, "no-store".to_string()),
        ],
        pem,
    )
        .into_response())
}

/// `GET /api/lan/status`: full Sharing panel facts.
async fn status(State(app): State<Arc<App>>) -> ApiResult {
    let Some(svc) = app.service() else {
        return Ok(Json(json!({ "hosted": false, "lan_box": false })));
    };
    let host_rt = app.slices.lan.host();
    let lan_identity = app.slices.lan.identity();

    let db_facts = read(&app, |c| {
        let lan_inst = lan_svc::load(c)?;
        let lock = crate::features::moves::lock_state(c)?;
        let info = crate::ops::file_info(c)?;
        let ep = sstore::epoch(c)?;
        let hosted_by: Option<String> = c.query_row("SELECT hosted_by FROM instance LIMIT 1", [], |r| r.get(0))?;
        let last_reachable = sstore::setting(c, "lan_last_reachable")?;
        let lan_box = is_lan_box(c);
        let teammates = local_only_impact(c)?.len();
        let active_sessions: i64 =
            c.query_row("SELECT count(*) FROM session WHERE stage = 'full'", [], |r| r.get(0))?;
        Ok((lan_inst, lock, info, ep, hosted_by, last_reachable, lan_box, teammates, active_sessions))
    })
    .await?;

    let (lan_inst, lock, info, ep, hosted_by, last_reachable, lan_box, teammates_count, active_sessions) = db_facts;
    let is_desktop_host = hosted_by.as_deref() == Some("desktop_app") || host_rt.is_some();

    let (sharing_status, snapshot, backups, hdir) = if let Some(rt) = &host_rt {
        let st = rt.status().await;
        let snap = rt.snapshot().await;
        let hd = rt.hosted_dir.clone();
        let s2 = svc.clone();
        let b = blocking(move || Ok(host_backup_status(&hd, &s2))).await?;
        (Some(st), Some(snap), Some(b), Some(rt.hosted_dir.clone()))
    } else {
        (None, None, None, None)
    };

    let port = lan_inst.port.unwrap_or(super::DEFAULT_PORT);
    let local_name = super::tls::local_hostname();
    let addrs: Vec<String> = match &sharing_status {
        Some(SharingStatus::Sharing { addrs, .. }) | Some(SharingStatus::Retired { addrs, .. }) => {
            addrs.iter().map(|a| a.ip().to_string()).collect()
        }
        _ => snapshot
            .as_ref()
            .map(|s| {
                s.shareable(&lan_inst.approved_networks, &lan_inst.share)
                    .into_iter()
                    .map(|(_, ip)| ip.to_string())
                    .collect()
            })
            .unwrap_or_default(),
    };
    let primary_host =
        addrs.iter().find(|a| !a.contains(':')).or_else(|| addrs.first()).cloned().or_else(|| local_name.clone());
    let address_link = primary_host.as_deref().map(|h| address_url(h, port));
    let address_qr_svg = address_link.as_deref().and_then(|u| qr_svg(u).ok());

    let left_out: Vec<Value> = snapshot
        .as_ref()
        .map(|s| {
            s.left_out(&lan_inst.approved_networks, &lan_inst.share)
                .into_iter()
                .map(|(iface, ip, why)| json!({ "iface": iface, "ip": ip.to_string(), "reason": why }))
                .collect()
        })
        .unwrap_or_default();

    let current_network = snapshot.as_ref().and_then(|s| s.current_network());
    let ca_fingerprint = lan_identity.as_ref().and_then(|i| i.tls.as_ref().map(|t| t.ca_pin().display()));
    let ca_sha256 = lan_identity.as_ref().and_then(|i| i.tls.as_ref().map(|t| t.ca_pin().to_hex()));

    Ok(Json(json!({
        "hosted": is_desktop_host,
        "lan_box": lan_box,
        "desktop": app.kind == AppKind::Desktop,
        "instance_id": info.instance_id,
        "hosted_dir": hdir.map(|p| p.display().to_string()),
        "epoch": { "counter": ep.counter, "nonce": ep.nonce },
        "highest_epoch_seen": lan_inst.highest_epoch_seen,
        "sharing": lan_inst.sharing,
        "paused_by": lan_inst.paused_by,
        "status": sharing_status,
        "port": port,
        "addresses": addrs,
        "local_name": local_name,
        "address_url": address_link,
        "address_qr_svg": address_qr_svg,
        "ca_fingerprint": ca_fingerprint,
        "ca_sha256": ca_sha256,
        "has_team_ca": ca_fingerprint.is_some(),
        "approved_networks": lan_inst.approved_networks,
        "current_network": current_network,
        "share_options": lan_inst.share,
        "advertise_name": lan_inst.advertise_name,
        "left_out": left_out,
        "sealed_at": lan_inst.sealed_at,
        "sealed_seq": lan_inst.sealed_seq,
        "lock": lock,
        "retired": app.slices.lan.retired(),
        "told_apps": app.slices.lan.told_count(),
        "teammates_count": teammates_count,
        "active_sessions": active_sessions,
        "last_reachable": last_reachable,
        "backups": backups,
        "warnings": app.slices.lan.warnings(),
        "firewall_hint": FIREWALL_MESSAGE,
        "checklist": [
            "Guest Wi-Fi or client isolation (some access points pass discovery but block connections)",
            "A Windows network set to Public (switch it to Private in Windows Settings)",
            "A firewall block rule (non-admin Windows users need an administrator to allow Crewline on Private networks)",
            "A VPN intercepting local traffic",
            "A different subnet or VLAN"
        ],
    })))
}

/// `GET /api/lan/local-only-impact`: teammates who lose access if made local only.
async fn local_impact(State(app): State<Arc<App>>) -> ApiResult {
    let people = read(&app, local_only_impact).await?;
    Ok(Json(json!({ "teammates": people })))
}

/// `GET /api/lan/exports/{name}`: downloads a sealed archive or separate local copy.
async fn download_export(State(app): State<Arc<App>>, Path(name): Path<String>) -> Result<Response, ApiError> {
    if !(name.starts_with(SEALED_PREFIX) || name.starts_with(FORK_PREFIX)) || !name.ends_with(".tar") {
        return Err(ApiError(Error::NotFound("file")));
    }
    if name.contains('/') || name.contains('\\') || name.contains("..") {
        return Err(ApiError(Error::NotFound("file")));
    }
    let dir = app.slices.lan.host().map(|h| h.hosted_dir.clone()).unwrap_or_else(|| app.dir.clone());
    let path = dir.join("exports").join(&name);
    if !path.is_file() {
        return Err(ApiError(Error::NotFound("file")));
    }
    let bytes = blocking(move || Ok(std::fs::read(&path)?)).await?;
    Ok((
        StatusCode::OK,
        [
            (header::CONTENT_TYPE, "application/x-tar".to_string()),
            (header::CONTENT_DISPOSITION, format!("attachment; filename=\"{name}\"")),
        ],
        Body::from(bytes),
    )
        .into_response())
}

/// `POST /api/lan/share`: converts this local desktop workspace into a
/// desktop host in `<data>/hosted/` and starts the LAN listener live.
async fn share(State(app): State<Arc<App>>, Json(body): Json<ShareInput>) -> ApiResult {
    require_desktop(&app)?;
    if app.slices.lan.host().is_some() {
        return Err(ApiError(Error::Conflict("This workspace is already shared on your network.".into())));
    }
    let data_dir = app.dir.clone();
    let body2 = body.clone();
    let report = blocking(move || share_on_network(&data_dir, &body2, &SystemNet)).await?;

    // Switch this running desktop app in-place onto `<data>/hosted/` and start the LAN listener!
    let data_dir = app.dir.clone();
    let local_port = app.port;
    let secret = app.secret.clone();
    let desktop_lock = app.lock.clone();
    let storage = app.storage.clone();
    let pair = blocking(move || {
        open_hosted_pair(
            &data_dir,
            local_port,
            secret,
            desktop_lock,
            storage,
            Arc::new(SystemNet),
            LanLimits::default(),
            None,
            true,
        )
    })
    .await?;

    if let Some(svc) = pair.local_app.service() {
        *app.mode.write().unwrap_or_else(|e| e.into_inner()) = Mode::Normal(svc);
    }
    if let Some(srt) = pair.local_app.slices.server.runtime() {
        app.slices.server.install_arc(srt.clone());
    }
    if let Some(id) = pair.local_app.slices.lan.identity() {
        app.slices.lan.install_identity(id);
    }
    app.slices.lan.install_host(pair.host_rt.clone());
    app.slices.lan.set_lan_port(Some(pair.host_rt.port));
    pair.host_rt.start_runner().await?;
    crate::features::calendar::start(&pair.lan_app);
    // Keep the hosted DataLock alive for the lifetime of the HostRuntime by leaking it only on process exit?
    // Better: hold it on app.slices.lan!
    app.slices.lan.hold_hosted_lock(pair.hosted_lock);

    to_json(report)
}

/// `POST /api/lan/pause`: Pause sharing (persisted across restarts).
async fn pause(State(app): State<Arc<App>>, CurrentActor(actor): CurrentActor, headers: HeaderMap) -> ApiResult {
    let rt = require_host(&app)?;
    let updated = command(&app, &actor, &headers, |w| {
        lan_svc::cmd_set_sharing(w, lan_svc::Sharing::Paused, Some(lan_svc::PausedBy::Owner))
    })
    .await?;
    rt.pause().await;
    Ok(Json(json!({ "ok": true, "sharing": updated.sharing, "paused_by": updated.paused_by })))
}

/// `POST /api/lan/resume`: Resume sharing after an owner pause.
async fn resume(State(app): State<Arc<App>>, CurrentActor(actor): CurrentActor, headers: HeaderMap) -> ApiResult {
    let rt = require_host(&app)?;
    let locked = read(&app, crate::features::moves::lock_state).await?;
    if let Some(l) = locked {
        return Err(ApiError(Error::Refused(format!("This host is locked ({}) and cannot resume sharing.", l.reason))));
    }
    let updated = command(&app, &actor, &headers, |w| lan_svc::cmd_set_sharing(w, lan_svc::Sharing::On, None)).await?;
    rt.resume().await;
    Ok(Json(json!({ "ok": true, "sharing": updated.sharing })))
}

#[derive(Deserialize)]
struct ApproveNetworkBody {
    #[serde(default)]
    gateway_ip: Option<Ipv4Addr>,
    #[serde(default)]
    gateway_mac: Option<String>,
    #[serde(default)]
    label: Option<String>,
}

/// `POST /api/lan/networks/approve`: "Share here too" (approves the current
/// network or the specified gateway IP+MAC).
async fn approve_network(
    State(app): State<Arc<App>>,
    CurrentActor(actor): CurrentActor,
    headers: HeaderMap,
    Json(b): Json<ApproveNetworkBody>,
) -> ApiResult {
    let rt = require_host(&app)?;
    let net = match (b.gateway_ip, b.gateway_mac) {
        (Some(ip), Some(mac)) => ApprovedNetwork {
            gateway_ip: ip,
            gateway_mac: mac.to_ascii_lowercase(),
            label: b.label,
            approved_at: Some(crate::clock::now()),
        },
        _ => {
            let mut cur = rt
                .snapshot()
                .await
                .current_network()
                .ok_or_else(|| ApiError(Error::Refused("No active network gateway was detected.".into())))?;
            cur.label = b.label;
            cur.approved_at = Some(crate::clock::now());
            cur
        }
    };
    let n2 = net.clone();
    let list = command(&app, &actor, &headers, move |w| lan_svc::cmd_approve_network(w, &n2)).await?;
    rt.approve_network(net).await;
    Ok(Json(json!({ "approved_networks": list })))
}

#[derive(Deserialize)]
struct RemoveNetworkBody {
    gateway_ip: Ipv4Addr,
    gateway_mac: String,
}

/// `DELETE /api/lan/networks`: removes an approved network.
async fn remove_network(
    State(app): State<Arc<App>>,
    CurrentActor(actor): CurrentActor,
    headers: HeaderMap,
    Json(b): Json<RemoveNetworkBody>,
) -> ApiResult {
    let rt = require_host(&app)?;
    let ip = b.gateway_ip;
    let mac = b.gateway_mac.clone();
    let list = command(&app, &actor, &headers, move |w| lan_svc::cmd_remove_approved_network(w, ip, &mac)).await?;
    rt.remove_approved_network(b.gateway_ip, b.gateway_mac).await;
    Ok(Json(json!({ "approved_networks": list })))
}

#[derive(Deserialize)]
struct ShareOptionsBody {
    #[serde(default)]
    allow_cgnat: Option<bool>,
    #[serde(default)]
    extra_interfaces: Option<Vec<String>>,
    #[serde(default)]
    advertise_name: Option<bool>,
}

/// `POST /api/lan/options`: updates CGNAT opt-in, extra interfaces, and
/// mDNS workspace-name advertising.
async fn update_options(
    State(app): State<Arc<App>>,
    CurrentActor(actor): CurrentActor,
    headers: HeaderMap,
    Json(b): Json<ShareOptionsBody>,
) -> ApiResult {
    let rt = require_host(&app)?;
    let cur = read(&app, lan_svc::load).await?;
    let next = ShareOptions {
        allow_cgnat: b.allow_cgnat.unwrap_or(cur.share.allow_cgnat),
        extra_interfaces: b.extra_interfaces.unwrap_or(cur.share.extra_interfaces),
    };
    let n2 = next.clone();
    let adv = b.advertise_name;
    command(&app, &actor, &headers, move |w| {
        lan_svc::cmd_set_share_options(w, &n2)?;
        if let Some(on) = adv {
            lan_svc::cmd_set_advertise_name(w, on)?;
        }
        Ok(())
    })
    .await?;
    rt.set_share_options(next.clone()).await;
    Ok(Json(json!({ "share_options": next, "advertise_name": adv.unwrap_or(cur.advertise_name) })))
}

#[derive(Deserialize)]
struct LanInviteBody {
    #[serde(default = "default_member")]
    role: String,
    #[serde(default)]
    email: Option<String>,
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    claims_user_id: Option<String>,
    #[serde(default)]
    projects: Vec<sstore::ProjectGrant>,
}

fn default_member() -> String {
    "member".into()
}

/// `POST /api/lan/invite`: creates a single-use invite and returns the full
/// LAN invite URL (`#t=...&ca=...&id=...`) plus its QR code SVG.
async fn create_lan_invite(
    State(app): State<Arc<App>>,
    CurrentActor(actor): CurrentActor,
    headers: HeaderMap,
    Json(b): Json<LanInviteBody>,
) -> ApiResult {
    let lan_st = app
        .slices
        .lan
        .identity()
        .ok_or_else(|| ApiError(Error::Refused("Sharing is not enabled on this workspace.".into())))?;
    let tls =
        lan_st.tls.as_ref().ok_or_else(|| ApiError(Error::Refused("This server has no built-in team CA.".into())))?;
    let role = WsRole::parse(&b.role)
        .filter(|r| *r != WsRole::Owner)
        .ok_or_else(|| ApiError(invalid("The role is admin, member or guest.")))?;

    let token = crypto::new_token();
    let expires = auth::iso(Utc::now() + Duration::days(auth::INVITE_DAYS));
    let inv = sservice::NewInvite {
        token_hash: crypto::sha256_hex(&token),
        role,
        projects: b.projects,
        claims_user_id: b.claims_user_id.filter(|s| !s.is_empty()),
        email: b.email,
        name: b.name,
        expires_at: expires,
    };
    let id = command(&app, &actor, &headers, move |w| sservice::create_invite(w, &inv)).await?;
    let (instance_id, port) = read(&app, |c| {
        let iid: String = c.query_row("SELECT instance_id FROM instance LIMIT 1", [], |r| r.get(0))?;
        let p = lan_svc::load(c)?.port.unwrap_or(super::DEFAULT_PORT);
        Ok((iid, p))
    })
    .await?;

    let mut addrs: Vec<String> = Vec::new();
    if let Some(rt) = app.slices.lan.host() {
        match rt.status().await {
            SharingStatus::Sharing { addrs: a, .. } => {
                addrs = a.into_iter().map(|s| s.ip().to_string()).collect();
            }
            _ => {
                let snap = rt.snapshot().await;
                let li = read(&app, lan_svc::load).await?;
                addrs = snap
                    .shareable(&li.approved_networks, &li.share)
                    .into_iter()
                    .map(|(_, ip)| ip.to_string())
                    .collect();
            }
        }
    } else if let Some(url) = lan_st.info.read().ok().and_then(|i| i.public_url.clone())
        && let Ok(u) = url::Url::parse(&url)
        && let Some(h) = u.host_str()
    {
        addrs.push(h.trim_start_matches('[').trim_end_matches(']').to_string());
    }
    let local_name = super::tls::local_hostname();
    let main = addrs
        .iter()
        .find(|a| !a.contains(':'))
        .or_else(|| addrs.first())
        .cloned()
        .or_else(|| local_name.clone())
        .unwrap_or_else(|| "127.0.0.1".into());
    let alt: Vec<String> = addrs.into_iter().filter(|a| a != &main).collect();

    let link = InviteLink { host: main, port, token, ca: tls.ca_pin(), instance_id, alt, local_name }.to_url();
    let qr = qr_svg(&link)?;
    let id2 = id.clone();
    let row = read(&app, move |c| sstore::invite(c, &id2)).await?;
    Ok(Json(json!({
        "invite": row,
        "link": link,
        "qr_svg": qr,
        "ca_fingerprint": tls.ca_pin().display(),
    })))
}

#[derive(Deserialize)]
struct MoveToServerBody {
    #[serde(default)]
    moved_to: Option<String>,
}

/// `POST /api/lan/move-to-server`: disconnects Google links, seals the host,
/// signs the `moved-to` notice, writes a sealed archive, and switches the
/// LAN listener to retired mode.
async fn move_to_server(
    State(app): State<Arc<App>>,
    CurrentActor(actor): CurrentActor,
    Json(b): Json<MoveToServerBody>,
) -> ApiResult {
    let rt = require_host(&app)?;
    // Disconnect Google links while this host still holds tokens (D23).
    let (a2, ac) = (app.clone(), actor.clone());
    let google = blocking(move || crate::features::calendar::disconnect_all(&a2, &ac, "moved")).await?;
    let svc = service(&app)?;
    let hdir = rt.hosted_dir.clone();
    let report = blocking(move || seal_for_server_move(&hdir, &svc, &actor, b.moved_to.as_deref())).await?;
    rt.switch_to_retired(report.notice.clone()).await;
    let mut v = serde_json::to_value(&report).map_err(Error::from)?;
    v["google_disconnected"] = json!(google.disconnected);
    v["google_waiting"] = json!(google.waiting_for_google);
    to_json(v)
}

#[derive(Deserialize)]
struct ConfirmBody {
    #[serde(default)]
    confirm: bool,
}

/// `POST /api/lan/make-local`: backs up hosted DB, converts back to a local
/// desktop DB (preserving owner's stdio tokens), switches LAN listener to
/// retired mode ("This workspace is no longer shared"), and swaps this
/// window onto the new local desktop DB.
async fn make_local(
    State(app): State<Arc<App>>,
    CurrentActor(actor): CurrentActor,
    Json(b): Json<ConfirmBody>,
) -> ApiResult {
    require_desktop(&app)?;
    let rt = require_host(&app)?;
    if !b.confirm {
        return Err(ApiError(Error::Refused(
            "Confirm first: teammates will lose access when this workspace becomes local only.".into(),
        )));
    }
    let (a2, ac) = (app.clone(), actor.clone());
    let _ = blocking(move || crate::features::calendar::disconnect_all(&a2, &ac, "moved")).await?;
    let svc = service(&app)?;
    let desktop_dir = rt.desktop_dir.clone();
    let report = blocking(move || make_local_only(&desktop_dir, &svc, &actor)).await?;

    // Keep the retired LAN listener answering "This workspace is no longer shared"
    // while the app stays open, until "Stop answering" or quit.
    rt.switch_to_retired(report.notice.clone()).await;

    // Swap the owner's desktop window onto the brand-new local desktop DB!
    let new_db = report.desktop_db.clone();
    let new_svc = blocking(move || Ok(Arc::new(Service::new(Arc::new(crate::db::Store::open(&new_db)?))))).await?;
    *app.mode.write().unwrap_or_else(|e| e.into_inner()) = Mode::Normal(new_svc);

    to_json(report)
}

/// `POST /api/lan/separate-copy`: takes a separate local copy (new instance_id,
/// all credentials and tokens stripped).
async fn separate_copy(State(app): State<Arc<App>>, CurrentActor(actor): CurrentActor) -> ApiResult {
    let rt = require_host(&app)?;
    let svc = service(&app)?;
    let desktop_dir = rt.desktop_dir.clone();
    let report = blocking(move || separate_local_copy(&desktop_dir, &svc, &actor)).await?;
    if report.opened_locally {
        rt.stop_sharing_now().await;
        let new_db = report.path.clone();
        let new_svc = blocking(move || Ok(Arc::new(Service::new(Arc::new(crate::db::Store::open(&new_db)?))))).await?;
        *app.mode.write().unwrap_or_else(|e| e.into_inner()) = Mode::Normal(new_svc);
    }
    to_json(report)
}

/// `POST /api/lan/stop-answering`: closes the retired LAN listener.
async fn stop_answering(State(app): State<Arc<App>>) -> ApiResult {
    let rt = require_host(&app)?;
    rt.stop_sharing_now().await;
    app.slices.lan.set_retired(None);
    Ok(Json(json!({ "ok": true })))
}

/// `POST /api/lan/backup`: runs a host backup now (local + off-machine encrypted copy).
async fn backup_now(State(app): State<Arc<App>>) -> ApiResult {
    let rt = require_host(&app)?;
    let svc = service(&app)?;
    let hdir = rt.hosted_dir.clone();
    let rep = blocking(move || run_host_backup(&hdir, &svc, BackupTrigger::Manual)).await?;
    to_json(rep)
}

#[derive(Deserialize)]
struct OffMachineBody {
    folder: String,
    passphrase: String,
}

/// `POST /api/lan/backup/off-machine`: sets the off-machine backup folder and
/// passphrase (refusing cloud-sync folders) and runs an immediate backup.
async fn set_off_machine(State(app): State<Arc<App>>, Json(b): Json<OffMachineBody>) -> ApiResult {
    let rt = require_host(&app)?;
    let svc = service(&app)?;
    let desktop_dir = rt.desktop_dir.clone();
    let hdir = rt.hosted_dir.clone();
    let folder = PathBuf::from(b.folder.trim());
    let pass = b.passphrase;
    let setting = blocking(move || {
        let s = configure_off_machine(&desktop_dir, &hdir, &svc, &folder, &pass)?;
        let _ = run_host_backup(&hdir, &svc, BackupTrigger::Manual)?;
        Ok(s)
    })
    .await?;
    to_json(setting)
}

/// `GET /api/lan/backup/passphrase`: generates a suggested passphrase.
async fn new_passphrase() -> ApiResult {
    Ok(Json(json!({ "passphrase": generate_passphrase() })))
}

#[derive(Deserialize)]
struct RestoreHostBody {
    /// Path to the host backup archive on disk (or uploaded file path).
    archive_path: String,
    choice: HostRestoreChoice,
    #[serde(default)]
    passphrase: Option<String>,
    #[serde(default)]
    allow_without_passphrase: bool,
    #[serde(default)]
    epoch_above: Option<u64>,
}

/// `POST /api/lan/restore-host`: restores a host backup archive onto this desktop.
async fn restore_host(State(app): State<Arc<App>>, Json(b): Json<RestoreHostBody>) -> ApiResult {
    require_desktop(&app)?;
    if let Some(rt) = app.slices.lan.host() {
        rt.stop_sharing_now().await;
    }
    app.slices.lan.release_hosted_lock();
    let data_dir = app.dir.clone();
    let archive = PathBuf::from(b.archive_path.trim());
    let report = blocking(move || {
        restore_host_archive(
            &data_dir,
            &archive,
            b.choice,
            b.passphrase.as_deref(),
            b.allow_without_passphrase,
            b.epoch_above,
        )
    })
    .await?;

    // Open the newly restored hosted workspace live.
    let data_dir = app.dir.clone();
    let local_port = app.port;
    let secret = app.secret.clone();
    let desktop_lock = app.lock.clone();
    let storage = app.storage.clone();
    let pair = blocking(move || {
        open_hosted_pair(
            &data_dir,
            local_port,
            secret,
            desktop_lock,
            storage,
            Arc::new(SystemNet),
            LanLimits::default(),
            None,
            true,
        )
    })
    .await?;
    if let Some(svc) = pair.local_app.service() {
        *app.mode.write().unwrap_or_else(|e| e.into_inner()) = Mode::Normal(svc);
    }
    if let Some(srt) = pair.local_app.slices.server.runtime() {
        app.slices.server.install_arc(srt.clone());
    }
    if let Some(id) = pair.local_app.slices.lan.identity() {
        app.slices.lan.install_identity(id);
    }
    app.slices.lan.install_host(pair.host_rt.clone());
    app.slices.lan.set_lan_port(Some(pair.host_rt.port));
    pair.host_rt.start_runner().await?;
    app.slices.lan.hold_hosted_lock(pair.hosted_lock);

    to_json(report)
}

#[derive(Deserialize)]
struct FenceBody {
    hello: SignedHello,
}

/// `POST /api/lan/fence`: open self-fencing route (D17). Only a signed hello
/// verified against THIS host's own Ed25519 instance key with a higher epoch
/// stops sharing and locks this host as `superseded`.
async fn fence(State(app): State<Arc<App>>, Json(b): Json<FenceBody>) -> ApiResult {
    let svc = service(&app)?;
    let key_dir = app.slices.lan.host().map(|h| h.hosted_dir.clone()).unwrap_or_else(|| hosted_dir(&app.dir));
    let key_dir = if key_dir.join("lan").exists() { key_dir } else { app.dir.clone() };
    let res = blocking(move || apply_fence(&key_dir, &svc, &b.hello)).await?;
    match &res {
        FenceResult::Superseded { .. } => {
            if let Some(rt) = app.slices.lan.host() {
                rt.stop_sharing_now().await;
            }
        }
        FenceResult::TwoClaims { .. } => {
            app.slices.lan.add_warning(
                "two_claims",
                "Two computers claim this team. Choose \"This computer is the host\" on the one that should keep hosting.",
            );
        }
        FenceResult::Ignored { reason } => {
            app.slices.lan.add_warning(
                "unverified_claim",
                &format!("Another device sent an unverified host claim (ignored: {reason})."),
            );
        }
        FenceResult::NotNewer => {}
    }
    to_json(res)
}

#[derive(Deserialize)]
struct ClaimHostBody {
    #[serde(default)]
    confirm: bool,
}

/// `POST /api/lan/claim-host`: "This computer is the host" (plan 2.7).
async fn claim(
    State(app): State<Arc<App>>,
    CurrentActor(actor): CurrentActor,
    Json(b): Json<ClaimHostBody>,
) -> ApiResult {
    let svc = service(&app)?;
    let epoch = blocking(move || claim_host(&svc, &actor, b.confirm)).await?;
    app.slices.lan.sync_epoch(epoch.clone());
    app.slices.lan.clear_warnings();
    let _ = crate::features::calendar::after_restore(&app);
    if let Some(rt) = app.slices.lan.host() {
        rt.start_runner().await?;
    }
    Ok(Json(json!({ "ok": true, "epoch": epoch })))
}
