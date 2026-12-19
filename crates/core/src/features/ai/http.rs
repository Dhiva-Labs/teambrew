//! HTTP for the ai slice:
//! - `/mcp`, Streamable HTTP for team servers: Host and Origin checks, no
//!   token in a URL, the failed-token and per-token limits, then rmcp.
//!   Every answer carries `X-Accel-Buffering: no`.
//! - `/api/ai/...`: tokens, the Connect Claude facts, and search.

use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Instant;

use axum::Json;
use axum::Router;
use axum::body::Body;
use axum::extract::{ConnectInfo, Path, Query, Request, State};
use axum::http::{HeaderMap, HeaderValue, Method, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{any, get, post};
use rmcp::transport::streamable_http_server::session::local::LocalSessionManager;
use rmcp::transport::streamable_http_server::{StreamableHttpServerConfig, StreamableHttpService};
use serde::Deserialize;
use serde_json::json;

use super::limits;
use super::mcp::{Authed, CrewlineMcp};
use super::search::{self, Filter};
use super::service::{self as ai_service, NewToken};
use super::tokens::{self, Channel, TokenInfo};
use crate::api::handlers::{ApiError, ApiResult, blocking, command, read, to_json};
use crate::api::{App, AppKind, CurrentActor};
use crate::error::{Error, invalid};
use crate::service::{Actor, Via};

pub type McpService = StreamableHttpService<CrewlineMcp, LocalSessionManager>;

/// The caller's real address, for the failed-token limits. Hook for the
/// server slice: behind a reverse proxy it sets this request extension from
/// the header its trusted proxy writes (the socket peer is then the proxy).
/// Without it, the socket peer from `ConnectInfo` is used.
#[derive(Clone, Copy, Debug)]
pub struct ClientAddr(pub std::net::IpAddr);

fn client_addr(ext: &axum::http::Extensions) -> Option<std::net::IpAddr> {
    ext.get::<ClientAddr>()
        .map(|c| c.0)
        .or_else(|| ext.get::<ConnectInfo<SocketAddr>>().map(|c| c.0.ip()))
        .or_else(|| ext.get::<ConnectInfo<crate::features::lan::listener::PeerAddr>>().map(|c| c.0.0.ip()))
}

pub fn routes() -> Router<Arc<App>> {
    Router::new()
        .route("/api/ai/tokens", get(list_tokens).post(create_token))
        .route("/api/ai/tokens/{id}/revoke", post(revoke_token))
        .route("/api/ai/connect", get(connect_info))
        .route("/api/ai/search", get(search_tasks))
        .route("/mcp", any(mcp))
}

// ---------------------------------------------------------------- /mcp

fn plain(status: StatusCode, msg: &str) -> Response {
    (status, Json(json!({ "error": msg }))).into_response()
}

fn too_many(retry: std::time::Duration, msg: &str) -> Response {
    let mut r = plain(StatusCode::TOO_MANY_REQUESTS, msg);
    if let Ok(v) = HeaderValue::from_str(&retry.as_secs().max(1).to_string()) {
        r.headers_mut().insert(header::RETRY_AFTER, v);
    }
    r
}

fn unauthorized(msg: &str) -> Response {
    let mut r = plain(StatusCode::UNAUTHORIZED, msg);
    r.headers_mut().insert(
        header::WWW_AUTHENTICATE,
        HeaderValue::from_static("Bearer realm=\"crewline\", error=\"invalid_token\""),
    );
    r
}

/// The hosts `/mcp` answers: the public address's, and loopback.
pub fn allowed_hosts(app: &App) -> Vec<String> {
    let mut v = vec!["localhost".to_string(), "127.0.0.1".to_string(), "::1".to_string()];
    if let Some(u) = super::public_url(app)
        && let Some(h) = authority(&u)
    {
        v.push(h);
    }
    v
}

/// The browser origins `/mcp` accepts (requests without Origin pass).
pub fn allowed_origins(app: &App) -> Vec<String> {
    let mut v = vec!["http://localhost:*".to_string(), "http://127.0.0.1:*".to_string(), "http://[::1]:*".to_string()];
    if let Some(u) = super::public_url(app) {
        v.push(u);
    }
    v
}

/// `https://plan.example.com:8443/x` -> `plan.example.com:8443`.
fn authority(url: &str) -> Option<String> {
    let rest = url.split_once("://")?.1;
    let a = rest.split('/').next()?.to_ascii_lowercase();
    (!a.is_empty()).then_some(a)
}

fn strip_port(h: &str) -> &str {
    if let Some(r) = h.strip_prefix('[') {
        return r.split(']').next().unwrap_or(r);
    }
    match h.rsplit_once(':') {
        Some((n, p)) if p.chars().all(|c| c.is_ascii_digit()) => n,
        _ => h,
    }
}

fn host_ok(host: &str, allowed: &[String]) -> bool {
    let host = host.to_ascii_lowercase();
    allowed.iter().any(|a| {
        if a.contains(':') && !a.contains("::") {
            // An address with its port must match exactly.
            *a == host
        } else {
            strip_port(&host) == a.as_str()
        }
    })
}

fn origin_ok(origin: &str, app: &App) -> bool {
    let o = origin.to_ascii_lowercase();
    if let Some(u) = super::public_url(app)
        && o == u.to_ascii_lowercase()
    {
        return true;
    }
    if app.slices.lan.allows_origin(origin) {
        return true;
    }
    ["http://localhost", "http://127.0.0.1", "http://[::1]"].iter().any(|l| {
        o == *l || o.strip_prefix(l).is_some_and(|p| p.starts_with(':') && p[1..].chars().all(|c| c.is_ascii_digit()))
    })
}

fn bearer(h: &HeaderMap) -> Option<String> {
    let v = h.get(header::AUTHORIZATION)?.to_str().ok()?;
    let (scheme, rest) = v.trim_start().split_once([' ', '\t'])?;
    let tok = rest.trim_matches([' ', '\t']);
    (scheme.eq_ignore_ascii_case("bearer") && !tok.is_empty()).then(|| tok.to_string())
}

fn url_has_token(q: Option<&str>) -> bool {
    q.is_some_and(|q| {
        q.split('&').any(|kv| {
            let k = kv.split('=').next().unwrap_or("").to_ascii_lowercase();
            matches!(k.as_str(), "token" | "access_token" | "api_key" | "apikey" | "key" | "crewline_token")
        })
    })
}

/// Checks an HTTP request's bearer token with the limits: Ok with the token,
/// or the response to send. Shared by `/mcp` and the REST hook.
pub async fn check_http_token(
    app: &Arc<App>,
    headers: &HeaderMap,
    addr: Option<std::net::IpAddr>,
) -> Result<(TokenInfo, String), Response> {
    let group = limits::group_of(addr);
    let now = Instant::now();
    if let Some(retry) = lock_limits(app).banned(&group, now) {
        return Err(too_many(retry, "Too many failed token checks from this address. Try again later."));
    }
    let Some(svc) = app.service() else {
        return Err(plain(StatusCode::SERVICE_UNAVAILABLE, "Crewline is in recovery; restore first."));
    };
    let secret = bearer(headers);
    let hash = secret.as_deref().map(tokens::hash).unwrap_or_default();
    let checked = blocking(move || {
        let r = svc.store().read(|c| tokens::check_secret(c, secret.as_deref(), Channel::Http))?;
        if let Ok(info) = &r {
            // "Last used" counts every authenticated call, REST included.
            ai_service::touch(&svc, &info.id);
        }
        Ok(r)
    })
    .await
    .map_err(|e| e.into_response())?;
    match checked {
        Ok(info) => {
            let mut l = lock_limits(app);
            l.passed(&group, now);
            if let Err(retry) = l.take(&info.id, now) {
                return Err(too_many(retry, "This token is making calls too fast. Slow down and try again."));
            }
            Ok((info, hash))
        }
        Err(refusal) => {
            if let Some(retry) = lock_limits(app).failed(&group, now) {
                return Err(too_many(retry, "Too many failed token checks. Try again later."));
            }
            Err(unauthorized(&refusal.message()))
        }
    }
}

fn lock_limits(app: &App) -> std::sync::MutexGuard<'_, limits::Limits> {
    app.slices.ai.limits.lock().unwrap_or_else(|e| e.into_inner())
}

fn build_mcp(app: &Arc<App>) -> McpService {
    let weak = Arc::downgrade(app);
    // `mcp_gate` checks Host and Origin against both static `allowed_hosts`
    // and the live LAN `HostAllowlist` before forwarding here. On a LAN host
    // whose IP can change at runtime, leave rmcp's static host list unset so
    // reissued LAN IPs pass `mcp_gate` cleanly.
    let mut config = StreamableHttpServerConfig::default().with_json_response(true);
    if !app.slices.lan.has_team_ca() {
        let hosts = allowed_hosts(app).into_iter().map(|h| strip_port(&h).to_string()).collect::<Vec<_>>();
        config = config.with_allowed_hosts(hosts).with_allowed_origins(allowed_origins(app));
    }
    StreamableHttpService::new(
        move || Ok(CrewlineMcp::http(weak.clone())),
        Arc::new(LocalSessionManager::default()),
        config,
    )
}

/// `/mcp` (any method): the gate, then rmcp.
async fn mcp(State(app): State<Arc<App>>, req: Request) -> Response {
    let mut res = mcp_gate(&app, req).await;
    let h = res.headers_mut();
    h.insert("x-accel-buffering", HeaderValue::from_static("no"));
    h.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    res
}

async fn mcp_gate(app: &Arc<App>, mut req: Request) -> Response {
    if app.kind == AppKind::Desktop {
        return plain(
            StatusCode::NOT_FOUND,
            "On the desktop, Claude connects through `crewline mcp` (stdio). See Settings, Connect Claude.",
        );
    }
    if url_has_token(req.uri().query()) {
        return plain(
            StatusCode::BAD_REQUEST,
            "Tokens are never accepted in a URL: send Authorization: Bearer <token>.",
        );
    }
    let host = req.headers().get(header::HOST).and_then(|v| v.to_str().ok()).unwrap_or("").to_string();
    if !host_ok(&host, &allowed_hosts(app)) && !app.slices.lan.allows_host(&host) {
        return plain(StatusCode::FORBIDDEN, "Wrong Host for /mcp.");
    }
    if let Some(o) = req.headers().get(header::ORIGIN).and_then(|v| v.to_str().ok())
        && !origin_ok(o, app)
    {
        return plain(StatusCode::FORBIDDEN, "Wrong Origin for /mcp.");
    }
    let addr = client_addr(req.extensions());
    let (_, hash) = match check_http_token(app, req.headers(), addr).await {
        Ok(x) => x,
        Err(r) => return r,
    };
    req.extensions_mut().insert(Authed { token_hash: hash });
    app.slices.ai.mcp.get_or_init(|| build_mcp(app)).handle(req).await.map(Body::new)
}

/// The REST paths a bearer token may use: planning content only. Anything
/// else (sign-in, passwords, sessions, two-factor, admin, server, calendar
/// feeds and their tokens, moves, setup, recovery, API tokens) is refused,
/// so a token never works as a full account credential. A slice whose
/// content routes should take tokens adds its prefix here at merge.
pub const TOKEN_ROUTES: &[&str] = &[
    "/api/state",
    "/api/projects",
    "/api/tasks",
    "/api/labels",
    "/api/ai/search",
    "/api/team",
    "/api/people",
    "/api/events",
    "/api/notifications",
    "/api/schedule",
];

/// Prefixes in `TOKEN_ROUTES` a token may only read. People are accounts:
/// a person may change their own name and the email they sign in with, so a
/// token that could write here would work as an account credential. A
/// person's notification settings are theirs, not planning content. The
/// log's revert can undo a change to a person (an email among them), so a
/// token undoes through `revert_batch` over /mcp, which keeps to projects.
pub const TOKEN_READ_ONLY_ROUTES: &[&str] = &["/api/people", "/api/notifications/settings", "/api/events"];

fn under(path: &str, prefix: &str) -> bool {
    path == prefix || path.strip_prefix(prefix).is_some_and(|r| r.starts_with('/'))
}

/// Whether a bearer token may call `method path` (a prefix matches whole
/// segments).
pub fn token_route(method: &Method, path: &str) -> bool {
    let read = matches!(*method, Method::GET | Method::HEAD);
    if !read && TOKEN_READ_ONLY_ROUTES.iter().any(|p| under(path, p)) {
        return false;
    }
    if path.split('/').any(|seg| seg == ".." || seg == "." || seg.contains('%')) {
        return false;
    }
    // Credential words as whole parts of a route segment (`feed-token`,
    // `two-factor`), so ids and keys (UUIDs, `WEB-12`) never match.
    const WORDS: &[&str] = &[
        "token",
        "tokens",
        "password",
        "passwords",
        "session",
        "sessions",
        "secret",
        "secrets",
        "feed",
        "feeds",
        "factor",
        "2fa",
        "mfa",
        "otp",
        "totp",
    ];
    if path.split('/').any(|seg| seg.split(['-', '_']).any(|w| WORDS.contains(&w))) {
        return false;
    }
    TOKEN_ROUTES.iter().any(|p| under(path, p))
}

/// Hook for the server slice: who a REST request with `Authorization:
/// Bearer <http token>` acts as. None when it has no bearer token. Read-only
/// tokens may only read; project-limited tokens work only over /mcp (the
/// REST routes cannot all tell which project a request touches); and a
/// token reaches only the content routes in `TOKEN_ROUTES`.
pub async fn rest_actor(app: &Arc<App>, parts: &axum::http::request::Parts) -> Option<Result<Actor, Response>> {
    bearer(&parts.headers)?;
    let addr = client_addr(&parts.extensions);
    Some(match check_http_token(app, &parts.headers, addr).await {
        Err(r) => Err(r),
        Ok((info, _)) => {
            if info.projects.is_some() {
                Err(plain(
                    StatusCode::FORBIDDEN,
                    "This token is limited to some projects, so it works only over /mcp, not the REST API.",
                ))
            } else if !info.can_write() && !matches!(parts.method, Method::GET | Method::HEAD) {
                Err(plain(StatusCode::FORBIDDEN, "This token is read-only."))
            } else if !token_route(&parts.method, parts.uri.path()) {
                Err(plain(
                    StatusCode::FORBIDDEN,
                    "An API token reaches only projects, tasks and other planning content, not accounts, people, sign-in, admin, feeds or tokens.",
                ))
            } else {
                Ok(info.actor(Via::Api))
            }
        }
    })
}

// ---------------------------------------------------------------- REST

fn person(actor: &Actor) -> Result<String, ApiError> {
    if actor.agent.is_some() {
        return Err(ApiError(Error::Refused("A token cannot list, make or revoke tokens.".into())));
    }
    actor.user_id.clone().ok_or_else(|| ApiError(Error::Refused("Set up the workspace first.".into())))
}

fn channels(app: &App) -> (Channel, Vec<Channel>) {
    match app.kind {
        AppKind::Desktop => (Channel::Stdio, vec![Channel::Stdio, Channel::Http]),
        AppKind::Server => (Channel::Http, vec![Channel::Http]),
    }
}

async fn list_tokens(State(app): State<Arc<App>>, CurrentActor(actor): CurrentActor) -> ApiResult {
    let uid = person(&actor)?;
    let list = read(&app, move |c| tokens::list_for_user(c, &uid)).await?;
    let (default, allowed) = channels(&app);
    to_json(json!({ "tokens": list, "default_channel": default, "channels": allowed }))
}

async fn create_token(
    State(app): State<Arc<App>>,
    CurrentActor(actor): CurrentActor,
    Json(body): Json<NewToken>,
) -> ApiResult {
    let uid = person(&actor)?;
    let secret = tokens::new_secret();
    let hash = tokens::hash(&secret);
    let (default, allowed) = channels(&app);
    // No client op id: a replayed answer could not hold the secret, which is
    // never stored, so a retry makes a second token instead.
    let uid2 = uid.clone();
    let made = command(&app, &actor, &HeaderMap::new(), move |w| {
        ai_service::create_token(w, &uid2, &body, &hash, default, &allowed)
    })
    .await?;
    let list = read(&app, move |c| tokens::list_for_user(c, &uid)).await?;
    let token = list.into_iter().find(|t| t.id == made.id);
    to_json(json!({ "token": token, "secret": secret }))
}

async fn revoke_token(
    State(app): State<Arc<App>>,
    CurrentActor(actor): CurrentActor,
    Path(id): Path<String>,
    headers: HeaderMap,
) -> ApiResult {
    let uid = person(&actor)?;
    command(&app, &actor, &headers, move |w| ai_service::revoke_token(w, &id, Some(&uid), "revoked by its owner"))
        .await?;
    to_json(json!({ "ok": true }))
}

/// What the Connect Claude screen prints. On the desktop: the program's
/// absolute path and the data folder, for the stdio command. On a server
/// only the /mcp address: its paths are the server's internals, and nobody
/// runs a command there to reach it.
pub fn connect_facts(app: &App, workspace: Option<String>) -> serde_json::Value {
    let public = super::public_url(app);
    let (program, package, data_dir) = if app.kind == AppKind::Desktop {
        let program = std::env::current_exe().ok().map(|p| p.canonicalize().unwrap_or(p));
        let program_s = program.as_ref().map(|p| p.display().to_string());
        let package = match program_s.as_deref() {
            Some(p) if p.starts_with("/opt/Crewline/") => "deb",
            Some(p) if p.starts_with("/snap/") => "snap",
            Some(p) if p.contains("/target/debug/") || p.contains("/target/release/") => "dev",
            _ => "other",
        };
        let data_dir = app.dir.canonicalize().unwrap_or(app.dir.clone()).display().to_string();
        (program_s, Some(package), Some(data_dir))
    } else {
        (None, None, None)
    };
    let has_team_ca = app.slices.lan.has_team_ca();
    let ca_fingerprint = app.slices.lan.ca_fingerprint();
    let hosted = app.slices.lan.host().is_some();
    let lan_mcp_url = if has_team_ca {
        let port = app.slices.lan.lan_port().unwrap_or(crate::features::lan::DEFAULT_PORT);
        let hosts = app.slices.lan.allowed_hosts();
        hosts
            .iter()
            .find(|h| !h.contains(':') && h.parse::<std::net::IpAddr>().is_ok())
            .or_else(|| hosts.first())
            .map(|h| format!("https://{}:{port}/mcp", crate::features::lan::join::url_host(h)))
            .or_else(|| public.as_ref().map(|u| format!("{u}/mcp")))
    } else {
        None
    };
    json!({
        "kind": if app.kind == AppKind::Server { "server" } else { "desktop" },
        "hosted": hosted,
        "has_team_ca": has_team_ca,
        "ca_fingerprint": ca_fingerprint,
        "ca_download_url": has_team_ca.then_some("/api/lan/ca.pem"),
        "lan_mcp_url": lan_mcp_url,
        "program": program,
        "package": package,
        "data_dir": data_dir,
        "mcp_url": public.as_ref().map(|u| format!("{u}/mcp")).or(lan_mcp_url.clone()),
        "public_url": public,
        "workspace": workspace,
        "version": crate::ops::upgrade::VERSION,
    })
}

async fn connect_info(State(app): State<Arc<App>>, CurrentActor(actor): CurrentActor) -> ApiResult {
    person(&actor)?;
    let workspace = read(&app, crate::service::query::workspace).await?.map(|w| w.name);
    to_json(connect_facts(&app, workspace))
}

#[derive(Deserialize, Default)]
pub struct SearchQuery {
    pub q: Option<String>,
    pub project: Option<String>,
    pub include_done: Option<String>,
    pub limit: Option<usize>,
    pub cursor: Option<usize>,
}

/// One page of `GET /api/ai/search` as `user_id` may see it: only the
/// projects the person's role reaches (a guest's own projects), never more
/// (plan, 11.6). A project they cannot see is not found.
pub fn search_as(c: &rusqlite::Connection, user_id: &str, q: &SearchQuery) -> crate::Result<serde_json::Value> {
    let limit = q.limit.unwrap_or(25).clamp(1, 100);
    let offset = q.cursor.unwrap_or(0);
    let scope = super::rights::visible_projects(c, user_id)?;
    let sees = |id: &str| scope.as_ref().is_none_or(|s| s.iter().any(|x| x == id));
    let project_id = match q.project.as_deref().filter(|p| !p.is_empty()) {
        Some(p) => {
            let p = crate::service::query::project(c, p)?;
            if !sees(&p.id) {
                return Err(Error::NotFound("project"));
            }
            Some(p.id)
        }
        None => None,
    };
    let f = Filter {
        text: q.q.clone(),
        project_id,
        include_done: matches!(q.include_done.as_deref(), Some("1") | Some("true")),
        ..Filter::default()
    };
    if f.text.as_deref().is_some_and(|t| t.chars().count() > 500) {
        return Err(invalid("A search is at most 500 characters."));
    }
    let hits = search::search(c, &f, scope.as_deref(), offset, limit + 1)?;
    let more = hits.len() > limit;
    let hits: Vec<_> = hits.into_iter().take(limit).collect();
    let next = more.then_some(offset + hits.len());
    Ok(json!({ "tasks": search::hits_json(&hits), "next_cursor": next }))
}

/// `GET /api/ai/search?q=&project=&include_done=&limit=&cursor=`
async fn search_tasks(
    State(app): State<Arc<App>>,
    CurrentActor(actor): CurrentActor,
    Query(q): Query<SearchQuery>,
) -> ApiResult {
    let Some(uid) = actor.user_id.clone() else {
        return Err(ApiError(Error::Refused("Set up the workspace first.".into())));
    };
    to_json(read(&app, move |c| search_as(c, &uid, &q)).await?)
}
