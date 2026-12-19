//! `/api/ops/...`: the update check's state and switch (the desktop
//! first-launch note, before setup, and the server's setup checklist show
//! it; [`update::may_switch`] says who may use it), and each person's
//! reminder switches.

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
    let kind = app.kind;
    let st = blocking(move || {
        let policy = update::Policy::from_build();
        update::switch_for(svc.store(), &policy, kind, actor.user_id.as_deref(), body.enabled, chrono::Utc::now())
    })
    .await?;
    Ok(Json(serde_json::to_value(st).map_err(Error::from)?))
}

fn prefs_of(c: &rusqlite::Connection, uid: &str, email_ready: bool) -> crate::Result<Value> {
    let mut out = Vec::new();
    for (kind, label) in data::PREF_KINDS {
        out.push(json!({ "kind": kind, "label": label, "enabled": data::enabled(c, uid, kind)? }));
    }
    // Where the digest goes: the person's own address, when they can sign
    // in and this install can send email (reminders::people's rule).
    let person = super::reminders::people(c)?.into_iter().find(|p| p.id == uid);
    let address = person.as_ref().and_then(|p| p.email.clone());
    let timezone = person.map(|p| p.timezone);
    Ok(json!({
        "send_hour": super::when::SEND_HOUR,
        "timezone": timezone,
        "kinds": out,
        "email": { "ready": email_ready, "address": address },
    }))
}

/// The asking person's switches.
pub async fn my_prefs(State(app): State<Arc<App>>, CurrentActor(actor): CurrentActor) -> ApiResult {
    let uid = actor.user_id.ok_or_else(|| Error::Refused("set up the workspace first".into()))?;
    let a = app.clone();
    Ok(Json(read(&app, move |c| prefs_of(c, &uid, super::wiring::email_ready(&a, c)?)).await?))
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
    let a = app.clone();
    let v = blocking(move || {
        let at = crate::clock::now();
        svc.store().write(|tx| {
            for (k, on) in &changes {
                data::set_enabled(tx, &uid, k, *on, &at)?;
            }
            prefs_of(tx, &uid, super::wiring::email_ready(&a, tx)?)
        })
    })
    .await?;
    Ok(Json(v))
}
