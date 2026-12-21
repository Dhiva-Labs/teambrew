//! The poke (SYNC.md, 6.9): a server-sent event stream that carries no
//! content, only "the log moved", so the device pulls. And the sync routes
//! answer only on an authority.

#[path = "sync-s1_support/mod.rs"]
mod support;

use std::sync::Arc;
use std::time::Duration;

use futures_util::StreamExt;
use support::{Authority, Device};
use teambrew_core::api::{App, Mode};
use teambrew_core::features::sync_s1::authority::{self, epoch};
use teambrew_core::features::sync_s1::client::settings::Choice;
use teambrew_core::features::sync_s1::protocol::PROTOCOL;
use tower::ServiceExt;

async fn next_text(
    body: &mut (impl futures_util::Stream<Item = Result<axum::body::Bytes, axum::Error>> + Unpin),
) -> String {
    let mut out = String::new();
    while !out.contains("\n\n") {
        let chunk = tokio::time::timeout(Duration::from_secs(10), body.next()).await.expect("a poke within 10 s");
        out.push_str(&String::from_utf8_lossy(&chunk.unwrap().unwrap()));
    }
    out
}

#[test]
fn poke_says_head_and_moves_with_the_log() {
    let a = Authority::start();
    a.add_person("Ravi", "ravi@example.test", "member");
    let web = a.add_project("WEB", "Website");
    let mut d = Device::new(&a, "ravi");
    d.sign_in("ravi@example.test", Choice::ReadOnly).unwrap();
    let token = d.token().unwrap();
    let router = axum::Router::new().merge(authority::routes()).with_state(a.app.clone());
    let rt = tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build().unwrap();
    rt.block_on(async {
        let req = axum::http::Request::builder()
            .uri("/api/sync/v1/poke")
            .header("authorization", format!("Bearer {token}"))
            .header("crewline-sync-protocol", PROTOCOL.to_string())
            .body(axum::body::Body::empty())
            .unwrap();
        let res = router.clone().oneshot(req).await.unwrap();
        assert_eq!(res.status(), 200);
        assert_eq!(res.headers()["content-type"], "text/event-stream");
        let mut body = res.into_body().into_data_stream();
        let head = a.read(epoch::head);
        let first = next_text(&mut body).await;
        assert!(first.contains("event: head"), "{first}");
        assert!(first.contains(&format!("\"seq\":{}", head.seq)), "{first}");
        assert!(!first.contains("WEB"), "no content travels on the poke");

        let svc = a.svc();
        let owner = a.owner();
        let pid = web.clone();
        tokio::task::spawn_blocking(move || {
            svc.command(&owner, None, |w| {
                teambrew_core::service::task::create(
                    w,
                    &pid,
                    &teambrew_core::service::task::NewTask { title: "New".into(), rest: Default::default() },
                )
            })
            .unwrap()
        })
        .await
        .unwrap();
        let moved = next_text(&mut body).await;
        assert!(moved.contains(&format!("\"seq\":{}", head.seq + 1)), "{moved}");
        assert!(
            moved.contains(&format!("id: {}:{}:", "0.", head.seq + 1)),
            "the SSE id is <epoch>:<seq>:<event_id>: {moved}"
        );

        // A poke without a valid device token is refused up front.
        let req = axum::http::Request::builder()
            .uri("/api/sync/v1/poke")
            .header("crewline-sync-protocol", PROTOCOL.to_string())
            .body(axum::body::Body::empty())
            .unwrap();
        assert_eq!(router.oneshot(req).await.unwrap().status(), 401);
    });
}

#[test]
fn sync_routes_answer_only_on_an_authority() {
    let a = Authority::start();
    a.add_person("Ravi", "ravi@example.test", "member");
    let mut d = Device::new(&a, "ravi");
    d.sign_in("ravi@example.test", Choice::ReadOnly).unwrap();
    // The same file served as a desktop app (the owner's loopback window).
    let desktop = Arc::new(App::new(
        Mode::Normal(a.svc()),
        0,
        "x".into(),
        Arc::new(teambrew_core::ops::DataLock::try_acquire(tempfile::tempdir().unwrap().path()).unwrap()),
        teambrew_core::config::Storage::inspect(a.dir.path()),
    ));
    let router = axum::Router::new().merge(authority::routes()).with_state(desktop);
    let rt = tokio::runtime::Runtime::new().unwrap();
    let req = axum::http::Request::builder()
        .uri("/api/sync/v1/snapshot")
        .header("authorization", format!("Bearer {}", d.token().unwrap()))
        .header("crewline-sync-protocol", PROTOCOL.to_string())
        .body(axum::body::Body::empty())
        .unwrap();
    assert_eq!(rt.block_on(router.oneshot(req)).unwrap().status(), 404);
}
