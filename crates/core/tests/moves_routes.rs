//! The moves slice over HTTP, as a desktop window or a team server serves
//! it: the upload takes its large body on the desktop alone, and a server
//! refuses it before reading a byte (plan, section 10); every list of
//! events marks the ones an import brought in (plan, section 5); and
//! replacing a newer Crewline's file, in recovery, is confirmed and keeps
//! that file first.

mod common;

use std::io::{Read, Write};
use std::net::TcpStream;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use axum::Router;
use axum::extract::DefaultBodyLimit;
use crewline_core::Error;
use crewline_core::api::{self, App, AppKind, Mode, Recovery};
use crewline_core::config::Storage;
use crewline_core::db::{self, migrate};
use crewline_core::features::moves::{self, bundle, replace, service as mv};
use crewline_core::ops::{self, DataLock, upgrade};
use crewline_core::service::Service;
use serde_json::Value;

const SECRET: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";

/// Opens the data folder's workspace as the app does: served, or in
/// recovery when the file is from a newer Crewline.
fn open(dir: &Path) -> (Arc<DataLock>, Mode) {
    crewline_core::config::prepare_data_dir(dir).unwrap();
    let lock = Arc::new(DataLock::try_acquire(dir).unwrap());
    let mode = match upgrade::open_desktop(&lock).unwrap() {
        upgrade::Opened::Ready { store, .. } => Mode::Normal(Arc::new(Service::new(Arc::new(store)))),
        upgrade::Opened::Newer { file, program, offers } => {
            Mode::Recovery(Recovery { reason: "newer_schema", file_schema: file, program_schema: program, offers })
        }
    };
    (lock, mode)
}

fn app(dir: &Path, kind: AppKind, port: u16) -> Arc<App> {
    let (lock, mode) = open(dir);
    Arc::new(App::new(mode, port, SECRET.into(), lock, Storage::inspect(dir)).with_kind(kind))
}

/// Serves `router` on `listener` from a thread of its own, for the test's life.
fn serve(listener: std::net::TcpListener, router: Router) {
    listener.set_nonblocking(true).unwrap();
    std::thread::spawn(move || {
        let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        rt.block_on(async move {
            let l = tokio::net::TcpListener::from_std(listener).unwrap();
            axum::serve(l, router).await.unwrap();
        });
    });
}

fn listen() -> (std::net::TcpListener, u16) {
    let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = l.local_addr().unwrap().port();
    (l, port)
}

/// Sends `head` (with its blank line) and then `body`, which may be shorter
/// than the Content-Length it names, and reads the answer for up to 5 s.
/// Status 0 means nothing came back in that time.
fn send(port: u16, head: &str, body: &[u8]) -> (u16, String) {
    let mut s = TcpStream::connect(("127.0.0.1", port)).unwrap();
    s.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
    s.write_all(head.as_bytes()).unwrap();
    s.write_all(body).unwrap();
    let mut buf = Vec::new();
    let mut chunk = [0u8; 16 * 1024];
    while let Ok(n) = s.read(&mut chunk) {
        if n == 0 {
            break;
        }
        buf.extend_from_slice(&chunk[..n]);
    }
    let text = String::from_utf8_lossy(&buf).to_string();
    let status = text.get(9..12).and_then(|s| s.parse().ok()).unwrap_or(0);
    let body = text.split_once("\r\n\r\n").map(|(_, b)| b.to_string()).unwrap_or_default();
    (status, body)
}

fn get_json(port: u16, path: &str) -> (u16, Value) {
    let (status, body) =
        send(port, &format!("GET {path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\n\r\n"), b"");
    (status, serde_json::from_str(&body).unwrap_or(Value::Null))
}

const BIG: usize = 3 << 20;

#[test]
fn a_server_refuses_the_upload_before_reading_its_body() {
    let d = tempfile::tempdir().unwrap();
    let app = app(d.path(), AppKind::Server, 0);
    // As the server slice mounts them: every route, a 1 MiB limit outside.
    let (listener, port) = listen();
    serve(listener, api::routes().with_state(app).layer(DefaultBodyLimit::max(1 << 20)));

    // A 3 MiB body is announced and never sent: a server that waited for
    // it before refusing would not answer at all.
    let head = format!(
        "POST /api/moves/upload?name=big.tar HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\n\
         Content-Type: application/octet-stream\r\nContent-Length: {BIG}\r\n\r\n"
    );
    let (status, body) = send(port, &head, b"");
    assert_eq!(status, 404, "answered before the body: {body}");
    assert!(!d.path().join(".uploads").exists());
}

#[test]
fn the_desktop_takes_an_upload_larger_than_other_routes_allow() {
    let d = tempfile::tempdir().unwrap();
    let (listener, port) = listen();
    serve(listener, api::router(app(d.path(), AppKind::Desktop, port)));
    let head = format!(
        "POST /api/moves/upload?name=big.tar HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nOrigin: http://127.0.0.1:{port}\r\n\
         X-Crewline-Launch: {SECRET}\r\nConnection: close\r\nContent-Type: application/octet-stream\r\n\
         Content-Length: {BIG}\r\n\r\n"
    );
    // Read in full, then checked like any file from outside.
    let (status, body) = send(port, &head, &vec![b'x'; BIG]);
    assert_eq!(status, 409, "{body}");
    assert!(body.contains("not a Crewline workspace file"), "{body}");
}

#[test]
fn every_list_of_events_marks_what_an_import_brought_in() {
    let ws = common::workspace();
    ws.svc
        .command(&ws.owner, None, |w| mv::sample::create(w, chrono::NaiveDate::from_ymd_opt(2026, 12, 18).unwrap()))
        .unwrap();
    let r = bundle::export_bundle(&ws.svc, &ws.owner, ws.dir.path(), None, None).unwrap();
    let sd = tempfile::tempdir().unwrap();
    crewline_core::config::prepare_data_dir(sd.path()).unwrap();
    let slock = DataLock::try_acquire(sd.path()).unwrap();
    moves::import_desktop_as(&slock, &r.path, &moves::cli_actor()).unwrap();
    // When each event was imported, as the server's log has it.
    let c = db::connect_untrusted(&ops::db_path(sd.path())).unwrap();
    let marks: std::collections::BTreeMap<String, Option<String>> = c
        .prepare("SELECT id, imported_at FROM activity_event")
        .unwrap()
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
        .unwrap()
        .map(Result::unwrap)
        .collect();
    let (project, task): (String, String) = c
        .query_row("SELECT t.project_id, t.id FROM task t JOIN project p ON p.id = t.project_id WHERE p.key || '-' || t.number = 'WEB-5'", [], |r| {
            Ok((r.get(0)?, r.get(1)?))
        })
        .unwrap();
    drop(c);

    // The server's file, served with every route.
    let store = db::Store::open(&ops::db_path(sd.path())).unwrap();
    let mode = Mode::Normal(Arc::new(Service::new(Arc::new(store))));
    let app = App::new(mode, 0, SECRET.into(), Arc::new(slock), Storage::inspect(sd.path()));
    let (listener, port) = listen();
    serve(listener, api::routes().with_state(Arc::new(app)));
    let lists = [
        format!("/api/tasks/{task}/history"),
        format!("/api/projects/{project}/activity?limit=500"),
        // The team slice's audit log; until it lands the route is absent.
        "/api/events?limit=500".to_string(),
    ];
    for path in &lists {
        let (status, v) = get_json(port, path);
        if status == 404 && path.starts_with("/api/events?") {
            continue;
        }
        assert_eq!(status, 200, "{path}: {v}");
        let events = v.as_array().unwrap_or_else(|| panic!("{path}: {v}"));
        let mut imported = 0;
        for e in events {
            let id = e["id"].as_str().unwrap();
            let want = marks.get(id).unwrap_or_else(|| panic!("{path}: unknown event {id}"));
            assert_eq!(e["imported_at"].as_str(), want.as_deref(), "{path}: event {id}");
            imported += usize::from(want.is_some());
        }
        assert!(imported > 0, "{path} lists no imported event");
    }
}

/// A desktop data folder whose file a newer Crewline wrote: it opens in recovery.
fn newer_desktop() -> (tempfile::TempDir, i64) {
    let ws = common::workspace();
    let path = ws.path();
    let common::Ws { dir, lock, svc, .. } = ws;
    drop(svc);
    drop(lock);
    let c = db::connect(&path).unwrap();
    let newer = migrate::LATEST + 1;
    c.pragma_update(None, "user_version", newer).unwrap();
    drop(c);
    (dir, newer)
}

fn schema(path: &Path) -> i64 {
    migrate::user_version(&db::connect_untrusted(path).unwrap()).unwrap()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn replacing_a_newer_file_is_confirmed_and_keeps_it_first() {
    let (d, newer) = newer_desktop();
    let app = app(d.path(), AppKind::Desktop, 0);
    assert!(app.service().is_none(), "a newer file opens in recovery");
    let file = ops::db_path(d.path());

    // Unconfirmed, nothing happens to the file.
    let input = || replace::ReplaceInput { token: None, confirm: false, fork: false };
    match replace::replace(&app, input()).await {
        Err(Error::Refused(m)) => assert!(m.contains("Confirm first"), "{m}"),
        other => panic!("{other:?}"),
    }
    assert_eq!(schema(&file), newer);
    assert!(app.service().is_none());

    // Confirmed, the newer file is kept as a snapshot, then the new one opens.
    let rep = replace::replace(&app, replace::ReplaceInput { confirm: true, ..input() }).await.unwrap();
    assert_eq!(rep.opened, "new");
    let kept = d.path().join("snapshots").join(rep.kept_as.as_deref().unwrap());
    assert!(kept.file_name().unwrap().to_string_lossy().starts_with("pre-restore-"), "{kept:?}");
    assert_eq!(schema(&kept), newer, "the snapshot is the newer file");
    let workspace: Option<String> =
        db::connect_untrusted(&kept).unwrap().query_row("SELECT name FROM workspace", [], |r| r.get(0)).unwrap();
    assert_eq!(workspace.as_deref(), Some("Northwind Studio"));
    assert_eq!(schema(&file), migrate::LATEST);
    let svc = app.service().expect("the new workspace is served");
    assert!(svc.store().read(crewline_core::service::query::workspace).unwrap().is_none());
}
