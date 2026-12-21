//! Discovery, and the refusal to run anywhere but a server on public HTTPS
//! (plan 11.4, D9): what Claude's OAuth client reads before it signs in.

mod common;
mod oauth_support;

use std::sync::Arc;

use axum::http::{Method, StatusCode};
use oauth_support::{FakeGate, ISSUER, MCP, get, rig};
use teambrew_core::features::oauth::{self, FetchPolicy, NoLink, OAuthConfig, OAuthEngine, TokenRefusal};

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn protected_resource_metadata() {
    let r = rig().await;
    for path in ["/.well-known/oauth-protected-resource/mcp", "/.well-known/oauth-protected-resource"] {
        let m = get(&r.router, path, None).await;
        assert_eq!(m.status, StatusCode::OK, "{path}");
        assert!(m.header("content-type").unwrap().starts_with("application/json"));
        let v = m.json();
        // Equal to the connector URL exactly, and our server first (Claude
        // reads only the first entry).
        assert_eq!(v["resource"], MCP);
        assert_eq!(v["authorization_servers"][0], ISSUER);
        assert_eq!(v["authorization_servers"].as_array().unwrap().len(), 1);
        assert_eq!(v["bearer_methods_supported"], serde_json::json!(["header"]));
        assert_eq!(v["scopes_supported"], serde_json::json!(["read", "write"]));
    }
    // HEAD works too, for clients that probe.
    let head = oauth_support::send(
        &r.router,
        axum::http::Request::head("/.well-known/oauth-protected-resource/mcp").body(axum::body::Body::empty()).unwrap(),
    )
    .await;
    assert_eq!(head.status, StatusCode::OK);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn authorization_server_metadata() {
    let r = rig().await;
    let m = get(&r.router, "/.well-known/oauth-authorization-server", None).await;
    assert_eq!(m.status, StatusCode::OK);
    let v = m.json();
    assert_eq!(v["issuer"], ISSUER);
    assert_eq!(v["authorization_endpoint"], format!("{ISSUER}/oauth/authorize"));
    assert_eq!(v["token_endpoint"], format!("{ISSUER}/oauth/token"));
    assert_eq!(v["revocation_endpoint"], format!("{ISSUER}/oauth/revoke"));
    assert_eq!(v["code_challenge_methods_supported"], serde_json::json!(["S256"]));
    assert_eq!(v["response_types_supported"], serde_json::json!(["code"]));
    assert_eq!(v["grant_types_supported"], serde_json::json!(["authorization_code", "refresh_token"]));
    // Both are needed, or Claude falls back to dynamic registration.
    assert_eq!(v["client_id_metadata_document_supported"], true);
    assert!(v["token_endpoint_auth_methods_supported"].as_array().unwrap().iter().any(|x| x == "none"));
    // No dynamic client registration, no client_credentials, no implicit.
    assert!(v.get("registration_endpoint").is_none());
    assert!(!v.to_string().contains("client_credentials"));
    assert!(!v.to_string().contains("\"token\""));
    assert_eq!(v["authorization_response_iss_parameter_supported"], true);

    // The 401 that starts sign-in points at the resource metadata.
    let www = r.engine.www_authenticate(None);
    assert!(www.starts_with("Bearer "), "{www}");
    assert!(www.contains(&format!("resource_metadata=\"{ISSUER}/.well-known/oauth-protected-resource/mcp\"")), "{www}");
    let bad = r.engine.www_authenticate(Some(&TokenRefusal::Expired));
    assert!(bad.contains("error=\"invalid_token\""), "{bad}");
    let step_up = r.engine.insufficient_scope();
    assert!(step_up.contains("error=\"insufficient_scope\"") && step_up.contains("scope=\"read write\""), "{step_up}");
}

#[test]
fn the_engine_runs_only_on_public_https() {
    for bad in [
        "http://plan.example.com",
        "http://203.0.113.10:47100",
        "https://192.168.1.20:47100",
        "https://10.0.0.5",
        "https://100.64.1.1",
        "https://[fd00::5]",
        "https://127.0.0.1:8443",
        "https://localhost:8443",
        "https://crewbox.local",
        "https://crewbox",
        "https://plan.example.com/teambrew",
        "ftp://plan.example.com",
    ] {
        let e = OAuthConfig::new(bad).unwrap_err().to_string();
        assert!(e.contains("personal tokens"), "{bad}: {e}");
    }
    let ok = OAuthConfig::new("https://plan.example.com").unwrap();
    assert_eq!(ok.mcp_url, MCP);

    // A config built by hand cannot slip a LAN or plain-http address past
    // the engine either.
    let ws = common::workspace();
    let svc = Arc::new(teambrew_core::service::Service::new(ws.svc.store_arc()));
    for (issuer, mcp) in [
        ("http://plan.example.com", "http://plan.example.com/mcp"),
        ("https://192.168.1.20:47100", "https://192.168.1.20:47100/mcp"),
        ("https://plan.example.com", "https://elsewhere.example.com/mcp"),
    ] {
        let mut cfg = ok.clone();
        cfg.issuer = issuer.into();
        cfg.mcp_url = mcp.into();
        let made = OAuthEngine::new(
            cfg,
            oauth::fixed_service(svc.clone()),
            Arc::new(FakeGate),
            Arc::new(NoLink),
            FetchPolicy::strict(),
        );
        assert!(made.is_err(), "{issuer} {mcp}");
    }
}

#[test]
fn open_paths_are_exactly_the_engines() {
    for (m, p) in [
        (Method::GET, "/.well-known/oauth-protected-resource/mcp"),
        (Method::GET, "/.well-known/oauth-authorization-server"),
        (Method::GET, "/oauth/authorize"),
        (Method::GET, "/oauth/consent"),
        (Method::POST, "/oauth/consent"),
        (Method::POST, "/oauth/token"),
        (Method::POST, "/oauth/revoke"),
    ] {
        assert!(oauth::is_open_on_server(&m, p), "{m} {p}");
    }
    for (m, p) in [
        (Method::POST, "/mcp"),
        (Method::GET, "/oauth/token"),
        (Method::DELETE, "/oauth/consent"),
        (Method::GET, "/api/projects"),
        (Method::GET, "/.well-known/oauth-protected-resource/other"),
    ] {
        assert!(!oauth::is_open_on_server(&m, p), "{m} {p}");
    }
}
