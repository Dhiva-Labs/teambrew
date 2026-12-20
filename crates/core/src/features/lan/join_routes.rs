//! L2 LAN join, discovery, typed-address fingerprint probe, "Reach <team> at
//! a new address…", sidebar reachability, and duplicate-host detection.

use std::net::{IpAddr, SocketAddr};
use std::sync::Arc;
use std::time::Duration;

use axum::Json;
use axum::Router;
use axum::extract::{Path, State};
use axum::routing::{get, post};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::net::lookup_host;

use super::client;
use super::discovery::{self, Advert, DuplicateOutcome, Sighting};
use super::host::{FenceResult, apply_fence};
use super::identity::{Epoch, unb64};
use super::join::{ClaimLink, InviteLink, url_host};
use super::pin::CaPin;
use crate::api::handlers::{ApiError, ApiResult, blocking, to_json};
use crate::api::{App, AppKind};
use crate::error::{Error, Result, invalid};
use crate::features::moves::teams::{self, LanTeamInput, Team};
use crate::service::Service;

const REACH_TIMEOUT: Duration = Duration::from_secs(2);
const DISCOVER_TIMEOUT: Duration = Duration::from_secs(2);

pub fn routes() -> Router<Arc<App>> {
    Router::new()
        .route("/api/lan/discover", get(discover))
        .route("/api/lan/probe", post(probe))
        .route("/api/lan/join", post(join))
        .route("/api/lan/claim", post(claim))
        .route("/api/lan/teams/{id}/address", post(update_team_address))
        .route("/api/lan/teams/reachability", get(teams_reachability))
}

fn require_desktop(app: &App) -> Result<(), ApiError> {
    if app.kind != AppKind::Desktop {
        return Err(ApiError(Error::NotFound("route")));
    }
    Ok(())
}

/// Parses a user-entered LAN address (`192.168.1.5:47300`, `https://box.local:47300`,
/// `[fd00::1]:47300`) into `(host, port, origin)`.
pub fn parse_host_port(input: &str) -> Result<(String, u16, String)> {
    let raw = input.trim();
    if raw.is_empty() {
        return Err(invalid("Type the host's address, for example 192.168.1.5:47300"));
    }
    let with_scheme = if raw.contains("://") { raw.to_string() } else { format!("https://{raw}") };
    let u = url::Url::parse(&with_scheme).map_err(|_| invalid("That is not a valid address"))?;
    if u.scheme() != "https" {
        return Err(invalid("LAN teams use https://"));
    }
    if !u.username().is_empty() || u.password().is_some() {
        return Err(invalid("An address cannot contain a username or password"));
    }
    let host = u
        .host_str()
        .ok_or_else(|| invalid("That address has no host"))?
        .trim_start_matches('[')
        .trim_end_matches(']')
        .to_ascii_lowercase();
    let port = u.port().unwrap_or(super::DEFAULT_PORT);
    let origin = if port == 443 {
        format!("https://{}", url_host(&host))
    } else {
        format!("https://{}:{port}", url_host(&host))
    };
    Ok((host, port, origin))
}

async fn resolve_one(host: &str, port: u16) -> Result<SocketAddr> {
    if let Ok(ip) = host.parse::<IpAddr>() {
        return Ok(SocketAddr::new(ip, port));
    }
    let mut addrs = tokio::time::timeout(REACH_TIMEOUT, lookup_host((host, port)))
        .await
        .map_err(|_| Error::Refused(format!("Timed out looking up {host}")))?
        .map_err(|e| Error::Refused(format!("Could not look up {host}: {e}")))?;
    addrs.next().ok_or_else(|| Error::Refused(format!("No network address found for {host}")))
}

/// `GET /api/lan/discover`: "Find teams on this network" via mDNS `_crewline._tcp`.
async fn discover(State(app): State<Arc<App>>) -> ApiResult {
    require_desktop(&app)?;
    let adverts = blocking(move || Ok(discovery::browse(DISCOVER_TIMEOUT, &[]).unwrap_or_default())).await?;
    let list: Vec<Value> = adverts
        .into_iter()
        .map(|a| {
            let primary = a
                .addresses
                .iter()
                .find(|ip| ip.is_ipv4())
                .or_else(|| a.addresses.first())
                .map(|ip| ip.to_string())
                .unwrap_or_else(|| a.host.trim_end_matches('.').to_string());
            let addr = format!("{}:{}", url_host(&primary), a.port);
            json!({
                "short_id": a.short_id,
                "ca_hex16": a.ca_hex16,
                "version": a.version,
                "name": a.name,
                "host": a.host.trim_end_matches('.'),
                "port": a.port,
                "addresses": a.addresses.iter().map(|ip| ip.to_string()).collect::<Vec<_>>(),
                "address": addr,
                "origin": format!("https://{addr}"),
            })
        })
        .collect();
    Ok(Json(json!({ "teams": list })))
}

#[derive(Deserialize)]
struct ProbeBody {
    address: String,
}

/// `POST /api/lan/probe`: probes a typed LAN address to retrieve its root CA
/// fingerprint for the person to compare against the host's Sharing panel.
/// Does NOT pin or trust anything yet.
async fn probe(State(app): State<Arc<App>>, Json(b): Json<ProbeBody>) -> ApiResult {
    require_desktop(&app)?;
    let (host, port, origin) = parse_host_port(&b.address)?;
    let sock = resolve_one(&host, port).await?;
    let pin = client::probe_ca(sock, &host)
        .await
        .map_err(|e| ApiError(Error::Refused(format!("Could not read certificate from {host}:{port}: {e}"))))?;
    Ok(Json(json!({
        "host": host,
        "port": port,
        "origin": origin,
        "ca_pin": pin.to_b64url(),
        "ca_fingerprint": pin.display(),
        "ca_hex16": pin.hex16(),
    })))
}

#[derive(Deserialize)]
struct JoinBody {
    /// Full LAN invite link (`https://<ip>:<port>/invite#t=...&ca=...&id=...`).
    #[serde(default)]
    invite_link: Option<String>,
    /// Typed address (after `/api/lan/probe` and user confirmation).
    #[serde(default)]
    address: Option<String>,
    /// Base64url CA pin from `/api/lan/probe`.
    #[serde(default)]
    ca_pin: Option<String>,
    /// Confirmation flag or typed fingerprint string (must match `ca_pin`).
    #[serde(default)]
    confirmed: bool,
    #[serde(default)]
    confirmed_fingerprint: Option<String>,
    #[serde(default)]
    name: Option<String>,
}

/// `POST /api/lan/join`: joins a LAN team either from an invite link/QR or
/// from a typed address whose CA fingerprint the person confirmed.
async fn join(State(app): State<Arc<App>>, Json(b): Json<JoinBody>) -> ApiResult {
    require_desktop(&app)?;
    let dir = app.dir.clone();

    if let Some(link_raw) = b.invite_link.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        let inv = InviteLink::parse(link_raw)?;
        let pin = inv.ca;
        // Try each candidate address (main, alt, .local) over pinned TLS to
        // verify the host's signed hello and pick a working address.
        let mut chosen_host = None;
        let ws_name = b.name.clone();
        let mut inst_key_b64 = None;
        let mut last_err = None;
        for cand in inv.candidates() {
            match resolve_one(&cand, inv.port).await {
                Ok(sock) => match client::fetch_hello(sock, &cand, pin, None, Some(&inv.instance_id)).await {
                    Ok((ans, _verified)) => {
                        chosen_host = Some(cand);
                        inst_key_b64 = Some(ans.public_key.clone());
                        break;
                    }
                    Err(e) => last_err = Some(e.to_string()),
                },
                Err(e) => last_err = Some(e.to_string()),
            }
        }
        let Some(chosen_host) = chosen_host else {
            return Err(ApiError(Error::Refused(format!(
                "Could not reach and verify this team against its pinned certificate ({}).",
                last_err.unwrap_or_else(|| "host unreachable".into())
            ))));
        };
        let origin = format!("https://{}:{}", url_host(&chosen_host), inv.port);
        let mut chosen_inv = inv.clone();
        chosen_inv.host = chosen_host;
        let url = chosen_inv.to_url();
        let team = blocking(move || {
            teams::add_lan(
                &dir,
                LanTeamInput {
                    origin,
                    url,
                    name: ws_name,
                    ca_pin: pin.to_b64url(),
                    ca_fingerprint: pin.display(),
                    instance_id: Some(inv.instance_id),
                    instance_key_b64: inst_key_b64,
                    alt_addresses: inv.alt,
                    local_name: inv.local_name,
                },
            )
        })
        .await?;
        return to_json(team);
    }

    // Typed-address join with explicit CA fingerprint confirmation.
    let addr_raw = b
        .address
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| ApiError(invalid("Provide an invite link or a host address.")))?;
    let pin_raw = b
        .ca_pin
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| ApiError(invalid("Probe the host's certificate fingerprint first.")))?;
    let pin = CaPin::from_b64url(pin_raw)?;
    if let Some(typed_fp) = b.confirmed_fingerprint.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        if !pin.display_matches(typed_fp) {
            return Err(ApiError(Error::Refused(
                "The fingerprint you entered does not match the host's certificate. Refusing to connect.".into(),
            )));
        }
    } else if !b.confirmed {
        return Err(ApiError(Error::Refused(
            "Confirm that the CA fingerprint matches the host's Sharing panel before joining.".into(),
        )));
    }

    let (host, port, origin) = parse_host_port(addr_raw)?;
    let sock = resolve_one(&host, port).await?;
    let (ans, verified) = client::fetch_hello(sock, &host, pin, None, None)
        .await
        .map_err(|e| ApiError(Error::Refused(format!("Could not verify {host}:{port} against the pinned CA: {e}"))))?;
    let ws_name = b.name.filter(|s| !s.trim().is_empty());
    let url = format!("{origin}/");
    let team = blocking(move || {
        teams::add_lan(
            &dir,
            LanTeamInput {
                origin,
                url,
                name: ws_name,
                ca_pin: pin.to_b64url(),
                ca_fingerprint: pin.display(),
                instance_id: Some(verified.instance_id),
                instance_key_b64: Some(ans.public_key),
                alt_addresses: Vec::new(),
                local_name: host.ends_with(".local").then_some(host),
            },
        )
    })
    .await?;
    to_json(team)
}

#[derive(Deserialize)]
struct ClaimBody {
    /// The one-line setup string `crewline init --lan` printed.
    #[serde(default)]
    setup: Option<String>,
    /// Or: the address, typed.
    #[serde(default)]
    address: Option<String>,
    /// The admin key, when not in the setup string.
    #[serde(default)]
    key: Option<String>,
    /// The fingerprint the server printed, typed or pasted (checked against
    /// what the server presents).
    #[serde(default)]
    fingerprint: Option<String>,
    /// A probed pin the person confirmed by eye (typed address, no fingerprint).
    #[serde(default)]
    ca_pin: Option<String>,
    #[serde(default)]
    confirmed: bool,
    #[serde(default)]
    name: Option<String>,
}

/// `POST /api/lan/claim`: "I'm setting up this server (I have the admin
/// key)". Checks the office LAN box against its pinned CA, asks it whether
/// the admin key opens setup, and saves it as a team whose first window
/// opens the server's own setup (owner, workspace, email, checks), signed
/// in from then on in that team's window. The key is in the saved URL
/// until that first open, which clears it (teams::open).
async fn claim(State(app): State<Arc<App>>, Json(b): Json<ClaimBody>) -> ApiResult {
    require_desktop(&app)?;
    let dir = app.dir.clone();
    let typed_fp = b.fingerprint.as_deref().map(str::trim).filter(|s| !s.is_empty()).map(str::to_string);

    let (host, port, key, mut pin, instance_id) =
        if let Some(raw) = b.setup.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            let l = ClaimLink::parse(raw)?;
            (l.host, l.port, l.key, l.ca, l.instance_id)
        } else {
            let addr = b
                .address
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| ApiError(invalid("Paste the setup string, or type the server's address.")))?;
            let (h, p, _) = parse_host_port(addr)?;
            (h, p, String::new(), None, None)
        };
    let key = if key.is_empty() { b.key.as_deref().unwrap_or("").trim().to_string() } else { key };
    if key.is_empty() {
        return Err(ApiError(invalid("Paste the admin key the server printed.")));
    }
    let origin = if port == 443 {
        format!("https://{}", url_host(&host))
    } else {
        format!("https://{}:{port}", url_host(&host))
    };

    let unreachable = |e: String| {
        ApiError(Error::Refused(format!(
            "Can't reach {host}:{port} ({e}). Check that `crewline serve` is running on the server, that this \
             computer is on the same network, and that port {port} is open in the server's firewall."
        )))
    };
    let sock = resolve_one(&host, port).await.map_err(|e| unreachable(e.to_string()))?;
    let seen = client::probe_ca(sock, &host).await.map_err(|e| unreachable(e.to_string()))?;
    if let Some(fp) = &typed_fp
        && !seen.display_matches(fp)
    {
        return Err(ApiError(Error::Refused(format!(
            "Fingerprint mismatch: {host}:{port} shows {}, not the fingerprint you entered. Do not continue: \
             check the address, or that this is the machine you ran `crewline init --lan` on.",
            seen.display()
        ))));
    }
    match pin {
        Some(p) if p != seen => {
            return Err(ApiError(Error::Refused(format!(
                "Fingerprint mismatch: {host}:{port} shows {}, but your setup string expects {}. Do not continue: \
                 another machine may be answering at that address.",
                seen.display(),
                p.display()
            ))));
        }
        Some(_) => {}
        None if typed_fp.is_some() => pin = Some(seen),
        None => {
            let probed = b.ca_pin.as_deref().map(CaPin::from_b64url).transpose()?;
            match probed {
                Some(p) if p == seen && b.confirmed => pin = Some(seen),
                Some(_) if b.confirmed => {
                    return Err(ApiError(Error::Refused(
                        "The server's certificate changed since you checked it. Check the fingerprint again.".into(),
                    )));
                }
                _ => {
                    return Err(ApiError(Error::Refused(
                        "Enter the team CA fingerprint the server printed, so Crewline can check it is the right \
                         machine."
                            .into(),
                    )));
                }
            }
        }
    }
    let pin = pin.expect("set above");

    let (ans, verified) = client::fetch_hello(sock, &host, pin, None, instance_id.as_deref())
        .await
        .map_err(|e| ApiError(Error::Refused(format!("Could not verify {host}:{port} against the pinned CA: {e}"))))?;

    let (status, body) = client::post_json(
        sock,
        &host,
        "/api/server/setup/check-key",
        &json!({ "token": key }),
        client::pinned_config(pin),
    )
    .await
    .map_err(|e| unreachable(e.to_string()))?;
    if status != 200 {
        let msg = serde_json::from_slice::<Value>(&body)
            .ok()
            .and_then(|v| v.get("error").and_then(|e| e.as_str()).map(str::to_string))
            .unwrap_or_else(|| format!("The server answered {status} for the admin key."));
        return Err(ApiError(Error::Refused(msg)));
    }

    let ws_name = b.name.filter(|s| !s.trim().is_empty());
    let url = format!("{origin}/setup-server#token={}", super::join::pct(&key));
    let team = blocking(move || {
        teams::add_lan(
            &dir,
            LanTeamInput {
                origin,
                url,
                name: ws_name,
                ca_pin: pin.to_b64url(),
                ca_fingerprint: pin.display(),
                instance_id: Some(verified.instance_id),
                instance_key_b64: Some(ans.public_key),
                alt_addresses: Vec::new(),
                local_name: host.ends_with(".local").then_some(host),
            },
        )
    })
    .await?;
    to_json(team)
}

#[derive(Deserialize)]
struct NewAddressBody {
    address: String,
}

/// `POST /api/lan/teams/{id}/address`: "Reach <team> at a new address…".
/// For a pinned LAN team, connects using the team's EXISTING pinned CA (and
/// instance id / key when known) so an attacker at another address can never
/// hijack the team's window or partition.
async fn update_team_address(
    State(app): State<Arc<App>>,
    Path(id): Path<String>,
    Json(b): Json<NewAddressBody>,
) -> ApiResult {
    require_desktop(&app)?;
    let dir = app.dir.clone();
    let id2 = id.clone();
    let existing = blocking(move || teams::get(&dir, &id2)).await?;

    let (host, port, new_origin) = parse_host_port(&b.address)?;
    if let Some(pin_b64) = &existing.ca_pin {
        let pin = CaPin::from_b64url(pin_b64)?;
        let expected_key: Option<[u8; 32]> = match existing.instance_key_b64.as_deref() {
            Some(k) => Some(unb64::<32>(k, "instance key")?),
            None => None,
        };
        let sock = resolve_one(&host, port).await?;
        let (ans, verified) =
            client::fetch_hello(sock, &host, pin, expected_key.as_ref(), existing.instance_id.as_deref())
                .await
                .map_err(|e| {
                    ApiError(Error::Refused(format!(
                        "The host at {host}:{port} did not match this team's pinned certificate: {e}"
                    )))
                })?;
        let dir2 = app.dir.clone();
        let updated = blocking(move || {
            teams::update_address(&dir2, &id, &new_origin, Some(&verified.instance_id), Some(&ans.public_key))
        })
        .await?;
        return to_json(updated);
    }

    // Public HTTPS server address update.
    let dir2 = app.dir.clone();
    let updated = blocking(move || teams::update_address(&dir2, &id, &new_origin, None, None)).await?;
    to_json(updated)
}

#[derive(Debug, Clone, Serialize)]
pub struct TeamReachability {
    pub id: String,
    pub name: String,
    pub origin: String,
    pub reachable: bool,
    pub lan: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub moved_to: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

/// Probes one joined team (pinned TLS hello for LAN teams; TCP connect for
/// public servers).
pub async fn probe_team_reachability(team: &Team) -> TeamReachability {
    let lan = team.ca_pin.is_some();
    if let Some(pin_b64) = &team.ca_pin {
        let Ok(pin) = CaPin::from_b64url(pin_b64) else {
            return TeamReachability {
                id: team.id.clone(),
                name: team.name.clone(),
                origin: team.origin.clone(),
                reachable: false,
                lan: true,
                moved_to: team.moved_to.clone(),
                error: Some("Invalid stored CA pin".into()),
            };
        };
        let expected_key: Option<[u8; 32]> = match team.instance_key_b64.as_deref() {
            Some(k) => match unb64::<32>(k, "instance key") {
                Ok(key) => Some(key),
                Err(_) => {
                    return TeamReachability {
                        id: team.id.clone(),
                        name: team.name.clone(),
                        origin: team.origin.clone(),
                        reachable: false,
                        lan: true,
                        moved_to: team.moved_to.clone(),
                        error: Some("Invalid stored instance key".into()),
                    };
                }
            },
            None => None,
        };
        let mut candidates = Vec::new();
        if let Ok((h, p, _)) = parse_host_port(&team.origin) {
            candidates.push((h, p));
            for alt in &team.alt_addresses {
                if let Ok((ah, ap, _)) = parse_host_port(alt) {
                    candidates.push((ah, ap));
                } else {
                    candidates.push((alt.clone(), p));
                }
            }
            if let Some(ln) = &team.local_name {
                candidates.push((ln.clone(), p));
            }
        }
        let mut last_err = None;
        for (h, p) in candidates {
            let Ok(sock) = resolve_one(&h, p).await else {
                last_err = Some(format!("Can't reach {h}:{p}"));
                continue;
            };
            match tokio::time::timeout(
                REACH_TIMEOUT,
                client::fetch_hello(sock, &h, pin, expected_key.as_ref(), team.instance_id.as_deref()),
            )
            .await
            {
                Ok(Ok((_ans, _))) => {
                    return TeamReachability {
                        id: team.id.clone(),
                        name: team.name.clone(),
                        origin: team.origin.clone(),
                        reachable: true,
                        lan: true,
                        moved_to: team.moved_to.clone(),
                        error: None,
                    };
                }
                Ok(Err(e)) => last_err = Some(e.to_string()),
                Err(_) => last_err = Some("Timed out".into()),
            }
        }
        return TeamReachability {
            id: team.id.clone(),
            name: team.name.clone(),
            origin: team.origin.clone(),
            reachable: false,
            lan: true,
            moved_to: team.moved_to.clone(),
            error: last_err,
        };
    }

    // Public or loopback server: quick TCP reachability check.
    let reachable = if let Ok(u) = url::Url::parse(&team.origin)
        && let Some(h) = u.host_str()
        && let Some(port) = u.port_or_known_default()
    {
        let h_clean = h.trim_start_matches('[').trim_end_matches(']');
        if let Ok(sock) = resolve_one(h_clean, port).await {
            tokio::time::timeout(REACH_TIMEOUT, tokio::net::TcpStream::connect(sock)).await.is_ok_and(|r| r.is_ok())
        } else {
            false
        }
    } else {
        false
    };
    TeamReachability {
        id: team.id.clone(),
        name: team.name.clone(),
        origin: team.origin.clone(),
        reachable,
        lan,
        moved_to: team.moved_to.clone(),
        error: (!reachable).then(|| "Can't reach host".into()),
    }
}

/// `GET /api/lan/teams/reachability`: checks every joined team and updates
/// `teams.json` so the sidebar's Teams group can show "Can't reach" when
/// the host is closed.
async fn teams_reachability(State(app): State<Arc<App>>) -> ApiResult {
    require_desktop(&app)?;
    let dir = app.dir.clone();
    let list = blocking(move || teams::list(&dir)).await?;
    let mut results = Vec::with_capacity(list.len());
    for team in &list {
        let r = probe_team_reachability(team).await;
        let dir2 = app.dir.clone();
        let tid = r.id.clone();
        let reach = r.reachable;
        let moved = r.moved_to.clone();
        let _ = blocking(move || teams::update_reachability(&dir2, &tid, reach, moved)).await;
        results.push(r);
    }
    to_json(results)
}

/// Duplicate-host detection (L2, 2.7): given an mDNS advert seen on the LAN,
/// fetches its hello over pinned TLS (using our own CA pin) and passes it to
/// [`discovery::judge_duplicate`].
/// - ONLY a verified higher epoch signed by our own instance key calls
///   [`apply_fence`] and stops sharing.
/// - Any unverified claim leaves sharing running and records a warning.
#[allow(clippy::too_many_arguments)]
pub async fn check_duplicate_advert(
    hosted_dir: &std::path::Path,
    svc: &Arc<Service>,
    own_instance_id: &str,
    own_key: &[u8; 32],
    own_epoch: &Epoch,
    own_addrs: &[IpAddr],
    own_port: u16,
    own_ca_pin: CaPin,
    workspace_name: &str,
    advert: &Advert,
) -> Option<DuplicateOutcome> {
    let short = discovery::short_id(own_instance_id);
    let Sighting::SameInstanceElsewhere { addresses, port } = discovery::classify(&short, own_addrs, own_port, advert)
    else {
        return None;
    };
    let Some(ip) = addresses.iter().find(|a| a.is_ipv4()).or_else(|| addresses.first()).copied() else {
        return Some(DuplicateOutcome::Warn {
            address: advert.host.clone(),
            reason: format!("Another device on this network claims to be {workspace_name} at {}", advert.host),
        });
    };
    let addr_str = format!("{ip}:{port}");
    let sock = SocketAddr::new(ip, port);
    let host_s = ip.to_string();
    let fetched = match client::fetch_hello_unchecked(sock, &host_s, own_ca_pin).await {
        Ok(ans) => Ok(ans.hello),
        Err(e) => Err(e.to_string()),
    };
    let outcome = discovery::judge_duplicate(own_key, own_instance_id, own_epoch, &addr_str, fetched);
    if let DuplicateOutcome::StopSharing { ref proof } = outcome {
        let hdir = hosted_dir.to_path_buf();
        let s = svc.clone();
        let p = proof.clone();
        let _ = blocking(move || {
            let res = apply_fence(&hdir, &s, &p)?;
            if matches!(res, FenceResult::Superseded { .. }) {
                eprintln!("crewline: fenced by a verified newer host at {addr_str}; stopping sharing");
            }
            Ok(())
        })
        .await;
    }
    Some(outcome)
}
