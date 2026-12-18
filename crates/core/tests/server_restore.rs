//! Backups and restores on a team server (plan, 9.6, D17 and D19): the
//! archive carries the secrets file; every restore raises the epoch above
//! the backup's, the replaced database's and `--epoch-above`; sessions come
//! back unless everyone is signed out; the admin page warns.

mod server_util;

use std::path::Path;

use axum::http::StatusCode;
use crewline_core::features::server::config::ServerConfig;
use crewline_core::features::server::{restore, serve, store};
use crewline_core::ops::restore::Source;
use crewline_core::ops::{DataLock, backup};
use serde_json::json;
use server_util::*;

fn epoch(dir: &Path) -> i64 {
    let c = rusqlite::Connection::open(dir.join("crewline.db")).unwrap();
    c.query_row("SELECT epoch_counter FROM instance", [], |r| r.get(0)).unwrap()
}

/// Restores `archive` into the stopped server at `dir`, as `crewline restore` does.
fn restore_into(dir: &Path, archive: &Path, above: Option<i64>, sign_out: bool) -> store::Epoch {
    let lock = DataLock::try_acquire(dir).unwrap();
    let planned = restore::plan(dir, Source::File(archive.to_path_buf()), above).unwrap();
    let r = restore::commit(&lock, planned, sign_out).unwrap();
    r.epoch
}

fn reopen(dir: &Path) -> Srv {
    let app = serve::open_app(dir, ServerConfig::loopback(PORT), false).unwrap();
    let router = serve::router(app.clone());
    // Keep the folder: hand it back without deleting it.
    Srv {
        dir: tempfile::TempDir::new_in(dir.parent().unwrap()).unwrap(),
        app,
        router,
        cfg: ServerConfig::loopback(PORT),
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn restores_raise_the_epoch_and_keep_or_end_sessions() {
    let root = tempfile::tempdir().unwrap();
    let dir = root.path().join("data");
    std::fs::create_dir_all(&dir).unwrap();
    let app = serve::open_app(&dir, ServerConfig::loopback(PORT), false).unwrap();
    serve::setup_token(&dir, false).unwrap();
    let s = Srv {
        dir: tempfile::TempDir::new_in(root.path()).unwrap(),
        router: serve::router(app.clone()),
        app,
        cfg: ServerConfig::loopback(PORT),
    };
    // The helper's setup token lives in the real data folder.
    let token = serve::read_setup_token(&dir).unwrap();
    let r = s
        .post(
            "/api/server/setup/owner",
            None,
            json!({ "token": token, "name": "Asha", "email": "asha@example.com", "password": PASSWORD }),
        )
        .await;
    let owner = r.cookie().unwrap();
    s.project(&owner, "WEB").await;
    assert_eq!(epoch(&dir), 1);

    // The backup: database, manifest and secrets file.
    let b1 = backup::backup(&dir, None).unwrap();
    let names: Vec<String> = tar::Archive::new(std::fs::File::open(&b1.path).unwrap())
        .entries()
        .unwrap()
        .map(|e| e.unwrap().path().unwrap().to_string_lossy().to_string())
        .collect();
    assert!(names.contains(&"secrets.json".to_string()), "{names:?}");
    let secrets_before = std::fs::read(dir.join("secrets.json")).unwrap();

    // A newer change, then the server stops.
    s.project(&owner, "OPS").await;
    drop(s);
    std::fs::write(
        dir.join("secrets.json"),
        b"{\"version\":1,\"two_factor_key\":\"AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA=\"}",
    )
    .unwrap();

    // Restore the backup: the epoch goes above both (1 and 1), sessions stay.
    let e = restore_into(&dir, &b1.path, None, false);
    assert_eq!(e.counter, 2);
    assert_eq!(std::fs::read(dir.join("secrets.json")).unwrap(), secrets_before);
    let s = reopen(&dir);
    assert_eq!(epoch(&dir), 2);
    let st = s.get("/api/server/status", None).await;
    assert_eq!(st.body["epoch"]["counter"], json!(2));
    assert_eq!(st.body["epoch"]["nonce"], json!(e.nonce));
    // D19: the browser session from before the backup still works.
    let projects = s.get("/api/projects", Some(&owner)).await;
    assert_eq!(projects.status, StatusCode::OK);
    let keys: Vec<&str> = projects.body.as_array().unwrap().iter().map(|p| p["key"].as_str().unwrap()).collect();
    assert_eq!(keys, vec!["WEB"], "changes after the backup are gone");
    // The admin page warns, naming the backup time.
    let ov = s.get("/api/admin/overview", Some(&owner)).await;
    assert_eq!(ov.body["restore_notice"]["backup_time"], json!(b1.manifest.created_at));
    // Everyone's window says so too (plan, 9.6), until an admin reviews it.
    assert_eq!(s.me(&owner).await["restored_from"], json!(b1.manifest.created_at));
    let r = s.post("/api/admin/restore-notice/dismiss", Some(&owner), json!({})).await;
    assert_eq!(r.status, StatusCode::OK);
    assert!(s.get("/api/admin/overview", Some(&owner)).await.body["restore_notice"].is_null());
    assert!(s.me(&owner).await["restored_from"].is_null());
    drop(s);

    // Restoring the older backup again still raises the epoch, above
    // --epoch-above too, and --sign-out-everyone ends every session.
    let e = restore_into(&dir, &b1.path, Some(10), true);
    assert_eq!(e.counter, 11);
    let s = reopen(&dir);
    assert_eq!(epoch(&dir), 11);
    drop(s);

    // Two restores before the server starts again (the wrong backup, then
    // the right one): the second still goes above the first's epoch, which
    // was waiting for the next start, never back down to the backup's.
    let first = restore_into(&dir, &b1.path, None, false);
    assert_eq!(first.counter, 12);
    assert_eq!(epoch(&dir), 1, "the file on disk is the backup until the next start");
    let lock = DataLock::try_acquire(&dir).unwrap();
    let planned = restore::plan(&dir, Source::File(b1.path.clone()), None).unwrap();
    assert!(
        planned.summary().contains("The epoch goes up to 13 (the backup's was 1, this server's 12)"),
        "{}",
        planned.summary()
    );
    let second = restore::commit(&lock, planned, true).unwrap().epoch;
    drop(lock);
    assert_eq!(second.counter, 13);
    let s = reopen(&dir);
    assert_eq!(epoch(&dir), 13);
    assert_eq!(s.get("/api/projects", Some(&owner)).await.status, StatusCode::UNAUTHORIZED);
    let sessions: i64 = s.db_at(&dir).query_row("SELECT count(*) FROM session", [], |r| r.get(0)).unwrap();
    assert_eq!(sessions, 0);
    // People still sign in with their passwords.
    assert_eq!(s.signin("asha@example.com", PASSWORD).await.status, StatusCode::OK);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn sign_everyone_out_now() {
    let s = server();
    let owner = s.owner().await;
    let ben = s.join(&owner, "ben@example.com", "member", json!([])).await;
    let r = s.post("/api/admin/sessions/sign-out-everyone", Some(&owner), json!({})).await;
    assert_eq!(r.status, StatusCode::OK);
    assert_eq!(r.body["ended"], json!(2));
    assert_eq!(s.get("/api/state", Some(&ben)).await.status, StatusCode::UNAUTHORIZED);
    assert_eq!(s.get("/api/state", Some(&owner)).await.status, StatusCode::UNAUTHORIZED);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_backup_banner_and_backup_now() {
    let s = server();
    let owner = s.owner().await;
    // Step 1 takes the first backup in the background; wait for it.
    for _ in 0..50 {
        if crewline_core::features::server::backups::last_backup_time(s.dir.path()).is_some() {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }
    let ov = s.get("/api/admin/overview", Some(&owner)).await;
    assert_eq!(ov.body["backups"]["banner"], json!(false), "{:?}", ov.body);
    // Two days without a backup: the banner shows.
    for e in std::fs::read_dir(s.dir.path().join("backups")).unwrap().flatten() {
        std::fs::remove_file(e.path()).unwrap();
    }
    let old = s.dir.path().join("backups/crewline-backup-20000101T000000000Z.tar");
    std::fs::write(&old, b"x").unwrap();
    assert_eq!(s.get("/api/admin/overview", Some(&owner)).await.body["backups"]["banner"], json!(true));
    let r = s.post("/api/admin/backups/run", Some(&owner), json!({})).await;
    assert_eq!(r.status, StatusCode::OK, "{:?}", r.body);
    assert_eq!(s.get("/api/admin/overview", Some(&owner)).await.body["backups"]["banner"], json!(false));
}

trait DbAt {
    fn db_at(&self, dir: &Path) -> rusqlite::Connection;
}

impl DbAt for Srv {
    fn db_at(&self, dir: &Path) -> rusqlite::Connection {
        rusqlite::Connection::open(dir.join("crewline.db")).unwrap()
    }
}

/// `crewline restore --revoke-tokens` (D19): the tokens and calendar links
/// the backup brings back end when the server starts, in one logged
/// command; sessions and passwords stay.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_restore_can_revoke_every_api_token_and_calendar_link() {
    let root = tempfile::tempdir().unwrap();
    let dir = root.path().join("data");
    std::fs::create_dir_all(&dir).unwrap();
    let app = serve::open_app(&dir, ServerConfig::loopback(PORT), false).unwrap();
    serve::setup_token(&dir, false).unwrap();
    let s = Srv {
        dir: tempfile::TempDir::new_in(root.path()).unwrap(),
        router: serve::router(app.clone()),
        app,
        cfg: ServerConfig::loopback(PORT),
    };
    let token = serve::read_setup_token(&dir).unwrap();
    let r = s
        .post(
            "/api/server/setup/owner",
            None,
            json!({ "token": token, "name": "Asha", "email": "asha@example.com", "password": PASSWORD }),
        )
        .await;
    let owner = r.cookie().unwrap();
    s.project(&owner, "WEB").await;
    let t = s
        .post("/api/ai/tokens", Some(&owner), json!({ "name": "Claude", "access": "read_write", "channel": "http" }))
        .await;
    assert_eq!(t.status, StatusCode::OK, "{:?}", t.body);
    let secret = t.body["secret"].as_str().unwrap().to_string();
    let f = s.post("/api/calendar/feeds", Some(&owner), json!({})).await;
    assert_eq!(f.status, StatusCode::OK, "{:?}", f.body);
    let bearer = Opts { headers: vec![("authorization".into(), format!("Bearer {secret}"))], ..Default::default() };
    assert_eq!(s.send(axum::http::Method::GET, "/api/projects", None, &bearer).await.status, StatusCode::OK);
    let b1 = backup::backup(&dir, None).unwrap();
    drop(s);

    let lock = DataLock::try_acquire(&dir).unwrap();
    let planned = restore::plan(&dir, Source::File(b1.path.clone()), None).unwrap();
    restore::commit_with(&lock, planned, false, true).unwrap();
    drop(lock);
    let s = reopen(&dir);
    assert_eq!(s.send(axum::http::Method::GET, "/api/projects", None, &bearer).await.status, StatusCode::UNAUTHORIZED);
    let c = s.db_at(&dir);
    let live: (i64, i64) = c
        .query_row(
            "SELECT (SELECT count(*) FROM api_token WHERE revoked_at IS NULL),
                    (SELECT count(*) FROM feed_token WHERE revoked_at IS NULL)",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .unwrap();
    assert_eq!(live, (0, 0));
    // The session from before the backup still works: only tokens and links end.
    assert_eq!(s.get("/api/projects", Some(&owner)).await.status, StatusCode::OK);
}
