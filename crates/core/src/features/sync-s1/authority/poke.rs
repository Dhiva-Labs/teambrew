//! `GET /api/sync/v1/poke` (SYNC.md, 6.9): a server-sent event stream for one
//! device. It carries no content: `head` says the log moved (the device then
//! pulls), and `refused` says the device check failed (the device then makes
//! one pull to see the code). A keep-alive comment goes out every 15 s.
//!
//! Hook: SYNC.md has the poke subscribe to the team slice's live Hub, which
//! sees every writer through `PRAGMA data_version`. Until that lands, it
//! listens to `app.live` (commits made through this process) and also reads
//! the log's head once a second, which catches other writers too.

use std::convert::Infallible;
use std::sync::Arc;
use std::time::{Duration, Instant};

use axum::extract::State;
use axum::http::HeaderMap;
use axum::response::sse::{Event as SseEvent, KeepAlive, Sse};
use axum::response::{IntoResponse, Response};
use tokio::sync::broadcast::error::TryRecvError;

use super::auth::{self, DeviceCaller};
use super::{blocking, device, epoch, service};
use crate::api::App;
use crate::features::sync_s1::error::SyncError;
use crate::features::sync_s1::protocol::PokeHead;

/// How often the stream re-runs the device check.
pub const RECHECK: Duration = Duration::from_secs(60);
const TICK: Duration = Duration::from_millis(250);
const READ_HEAD_EVERY: Duration = Duration::from_secs(1);

fn head_event(h: &PokeHead) -> SseEvent {
    let id = format!("{}:{}:{}", h.epoch, h.seq, h.event_id.as_deref().unwrap_or(""));
    SseEvent::default().event("head").id(id).data(serde_json::to_string(h).unwrap_or_default())
}

struct Poke {
    app: Arc<App>,
    token: Option<String>,
    protocol: u32,
    last: Option<PokeHead>,
    live: tokio::sync::broadcast::Receiver<i64>,
    team_live: tokio::sync::broadcast::Receiver<crate::features::team::live::Msg>,
    checked: Instant,
    read: Instant,
    done: bool,
}

async fn read_head(app: &Arc<App>) -> Result<PokeHead, SyncError> {
    let svc = service(app)?;
    blocking(move || {
        Ok(svc.store().read(|c| {
            let h = epoch::head(c)?;
            Ok(PokeHead { epoch: epoch::current(c)?, seq: h.seq, event_id: h.event_id })
        })?)
    })
    .await
}

pub async fn handler(State(app): State<Arc<App>>, headers: HeaderMap, caller: DeviceCaller) -> Response {
    let team_live = app.slices.team.live.subscribe();
    if let Ok(svc) = service(&app) {
        let app2 = app.clone();
        let _ = tokio::task::spawn_blocking(move || {
            let _ = svc.store().read(|c| app2.slices.team.live.ensure_started(&app2, c));
        })
        .await;
    }
    let state = Poke {
        live: app.live.subscribe(),
        team_live,
        app,
        token: auth::bearer(&headers),
        protocol: caller.protocol,
        last: None,
        checked: Instant::now(),
        read: Instant::now() - READ_HEAD_EVERY,
        done: false,
    };
    let stream = futures_util::stream::unfold(state, |mut s| async move {
        if s.done {
            return None;
        }
        loop {
            if s.checked.elapsed() >= RECHECK {
                s.checked = Instant::now();
                let (svc, token, protocol) = (service(&s.app).ok()?, s.token.clone(), s.protocol);
                if let Err(e) = blocking(move || device::check(&svc, token.as_deref(), protocol, None)).await {
                    s.done = true;
                    let data = serde_json::to_string(&e.body()).unwrap_or_default();
                    return Some((Ok::<_, Infallible>(SseEvent::default().event("refused").data(data)), s));
                }
            }
            let mut moved = false;
            while let Ok(_) | Err(TryRecvError::Lagged(_)) = s.live.try_recv() {
                moved = true;
            }
            while let Ok(_) | Err(TryRecvError::Lagged(_)) = s.team_live.try_recv() {
                moved = true;
            }
            if moved || s.last.is_none() || s.read.elapsed() >= READ_HEAD_EVERY {
                s.read = Instant::now();
                if let Ok(h) = read_head(&s.app).await
                    && s.last.as_ref() != Some(&h)
                {
                    s.last = Some(h.clone());
                    return Some((Ok(head_event(&h)), s));
                }
            }
            tokio::time::sleep(TICK).await;
        }
    });
    Sse::new(stream).keep_alive(KeepAlive::new().interval(Duration::from_secs(15))).into_response()
}
