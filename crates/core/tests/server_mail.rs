//! Email (plan, 9.3 step 3 and section 8): settings with the password kept
//! in the secrets file, a test send, invites by email, and the "email not
//! configured" state. Real delivery is not tested here: a tiny SMTP sink
//! on 127.0.0.1 stands in for the provider.

mod server_util;

use std::io::{BufRead, BufReader, Write};
use std::net::TcpListener;
use std::sync::{Arc, Mutex};

use axum::http::{Method, StatusCode};
use serde_json::json;
use server_util::*;

/// A minimal SMTP server that accepts every message and keeps its DATA.
fn sink() -> (u16, Arc<Mutex<Vec<String>>>) {
    // A port from the server slice's test range (docs/dev/SLICES.md).
    let l = (47105..=47109)
        .find_map(|p| TcpListener::bind(("127.0.0.1", p)).ok())
        .expect("a free port in 47105 to 47109 for the SMTP sink");
    let port = l.local_addr().unwrap().port();
    let got = Arc::new(Mutex::new(Vec::new()));
    let g = got.clone();
    std::thread::spawn(move || {
        for conn in l.incoming() {
            let Ok(mut c) = conn else { continue };
            let g = g.clone();
            std::thread::spawn(move || {
                let mut r = BufReader::new(c.try_clone().unwrap());
                let _ = c.write_all(b"220 sink ESMTP\r\n");
                let mut line = String::new();
                loop {
                    line.clear();
                    if r.read_line(&mut line).unwrap_or(0) == 0 {
                        break;
                    }
                    let cmd = line.trim_end().to_ascii_uppercase();
                    let reply: &[u8] = if cmd.starts_with("EHLO") {
                        b"250-sink\r\n250 8BITMIME\r\n"
                    } else if cmd.starts_with("HELO")
                        || cmd.starts_with("MAIL")
                        || cmd.starts_with("RCPT")
                        || cmd.starts_with("RSET")
                        || cmd.starts_with("NOOP")
                    {
                        b"250 OK\r\n"
                    } else if cmd == "DATA" {
                        let _ = c.write_all(b"354 go ahead\r\n");
                        let mut msg = String::new();
                        loop {
                            let mut l2 = String::new();
                            if r.read_line(&mut l2).unwrap_or(0) == 0 || l2.trim_end() == "." {
                                break;
                            }
                            msg.push_str(&l2);
                        }
                        g.lock().unwrap().push(msg);
                        b"250 queued\r\n"
                    } else if cmd == "QUIT" {
                        let _ = c.write_all(b"221 bye\r\n");
                        break;
                    } else {
                        b"502 no\r\n"
                    };
                    let _ = c.write_all(reply);
                }
            });
        }
    });
    (port, got)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn email_settings_test_send_and_invites_by_email() {
    let s = server();
    let owner = s.owner().await;
    let ov = s.get("/api/admin/overview", Some(&owner)).await;
    assert_eq!(ov.body["email_configured"], json!(false));
    // Without email, an invite still works as a link, and says why it wasn't sent.
    let r = s
        .post(
            "/api/admin/invites",
            Some(&owner),
            json!({ "role": "member", "email": "ben@example.com", "send_email": true }),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK);
    assert_eq!(r.body["emailed"], json!(false));
    assert!(r.body["email_error"].as_str().unwrap().contains("not configured"));
    assert!(r.body["link"].as_str().unwrap().contains("/signin#invite="));

    let (port, got) = sink();
    let settings = json!({
        "host": "127.0.0.1", "port": port, "security": "none", "username": "mailer",
        "password": "smtp-pass-123", "from_address": "plan@example.com", "from_name": "Crewline",
    });
    let r = s.call(Method::PUT, "/api/admin/email", Some(&owner), Some(settings.clone())).await;
    assert_eq!(r.status, StatusCode::OK, "{:?}", r.body);
    let e = s.get("/api/admin/email", Some(&owner)).await;
    assert_eq!(e.body["configured"], json!(true));
    assert_eq!(e.body["password_set"], json!(true));
    assert!(!e.body.to_string().contains("smtp-pass-123"));
    // The password is in the secrets file, never the database or the log.
    assert!(std::fs::read_to_string(s.dir.path().join("secrets.json")).unwrap().contains("smtp-pass-123"));
    let db_has: i64 = s
        .db()
        .query_row(
            "SELECT (SELECT count(*) FROM server_setting WHERE value LIKE '%smtp-pass-123%')
                  + (SELECT count(*) FROM activity_event WHERE changes LIKE '%smtp-pass-123%')",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(db_has, 0);

    // Changing only who the email is from keeps the saved password...
    let mut same = settings.clone();
    same["from_name"] = json!("Plans");
    same.as_object_mut().unwrap().remove("password");
    let r = s.call(Method::PUT, "/api/admin/email", Some(&owner), Some(same.clone())).await;
    assert_eq!(r.status, StatusCode::OK, "{:?}", r.body);
    assert_eq!(s.get("/api/admin/email", Some(&owner)).await.body["password_set"], json!(true));
    // ...but pointing it at another server (or port, security or username)
    // removes it, so no admin can have it sent somewhere of their own.
    for (field, value) in [("host", json!("localhost")), ("port", json!(port + 1)), ("username", json!("other"))] {
        let r = s.call(Method::PUT, "/api/admin/email", Some(&owner), Some(settings.clone())).await;
        assert_eq!(r.status, StatusCode::OK, "{:?}", r.body);
        let mut moved = same.clone();
        moved[field] = value;
        let r = s.call(Method::PUT, "/api/admin/email", Some(&owner), Some(moved)).await;
        assert_eq!(r.status, StatusCode::OK, "{:?}", r.body);
        assert_eq!(s.get("/api/admin/email", Some(&owner)).await.body["password_set"], json!(false), "{field}");
        assert!(!std::fs::read_to_string(s.dir.path().join("secrets.json")).unwrap().contains("smtp-pass-123"));
    }

    // The sink has no AUTH, so drop the username to send.
    let r = s
        .call(
            Method::PUT,
            "/api/admin/email",
            Some(&owner),
            Some(json!({ "host": "127.0.0.1", "port": port, "security": "none", "from_address": "plan@example.com" })),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK);
    let r = s.post("/api/admin/email/test", Some(&owner), json!({ "to": "asha@example.com" })).await;
    assert_eq!(r.status, StatusCode::OK, "{:?}", r.body);
    assert!(got.lock().unwrap().iter().any(|m| m.contains("Subject: Crewline test email")));

    let r = s
        .post(
            "/api/admin/invites",
            Some(&owner),
            json!({ "role": "member", "email": "cy@example.com", "send_email": true }),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK);
    assert_eq!(r.body["emailed"], json!(true), "{:?}", r.body);
    let link = r.body["link"].as_str().unwrap().to_string();
    let mails = got.lock().unwrap().clone();
    let invite = mails.iter().find(|m| m.contains("invited")).expect("an invite email");
    let token = link.split("#invite=").nth(1).unwrap();
    // Long lines may be folded by the encoder; the token is there whole.
    assert!(invite.replace("=\r\n", "").replace("=3D", "=").contains(token), "{invite}");
    let list = s.get("/api/admin/invites", Some(&owner)).await;
    let row = list.body.as_array().unwrap().iter().find(|i| i["email"] == json!("cy@example.com")).unwrap().clone();
    assert!(row["emailed_at"].is_string());
    assert_eq!(row["status"], json!("open"));

    // A server that can't be reached: the test send says so.
    let r = s
        .call(
            Method::PUT,
            "/api/admin/email",
            Some(&owner),
            Some(json!({ "host": "127.0.0.1", "port": 1, "security": "none", "from_address": "plan@example.com" })),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK);
    let r = s.post("/api/admin/email/test", Some(&owner), json!({ "to": "asha@example.com" })).await;
    assert_eq!(r.status, StatusCode::BAD_GATEWAY);
    // Clearing brings back "not configured".
    let r = s.call(Method::PUT, "/api/admin/email", Some(&owner), Some(json!({ "clear": true }))).await;
    assert_eq!(r.status, StatusCode::OK);
    assert_eq!(s.get("/api/admin/overview", Some(&owner)).await.body["email_configured"], json!(false));
}
