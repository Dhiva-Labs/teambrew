//! A team server's first run (plan, 9.3 and M1's "Done looks like"):
//! setup mode, the one-time token, exactly one owner however many
//! submissions race, resuming at the step reached, and the server checks.

mod server_util;

use std::sync::Arc;

use axum::http::{Method, StatusCode};
use serde_json::json;
use server_util::*;
use teambrew_core::features::server::config::{Input, ServerConfig};
use teambrew_core::features::server::{serve, store};

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn setup_mode_answers_only_health_and_setup() {
    let s = server();
    assert_eq!(s.get("/healthz", None).await.status, StatusCode::OK);
    // Docker's health check calls 127.0.0.1:<port> whatever the public name.
    let r = s
        .send(Method::GET, "/healthz", None, &Opts { host: Some("127.0.0.1:8080".into()), ..Default::default() })
        .await;
    assert_eq!(r.status, StatusCode::OK);
    for path in ["/api/state", "/api/projects", "/api/admin/users", "/api/auth/me"] {
        let r = s.get(path, None).await;
        assert_eq!(r.status, StatusCode::SERVICE_UNAVAILABLE, "{path}");
        assert_eq!(r.body["setup_required"], json!(true), "{path}");
    }
    let r = s.get("/api/server/status", None).await;
    assert_eq!(r.status, StatusCode::OK);
    assert_eq!(r.body["setup"]["required"], json!(true));
    assert_eq!(r.body["mode"], json!("server"));
    assert!(r.body["epoch"]["counter"].as_i64().unwrap() >= 1);
    // The UI's page itself loads, so the setup page can show.
    // (A build without ui/dist answers 503 "no UI" here, never "setup required".)
    assert_ne!(s.get("/setup-server", None).await.body["setup_required"], json!(true));
    // The desktop's own setup route never runs here.
    let r = s.post("/api/setup", None, json!({ "your_name": "X", "workspace_name": "Y" })).await;
    assert_ne!(r.status, StatusCode::OK);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_missing_wrong_or_used_token_is_refused() {
    let s = server();
    let body = |t: &str| json!({ "token": t, "name": "Asha", "email": "asha@example.com", "password": PASSWORD });
    let r = s
        .post("/api/server/setup/owner", None, json!({ "name": "A", "email": "a@example.com", "password": PASSWORD }))
        .await;
    assert!(r.status.is_client_error(), "missing token: {:?}", r.status);
    let r = s.post("/api/server/setup/owner", None, body("not-the-token-0000000000000000000000000")).await;
    assert_eq!(r.status, StatusCode::FORBIDDEN);
    let r = s.post("/api/server/setup/owner", None, body("")).await;
    assert_eq!(r.status, StatusCode::FORBIDDEN);
    let token = s.setup_token();
    let r = s.post("/api/server/setup/owner", None, body(&token)).await;
    assert_eq!(r.status, StatusCode::OK, "{:?}", r.body);
    // Used up: the file is gone and the same token is refused.
    assert!(serve::read_setup_token(s.dir.path()).is_none());
    let r = s
        .post(
            "/api/server/setup/owner",
            None,
            json!({ "token": token, "name": "Eve", "email": "eve@example.com", "password": PASSWORD }),
        )
        .await;
    assert_eq!(r.status, StatusCode::FORBIDDEN);
    let owners: i64 = s.db().query_row("SELECT count(*) FROM user WHERE role = 'owner'", [], |r| r.get(0)).unwrap();
    assert_eq!(owners, 1);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 8)]
async fn twenty_parallel_submissions_create_exactly_one_owner() {
    let s = Arc::new(server());
    let token = s.setup_token();
    let mut tasks = Vec::new();
    for i in 0..20 {
        let s = s.clone();
        let token = token.clone();
        tasks.push(tokio::spawn(async move {
            s.post(
                "/api/server/setup/owner",
                None,
                json!({ "token": token, "name": format!("Owner {i}"), "email": format!("o{i}@example.com"), "password": PASSWORD }),
            )
            .await
            .status
        }));
    }
    let mut ok = 0;
    for t in tasks {
        let st = t.await.unwrap();
        if st == StatusCode::OK {
            ok += 1;
        } else {
            assert!(matches!(st, StatusCode::CONFLICT | StatusCode::FORBIDDEN), "{st}");
        }
    }
    assert_eq!(ok, 1);
    let c = s.db();
    let owners: i64 = c.query_row("SELECT count(*) FROM user WHERE role = 'owner'", [], |r| r.get(0)).unwrap();
    let workspaces: i64 = c.query_row("SELECT count(*) FROM workspace", [], |r| r.get(0)).unwrap();
    let creds: i64 = c.query_row("SELECT count(*) FROM credential", [], |r| r.get(0)).unwrap();
    assert_eq!((owners, workspaces, creds), (1, 1, 1));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn setup_resumes_at_the_step_reached_and_closes_for_good() {
    let s = server();
    let owner = s.owner().await;
    // "Closing the browser" keeps the cookie, which lasts 30 days: the
    // server says Step 2.
    let st = s.get("/api/server/setup", Some(&owner)).await;
    assert_eq!(st.body["setup"]["step"], json!(2), "{:?}", st.body);
    // Signing in again on another browser resumes there too.
    let r = s.signin("asha@example.com", PASSWORD).await;
    assert_eq!(r.status, StatusCode::OK);
    let other = r.cookie().unwrap();
    assert_eq!(s.get("/api/server/setup", Some(&other)).await.body["setup"]["step"], json!(2));

    let r = s
        .post(
            "/api/server/setup/workspace",
            Some(&owner),
            json!({ "name": "Northwind", "timezone": "Europe/London", "working_days": "1,2,3,4,5" }),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{:?}", r.body);
    assert_eq!(s.get("/api/server/setup", Some(&owner)).await.body["setup"]["step"], json!(3));
    let r = s.post("/api/server/setup/email", Some(&owner), json!({ "skip": true })).await;
    assert_eq!(r.status, StatusCode::OK, "{:?}", r.body);
    let checks = s.get("/api/server/setup/checks", Some(&owner)).await;
    assert_eq!(checks.status, StatusCode::OK);
    let names: Vec<&str> =
        checks.body["checks"].as_array().unwrap().iter().map(|c| c["name"].as_str().unwrap()).collect();
    for n in ["Address", "HTTPS", "Proxy headers", "Local disk", "Backup folder", "First backup"] {
        assert!(names.contains(&n), "{n} in {names:?}");
    }
    assert!(checks.body["checklist"].as_array().unwrap().len() >= 5);
    let r = s.post("/api/server/setup/finish", Some(&owner), json!({})).await;
    assert_eq!(r.status, StatusCode::OK);
    // Closed for good.
    let r = s
        .post(
            "/api/server/setup/workspace",
            Some(&owner),
            json!({ "name": "X", "timezone": "UTC", "working_days": "1" }),
        )
        .await;
    assert_eq!(r.status, StatusCode::CONFLICT);
    let ws: String = s.db().query_row("SELECT name FROM workspace", [], |r| r.get(0)).unwrap();
    assert_eq!(ws, "Northwind");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn only_the_owner_runs_setup() {
    let s = server();
    let owner = s.owner().await;
    let admin = s.join(&owner, "ada@example.com", "admin", json!([])).await;
    let r = s
        .post(
            "/api/server/setup/workspace",
            Some(&admin),
            json!({ "name": "X", "timezone": "UTC", "working_days": "1" }),
        )
        .await;
    assert_eq!(r.status, StatusCode::FORBIDDEN);
}

#[test]
fn unattended_owner_creation_happens_once() {
    let dir = tempfile::tempdir().unwrap();
    let app = serve::open_app(dir.path(), ServerConfig::loopback(PORT), false).unwrap();
    let svc = app.service().unwrap();
    assert!(serve::create_owner_unattended(&svc, dir.path(), "ops@example.com", None, PASSWORD).unwrap());
    assert!(!serve::create_owner_unattended(&svc, dir.path(), "other@example.com", None, PASSWORD).unwrap());
    assert!(svc.store().read(store::owner_ready).unwrap());
    let st = svc.store().read(store::setup_state).unwrap();
    assert_eq!(st.step, 2, "the owner still finishes Steps 2 to 4 in the browser");
}

#[test]
fn a_server_needs_its_address_and_https() {
    let cfg = |url: Option<&str>, insecure: bool| {
        ServerConfig::from_input(&Input {
            public_url: url,
            bind: None,
            trusted_proxies: None,
            allow_insecure_http: insecure,
            backup_hour: None,
        })
    };
    assert!(cfg(None, false).is_err());
    assert!(cfg(Some("http://plan.example.com"), false).is_err());
    assert!(cfg(Some("http://plan.example.com"), true).is_ok());
    assert!(cfg(Some("http://127.0.0.1:8080"), false).is_ok());
    assert!(cfg(Some("https://plan.example.com"), false).is_ok());
}

#[test]
fn server_files_and_desktop_files_never_mix() {
    let dir = tempfile::tempdir().unwrap();
    teambrew_core::config::prepare_data_dir(dir.path()).unwrap();
    {
        let lock = teambrew_core::ops::DataLock::try_acquire(dir.path()).unwrap();
        let _ = teambrew_core::ops::upgrade::open_desktop(&lock).unwrap();
    }
    let err = serve::open_app(dir.path(), ServerConfig::loopback(PORT), false).err().unwrap().to_string();
    assert!(err.contains("desktop workspace"), "{err}");
    // And a server file is refused by the desktop opener.
    let s = server();
    drop(s.router);
    let path = s.dir.path().to_path_buf();
    drop(s.app);
    let lock = teambrew_core::ops::DataLock::try_acquire(&path).unwrap();
    assert!(teambrew_core::ops::upgrade::open_desktop(&lock).is_err());
}

#[test]
fn a_server_file_commits_with_synchronous_full() {
    let s = server();
    let svc = s.app.service().unwrap();
    assert_eq!(svc.store().synchronous().unwrap(), 2);
}

#[test]
fn an_older_desktop_file_is_refused_before_any_upgrade() {
    let dir = tempfile::tempdir().unwrap();
    let fixture = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/fixtures/schema1.db");
    teambrew_core::config::prepare_data_dir(dir.path()).unwrap();
    std::fs::copy(&fixture, dir.path().join("crewline.db")).unwrap();
    let err = serve::open_app(dir.path(), ServerConfig::loopback(PORT), false).err().unwrap().to_string();
    assert!(err.contains("desktop workspace"), "{err}");
    let c = rusqlite::Connection::open(dir.path().join("crewline.db")).unwrap();
    let v: i64 = c.query_row("PRAGMA user_version", [], |r| r.get(0)).unwrap();
    assert_eq!(v, 1, "the file was not migrated");
    let snaps = std::fs::read_dir(dir.path().join("snapshots")).unwrap().count();
    assert_eq!(snaps, 0, "no upgrade snapshot was taken");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_owner_claims_an_imported_workspace_and_skips_step_two() {
    use teambrew_core::service::setup::{SetupInput, setup};
    use teambrew_core::service::{Actor, Via};
    let s = server();
    // What the moves slice's import leaves (contract, docs/dev/SLICES.md):
    // the desktop's workspace, and its owner row without a sign-in.
    let svc = s.app.service().unwrap();
    let system = Actor { user_id: None, via: Via::Cli, agent: None };
    let made = svc
        .command(&system, None, |w| {
            setup(
                w,
                &SetupInput {
                    your_name: "Dana Desk".into(),
                    workspace_name: "Imported Co".into(),
                    timezone: Some("Europe/Paris".into()),
                },
            )
        })
        .unwrap();
    // Still in setup mode: the owner has no password yet.
    assert_eq!(s.get("/api/server/status", None).await.body["setup"]["required"], json!(true));
    let r = s
        .post(
            "/api/server/setup/owner",
            None,
            json!({ "token": s.setup_token(), "name": "Dana Desk", "email": "dana@example.com", "password": PASSWORD }),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{:?}", r.body);
    // The desktop owner's row became the server owner: one owner, the same id.
    assert_eq!(r.body["user_id"], json!(made.owner_id));
    let cookie = r.cookie().unwrap();
    let st = s.get("/api/server/setup", Some(&cookie)).await;
    assert_eq!(st.body["setup"]["step"], json!(3), "{:?}", st.body);
    assert_eq!(st.body["workspace"]["name"], json!("Imported Co"));
    let c = s.db();
    let owners: i64 = c.query_row("SELECT count(*) FROM user WHERE role = 'owner'", [], |r| r.get(0)).unwrap();
    let sign_in: bool =
        c.query_row("SELECT can_sign_in FROM user WHERE id = ?1", [&made.owner_id], |r| r.get(0)).unwrap();
    assert_eq!((owners, sign_in), (1, true));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_import_reads_no_body_before_the_token_is_checked() {
    use axum::body::{Body, Bytes};
    use axum::http::{Request, header};
    use std::sync::atomic::{AtomicBool, Ordering};
    let s = server();
    let read = Arc::new(AtomicBool::new(false));
    // A body that notes being read, and then fails.
    let upload = |token: &str, length: Option<u64>| {
        let flag = read.clone();
        let body = Body::from_stream(futures_util::stream::once(async move {
            flag.store(true, Ordering::SeqCst);
            Err::<Bytes, std::io::Error>(std::io::Error::other("the body was read"))
        }));
        let mut b = Request::builder()
            .method(Method::POST)
            .uri("/api/server/setup/import")
            .header(header::HOST, s.cfg.authority.clone())
            .header(header::ORIGIN, s.cfg.origin.clone())
            .header("x-setup-token", token);
        if let Some(n) = length {
            b = b.header(header::CONTENT_LENGTH, n);
        }
        b.body(body).unwrap()
    };
    let r = s.reply(upload("not-the-token-0000000000000000000000000", None), None).await;
    assert_eq!(r.status, StatusCode::FORBIDDEN, "{:?}", r.body);
    assert!(!read.load(Ordering::SeqCst), "the body was read before the token was checked");
    // Too large, by its own account: refused unread too.
    let r = s.reply(upload(&s.setup_token(), Some(600 << 20)), None).await;
    assert_eq!(r.status, StatusCode::PAYLOAD_TOO_LARGE, "{:?}", r.body);
    assert!(!read.load(Ordering::SeqCst));
    // With the token the upload is read, and a cut-off one leaves nothing.
    let r = s.reply(upload(&s.setup_token(), None), None).await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST, "{:?}", r.body);
    assert!(read.load(Ordering::SeqCst));
    let staged = || {
        std::fs::read_dir(s.dir.path())
            .unwrap()
            .flatten()
            .filter(|e| e.file_name().to_string_lossy().starts_with(".import-"))
            .count()
    };
    assert_eq!(staged(), 0);
    // A real upload larger than the 1 MB the other routes take reaches the
    // moves slice's import, which refuses it as no workspace file, and its
    // staged file is gone.
    let big = vec![7u8; 3 << 20];
    let req = Request::builder()
        .method(Method::POST)
        .uri("/api/server/setup/import")
        .header(header::HOST, s.cfg.authority.clone())
        .header(header::ORIGIN, s.cfg.origin.clone())
        .header("x-setup-token", s.setup_token())
        .header(header::CONTENT_LENGTH, big.len())
        .body(Body::from(big))
        .unwrap();
    let r = s.reply(req, None).await;
    assert_ne!(r.status, StatusCode::PAYLOAD_TOO_LARGE, "{:?}", r.body);
    assert!(r.error().contains("This is not a Teambrew workspace file"), "{:?}", r.body);
    assert_eq!(staged(), 0);
}
