//! The live stream (plan, M1 "Live and audit"): every committed event,
//! including writes from another process, with `<epoch>:<seq>:<event_id>`
//! ids, Last-Event-ID replay and a reload on a mismatch.

use std::sync::Arc;
use std::time::Duration;

use crewline_core::api::{self, App, Mode};
use crewline_core::config::Storage;
use crewline_core::db::Store;
use crewline_core::ops::{DataLock, upgrade};
use crewline_core::service::project::{self, NewProject};
use crewline_core::service::setup::{SetupInput, setup};
use crewline_core::service::task::{self, NewTask};
use crewline_core::service::{Actor, Service, Via};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;

struct Running {
    _dir: tempfile::TempDir,
    path: std::path::PathBuf,
    port: u16,
    owner: Actor,
    project: String,
}

async fn start() -> Running {
    let dir = tempfile::tempdir().unwrap();
    crewline_core::config::prepare_data_dir(dir.path()).unwrap();
    let lock = Arc::new(DataLock::try_acquire(dir.path()).unwrap());
    let store = match upgrade::open_desktop(&lock).unwrap() {
        upgrade::Opened::Ready { store, .. } => store,
        _ => panic!("new file should open"),
    };
    let svc = Arc::new(Service::new(Arc::new(store)));
    let system = Actor { user_id: None, via: Via::App, agent: None };
    let res = svc
        .command(&system, None, |w| {
            setup(w, &SetupInput { your_name: "Asha".into(), workspace_name: "North".into(), timezone: None })
        })
        .unwrap();
    let owner = Actor { user_id: Some(res.owner_id), via: Via::App, agent: None };
    let project = svc
        .command(&owner, None, |w| {
            project::create(
                w,
                &NewProject { key: "WEB".into(), name: "Web".into(), colour: None, description: None, status: None },
            )
        })
        .unwrap();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let path = dir.path().join("crewline.db");
    let app = Arc::new(App::new(Mode::Normal(svc), port, "s".into(), lock, Storage::inspect(dir.path())));
    let router = api::routes().with_state(app);
    tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    Running { _dir: dir, path, port, owner, project }
}

/// Opens the stream and returns the connection.
async fn open(port: u16, last_id: Option<&str>) -> TcpStream {
    let mut s = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
    let mut req = format!("GET /api/events/live HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nAccept: text/event-stream\r\n");
    if let Some(id) = last_id {
        req.push_str(&format!("Last-Event-ID: {id}\r\n"));
    }
    req.push_str("\r\n");
    s.write_all(req.as_bytes()).await.unwrap();
    s
}

/// Reads until `needle` shows up, or fails after a few seconds.
async fn read_until(s: &mut TcpStream, buf: &mut String, needle: &str) {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(8);
    while !buf.contains(needle) {
        let mut chunk = [0u8; 4096];
        let n = tokio::time::timeout_at(deadline, s.read(&mut chunk))
            .await
            .unwrap_or_else(|_| panic!("no {needle:?} in:\n{buf}"))
            .unwrap();
        assert!(n > 0, "stream closed; got:\n{buf}");
        buf.push_str(&String::from_utf8_lossy(&chunk[..n]));
    }
}

fn ids(buf: &str) -> Vec<String> {
    buf.lines()
        .filter_map(|l| l.strip_prefix("id: ").or_else(|| l.strip_prefix("id:")))
        .map(|s| s.trim().to_string())
        .collect()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn every_commit_reaches_the_stream_with_replay_and_reload() {
    let r = start().await;
    let mut s = open(r.port, None).await;
    let mut buf = String::new();
    read_until(&mut s, &mut buf, "event: hello").await;
    assert!(buf.to_ascii_lowercase().contains("x-accel-buffering: no"), "{buf}");
    let hello = ids(&buf).pop().unwrap();
    assert!(hello.starts_with("0:"), "epoch:seq:id, got {hello}");

    // A write from another process: a second store on the same file.
    let other = Service::new(Arc::new(Store::open(&r.path).unwrap()));
    let (pid, owner) = (r.project.clone(), r.owner.clone());
    let t = tokio::task::spawn_blocking(move || {
        other.command(&owner, None, |w| {
            task::create(w, &pid, &NewTask { title: "From mcp".into(), rest: Default::default() })
        })
    })
    .await
    .unwrap()
    .unwrap();
    read_until(&mut s, &mut buf, &t).await;
    assert!(buf.contains("event: change"));
    let last = ids(&buf).pop().unwrap();
    let parts: Vec<&str> = last.split(':').collect();
    assert_eq!(parts.len(), 3);
    drop(s);

    // Reconnecting from the hello replays exactly what was missed.
    let mut s2 = open(r.port, Some(&hello)).await;
    let mut b2 = String::new();
    read_until(&mut s2, &mut b2, &t).await;
    assert!(!b2.contains("event: reload"), "{b2}");
    drop(s2);

    // An id from another history (a restore): told to reload.
    let bogus = format!("0:{}:not-this-event", parts[1]);
    let mut s3 = open(r.port, Some(&bogus)).await;
    let mut b3 = String::new();
    read_until(&mut s3, &mut b3, "event: reload").await;
    // A different epoch, too.
    let mut s4 = open(r.port, Some(&format!("9.x:{}:{}", parts[1], parts[2]))).await;
    let mut b4 = String::new();
    read_until(&mut s4, &mut b4, "event: reload").await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_new_reminder_tells_the_windows() {
    let r = start().await;
    let other = Arc::new(Service::new(Arc::new(Store::open(&r.path).unwrap())));
    let (pid, owner, o2) = (r.project.clone(), r.owner.clone(), other.clone());
    let me = owner.user_id.clone().unwrap();
    let t = tokio::task::spawn_blocking(move || {
        o2.command(&owner, None, |w| {
            task::create(
                w,
                &pid,
                &NewTask {
                    title: "Sign the lease".into(),
                    rest: serde_json::json!({ "assignee_id": me }).as_object().unwrap().clone(),
                },
            )
        })
    })
    .await
    .unwrap()
    .unwrap();
    let mut s = open(r.port, None).await;
    let mut buf = String::new();
    read_until(&mut s, &mut buf, "event: hello").await;
    // A due date set without an event (the day rolling over does the same):
    // the reminder it makes is no activity event, so the stream says so.
    let tomorrow = (chrono::Local::now().date_naive() + chrono::Duration::days(1)).format("%Y-%m-%d").to_string();
    tokio::task::spawn_blocking(move || {
        other.store().write(|tx| Ok(tx.execute("UPDATE task SET deadline = ?1 WHERE id = ?2", [&tomorrow, &t])?))
    })
    .await
    .unwrap()
    .unwrap();
    read_until(&mut s, &mut buf, "event: refresh").await;
    assert!(buf.contains("data: reminders"), "{buf}");
}
