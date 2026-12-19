//! Integration wiring for S2 offline edits (docs/dev/SYNC.md, 12.1 and 15.10):
//! - [`S1CallerAuth`]: adapts S1's `device::check` and the server slice's
//!   session lookup to S2's [`CallerAuth`] trait.
//! - [`RealSchedule`] & [`RealTeam`]: wires S2 commands to the real `schedule`
//!   and `team` slice writes instead of `service::fallback`.
//! - [`HttpPushTransport`]: implements S2's [`PushTransport`] over S1's
//!   pinned/HTTPS [`Transport`](crate::features::sync_s1::client::transport::Transport).
//! - [`install_authority`]: installs `S1CallerAuth` and `real_hooks()` on an
//!   authority `App`.

use std::sync::Arc;

use axum::http::HeaderMap;
use rusqlite::Connection;
use serde_json::{Map, Value, json};

use super::client::transport::{CallError, PushTransport};
use super::error::SyncError;
use super::hooks::{CallerAuth, DeviceIdentity, Hooks, Schedule, ShiftArgs, Team};
use super::protocol::{
    Hold, PROTOCOL, Preview, PreviewRequest, PushRequest, PushResponse, ResolveRequest, ResolveResponse,
};
use crate::api::App;
use crate::error::Result;
use crate::features::schedule::{query as sched_query, service as sched_service};
use crate::features::server;
use crate::features::sync_s1::authority::{auth as s1_auth, device as s1_device};
use crate::features::sync_s1::client::keyring::SecretStore;
use crate::features::sync_s1::client::transport::{Request as S1Req, Transport as S1Transport};
use crate::features::team::RevertOutcome;
use crate::features::team::service::{comments as team_comments, notify as team_notify};
use crate::service::W;

// ---------------------------------------------------------------------------
// 1. CallerAuth over S1 DeviceCaller + server sessions

fn map_s1_err(e: crate::features::sync_s1::error::SyncError) -> SyncError {
    let status = e.status.as_u16();
    let v = serde_json::to_value(e.body()).unwrap_or_else(|_| json!({ "code": "error", "error": "Sync error." }));
    SyncError::from_body(status, &v)
}

pub struct S1CallerAuth;

impl CallerAuth for S1CallerAuth {
    fn device(&self, app: &App, headers: &HeaderMap) -> std::result::Result<DeviceIdentity, SyncError> {
        let svc = app.service().ok_or_else(|| SyncError::new(503, "unavailable", "The host is updating"))?;
        let token = s1_auth::bearer(headers);
        let peer = s1_auth::peer(headers);
        let caller = s1_device::check(&svc, token.as_deref(), PROTOCOL, peer).map_err(map_s1_err)?;
        let name: String = svc
            .store()
            .read(|c| {
                Ok(c.query_row("SELECT name FROM device WHERE id = ?1", [&caller.device_id], |r| r.get(0))
                    .unwrap_or_else(|_| "Device".into()))
            })
            .unwrap_or_else(|_| "Device".into());
        Ok(DeviceIdentity {
            device_id: caller.device_id,
            user_id: caller.user_id,
            name,
            level: caller.level.as_str().to_string(),
        })
    }

    fn person(&self, app: &App, headers: &HeaderMap) -> std::result::Result<String, SyncError> {
        // 1. Accept a valid device token.
        if s1_auth::bearer(headers).is_some() {
            return self.device(app, headers).map(|d| d.user_id);
        }
        // 2. Otherwise accept a full server browser session.
        let Some(svc) = app.service() else {
            return Err(SyncError::new(503, "unavailable", "The host is updating"));
        };
        let Some(rt) = server::runtime(app) else {
            return Err(SyncError::new(401, "unauthorized", "Sign in to this team again."));
        };
        let Some(tok) = server::auth::cookie_token(&rt.cfg, headers) else {
            return Err(SyncError::new(401, "unauthorized", "Sign in to this team again."));
        };
        let found = svc.store().read(|c| server::auth::lookup(c, &tok, chrono::Utc::now())).map_err(SyncError::from)?;
        match found {
            server::auth::Found::Full(p, _) => Ok(p.user_id),
            _ => Err(SyncError::new(401, "unauthorized", "Sign in to this team again.")),
        }
    }
}

// ---------------------------------------------------------------------------
// 2. Real Schedule and Team hooks

pub struct RealSchedule;

fn to_shift_input(input: &ShiftArgs) -> sched_service::ShiftInput {
    sched_service::ShiftInput {
        days: input.days,
        from: input.from.clone(),
        assignee_id: input.assignee_id.clone(),
        label_id: input.label_id.clone(),
        include_done: input.include_done,
        expect: None,
    }
}

impl Schedule for RealSchedule {
    fn set_dates(&self, w: &mut W<'_>, task_id: &str, patch: &Map<String, Value>) -> Result<()> {
        sched_service::set_dates(w, task_id, patch)?;
        Ok(())
    }

    fn move_tasks(&self, w: &mut W<'_>, ids: &[String], days: i64) -> Result<()> {
        sched_service::move_tasks(w, ids, days)?;
        Ok(())
    }

    fn shift_selection(&self, c: &Connection, input: &ShiftArgs) -> Result<Vec<String>> {
        let out = sched_query::plan_shift(c, &input.project_id, &to_shift_input(input))?;
        Ok(out.moved.into_iter().map(|m| m.id).collect())
    }

    fn shift(&self, w: &mut W<'_>, input: &ShiftArgs) -> Result<()> {
        sched_service::shift(w, &input.project_id, &to_shift_input(input))?;
        Ok(())
    }

    fn add_dependency(&self, w: &mut W<'_>, id: &str, predecessor: &str, successor: &str, lag: i64) -> Result<()> {
        let input = sched_service::NewDependency {
            predecessor_id: predecessor.to_string(),
            successor_id: successor.to_string(),
            kind: Some("fs".into()),
            lag_days: Some(json!(lag)),
        };
        sched_service::add_dependency_with_id(w, Some(id), &input)?;
        Ok(())
    }

    fn update_dependency(&self, w: &mut W<'_>, id: &str, lag: i64) -> Result<()> {
        let mut patch = Map::new();
        patch.insert("lag_days".into(), json!(lag));
        sched_service::update_dependency(w, id, &patch)?;
        Ok(())
    }

    fn remove_dependency(&self, w: &mut W<'_>, id: &str) -> Result<()> {
        sched_service::remove_dependency(w, id)
    }

    fn take_baseline(&self, w: &mut W<'_>, id: &str, project_id: &str, name: &str) -> Result<()> {
        let input = sched_service::NewBaseline { name: name.to_string() };
        sched_service::take_baseline_with_id(w, Some(id), project_id, &input)?;
        Ok(())
    }
}

pub struct RealTeam;

impl Team for RealTeam {
    fn add_comment(&self, w: &mut W<'_>, id: &str, task_id: &str, body: &str) -> Result<()> {
        team_comments::add_with_id(w, Some(id), task_id, body)?;
        Ok(())
    }

    fn revert(&self, w: &mut W<'_>, event_id: &str, batch: bool) -> Result<RevertOutcome> {
        crate::features::team::revert(w, event_id, batch, false)
    }

    fn notify(&self, w: &mut W<'_>, user_id: &str, kind: &str, task_id: &str, event_seq: i64) -> Result<()> {
        team_notify::insert_direct(w, user_id, kind, task_id, event_seq)
    }
}

pub fn real_hooks() -> Hooks {
    Hooks { schedule: Arc::new(RealSchedule), team: Arc::new(RealTeam) }
}

/// Installs S2's caller auth and real schedule/team hooks on an authority `App`.
pub fn install_authority(app: &App) {
    *app.slices.sync_s2.auth.write().unwrap_or_else(|e| e.into_inner()) = Some(Arc::new(S1CallerAuth));
    *app.slices.sync_s2.hooks.write().unwrap_or_else(|e| e.into_inner()) = Some(real_hooks());
}

// ---------------------------------------------------------------------------
// 3. PushTransport over S1's Transport (pinned LAN TLS or public HTTPS)

pub struct HttpPushTransport {
    instance_id: String,
    transport: Arc<dyn S1Transport>,
    secrets: Arc<dyn SecretStore>,
}

impl HttpPushTransport {
    pub fn new(instance_id: String, transport: Arc<dyn S1Transport>, secrets: Arc<dyn SecretStore>) -> Self {
        Self { instance_id, transport, secrets }
    }

    fn token(&self) -> std::result::Result<String, CallError> {
        self.secrets
            .get(&self.instance_id)
            .map_err(|e| CallError::Unreachable(e.to_string()))?
            .ok_or_else(|| CallError::Sync(SyncError::new(401, "unauthorized", "Sign in to this team again.")))
    }

    fn decode<T: serde::de::DeserializeOwned>(status: u16, body: &[u8]) -> std::result::Result<T, CallError> {
        if (200..300).contains(&status) {
            serde_json::from_slice(body).map_err(|e| CallError::Unreachable(format!("invalid sync answer: {e}")))
        } else {
            let v: Value = serde_json::from_slice(body)
                .unwrap_or_else(|_| json!({ "code": "error", "error": String::from_utf8_lossy(body).to_string() }));
            Err(CallError::Sync(SyncError::from_body(status, &v)))
        }
    }
}

impl PushTransport for HttpPushTransport {
    fn push(&self, req: &PushRequest) -> std::result::Result<PushResponse, CallError> {
        let tok = self.token()?;
        let bytes = serde_json::to_vec(req).map_err(|e| CallError::Unreachable(e.to_string()))?;
        let res = self
            .transport
            .send(S1Req::post("/api/sync/v1/push", Some(&tok), PROTOCOL, bytes))
            .map_err(|e| CallError::Unreachable(e.0))?;
        Self::decode(res.status, &res.body)
    }

    fn preview(&self, req: &PreviewRequest) -> std::result::Result<Preview, CallError> {
        let tok = self.token()?;
        let bytes = serde_json::to_vec(req).map_err(|e| CallError::Unreachable(e.to_string()))?;
        let res = self
            .transport
            .send(S1Req::post("/api/sync/v1/preview", Some(&tok), PROTOCOL, bytes))
            .map_err(|e| CallError::Unreachable(e.0))?;
        Self::decode(res.status, &res.body)
    }

    fn holds(&self, open_only: bool) -> std::result::Result<Vec<Hold>, CallError> {
        let tok = self.token()?;
        let path = if open_only { "/api/sync/v1/holds" } else { "/api/sync/v1/holds?state=all" };
        let res =
            self.transport.send(S1Req::get(path, Some(&tok), PROTOCOL)).map_err(|e| CallError::Unreachable(e.0))?;
        let v: Value = Self::decode(res.status, &res.body)?;
        let arr = v.get("holds").cloned().unwrap_or(Value::Array(Vec::new()));
        serde_json::from_value(arr).map_err(|e| CallError::Unreachable(format!("invalid holds answer: {e}")))
    }

    fn resolve(&self, id: &str, req: &ResolveRequest) -> std::result::Result<ResolveResponse, CallError> {
        let tok = self.token()?;
        let bytes = serde_json::to_vec(req).map_err(|e| CallError::Unreachable(e.to_string()))?;
        let path = format!("/api/sync/v1/holds/{id}/resolve");
        let res = self
            .transport
            .send(S1Req::post(&path, Some(&tok), PROTOCOL, bytes))
            .map_err(|e| CallError::Unreachable(e.0))?;
        Self::decode(res.status, &res.body)
    }
}
