//! `/api/ops/...`: the update check's state and switch (the desktop
//! first-launch note and the server's setup checklist show it), and each
//! person's reminder switches.

use std::sync::Arc;

use axum::Json;
use axum::extract::State;
use serde::Deserialize;
use serde_json::{Map, Value, json};

use super::{data, update};
use crate::api::App;
use crate::api::actor::CurrentActor;
use crate::api::handlers::{ApiResult, blocking, read, service};
use crate::error::{Error, invalid};

/// Only an owner or admin may switch the update check. On a desktop the
/// window acts as the owner. (The server slice's role check replaces this
/// lookup at integration.)
fn may_admin(c: &rusqlite::Connection, user_id: Option<&str>) -> crate::Result<()> {
    let Some(uid) = user_id else { return Err(Error::Refused("set up the workspace first".into())) };
    let role: Option<String> = rusqlite::OptionalExtension::optional(c.query_row(
        "SELECT role FROM user WHERE id = ?1 AND deleted_at IS NULL AND disabled = 0",
        [uid],
        |r| r.get(0),
    ))?;
    match role.as_deref() {
        Some("owner" | "admin") => Ok(()),
        _ => Err(Error::Refused("Only an owner or admin can change the update check.".into())),
    }
}

pub async fn update_status(State(app): State<Arc<App>>) -> ApiResult {
    let st = read(&app, |c| update::status(c, &update::Policy::from_build())).await?;
    Ok(Json(serde_json::to_value(st).map_err(Error::from)?))
}

#[derive(Deserialize)]
pub struct SwitchBody {
    enabled: bool,
}

pub async fn set_update_check(
    State(app): State<Arc<App>>,
    CurrentActor(actor): CurrentActor,
    Json(body): Json<SwitchBody>,
) -> ApiResult {
    let svc = service(&app)?;
    let st = blocking(move || {
        let policy = update::Policy::from_build();
        svc.store().read(|c| may_admin(c, actor.user_id.as_deref()))?;
        update::set_enabled(svc.store(), &policy, body.enabled, chrono::Utc::now())?;
        svc.store().read(|c| update::status(c, &policy))
    })
    .await?;
    Ok(Json(serde_json::to_value(st).map_err(Error::from)?))
}

fn prefs_of(c: &rusqlite::Connection, uid: &str) -> crate::Result<Value> {
    let mut out = Vec::new();
    for (kind, label) in data::PREF_KINDS {
        out.push(json!({ "kind": kind, "label": label, "enabled": data::enabled(c, uid, kind)? }));
    }
    Ok(json!({ "send_hour": super::when::SEND_HOUR, "kinds": out }))
}

/// The asking person's switches.
pub async fn my_prefs(State(app): State<Arc<App>>, CurrentActor(actor): CurrentActor) -> ApiResult {
    let uid = actor.user_id.ok_or_else(|| Error::Refused("set up the workspace first".into()))?;
    Ok(Json(read(&app, move |c| prefs_of(c, &uid)).await?))
}

/// Sets some of the asking person's switches: `{"overdue": false, ...}`.
pub async fn set_my_prefs(
    State(app): State<Arc<App>>,
    CurrentActor(actor): CurrentActor,
    Json(body): Json<Map<String, Value>>,
) -> ApiResult {
    let uid = actor.user_id.ok_or_else(|| Error::Refused("set up the workspace first".into()))?;
    let mut changes = Vec::new();
    for (k, v) in &body {
        if !data::is_pref_kind(k) {
            return Err(invalid(format!("{k} is not a reminder kind")).into());
        }
        let on = v.as_bool().ok_or_else(|| invalid(format!("{k} must be true or false")))?;
        changes.push((k.clone(), on));
    }
    let svc = service(&app)?;
    let v = blocking(move || {
        let at = crate::clock::now();
        svc.store().write(|tx| {
            for (k, on) in &changes {
                data::set_enabled(tx, &uid, k, *on, &at)?;
            }
            prefs_of(tx, &uid)
        })
    })
    .await?;
    Ok(Json(v))
}
