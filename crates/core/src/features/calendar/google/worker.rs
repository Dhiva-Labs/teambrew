//! Runs the pusher while the app runs: at launch (catching up on what
//! changed while it was closed), a few seconds after each change made
//! through this program, on "Check now" or a new link, and on a poll for
//! changes made by other processes (the CLI, `teambrew mcp`). Only the
//! authority runs it: never an offline copy or `teambrew mcp` (D13, D23).

use std::sync::Arc;
use std::sync::atomic::Ordering;

use crate::api::App;

pub fn start(app: &Arc<App>) {
    let st = &app.slices.calendar.google;
    if st.worker_started.swap(true, Ordering::SeqCst) {
        return;
    }
    if tokio::runtime::Handle::try_current().is_err() {
        st.worker_started.store(false, Ordering::SeqCst);
        return;
    }
    let app = app.clone();
    tokio::spawn(run(app));
}

/// One pass: connect attempts that expired give back their unkept tokens,
/// then every link that is due is pushed (the first pass also reads the
/// fence of paused links again: `GoogleState::fences_due`).
async fn push(app: &Arc<App>) {
    let Some(svc) = app.service() else { return };
    let app2 = app.clone();
    let _ = tokio::task::spawn_blocking(move || {
        let st = &app2.slices.calendar.google;
        super::oauth::sweep_expired(st);
        match super::push::push_due(&svc, st, app2.kind) {
            // Dates that came back from Google show in open windows at once.
            Ok(r) if r.iter().any(|r| r.pulled > 0) => super::pull::tell_live(&app2, &svc),
            Ok(_) => {}
            Err(e) => eprintln!("teambrew: google calendar: {e}"),
        }
    })
    .await;
}

async fn run(app: Arc<App>) {
    let mut live = app.live.subscribe();
    push(&app).await;
    loop {
        let timing = app.slices.calendar.google.timing();
        tokio::select! {
            r = live.recv() => {
                if matches!(r, Err(tokio::sync::broadcast::error::RecvError::Closed)) {
                    return;
                }
                // Gather changes for a few seconds, then push them together.
                tokio::time::sleep(timing.gather).await;
                while live.try_recv().is_ok() {}
            }
            _ = app.slices.calendar.google.kick.notified() => {}
            _ = tokio::time::sleep(timing.poll) => {}
        }
        push(&app).await;
    }
}
