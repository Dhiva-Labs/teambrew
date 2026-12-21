//! The OAuth flow end to end, through the engine's router, with a fake
//! client host serving the client's metadata document over TLS on
//! 127.0.0.1 (oauth_support), and a fake sign-in gate.
//!
//! Covered: sign-in before any fetch, consent, PKCE, single-use codes,
//! redirect URI matching, resource indicators, scopes, refresh rotation and
//! reuse detection, revocation, per-member grants, and the log (grants and
//! revocations logged as api_token events, never a secret).

mod common;
mod oauth_support;

use axum::http::StatusCode;
use oauth_support::*;
use serde_json::Value;
use teambrew_core::features::oauth::{self, ApiTokenLink, TokenRefusal, list_grants};
use teambrew_core::service::project::{self, NewProject};
use teambrew_core::service::{Actor, Via};

fn s(v: &Value, k: &str) -> String {
    v[k].as_str().unwrap_or_else(|| panic!("no {k} in {v}")).to_string()
}

fn web(r: &Rig) -> (String, String) {
    (r.host.url("/claude.json"), r.host.url("/api/mcp/auth_callback"))
}

fn admin(r: &Rig) -> Actor {
    Actor { user_id: Some(r.owner.clone()), via: Via::Web, agent: None }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_member_connects_claude_and_its_changes_are_theirs() {
    let r = rig().await;
    let bea = add_member(&r.svc, &admin(&r), "Bea Lund");
    let (client, redirect) = web(&r);
    let (verifier, challenge) = pkce();
    let req = AuthRequest::new(&client, &redirect, &challenge);

    // Arriving from claude.ai without the session cookie: a hand-over page
    // of our own, and nothing fetched yet.
    let first = get(&r.router, &req.authorize_path(), None).await;
    assert_eq!(first.status, StatusCode::OK);
    assert_eq!(first.header("refresh").unwrap(), format!("0;url={}", req.consent_path()));
    assert_eq!(first.header("x-frame-options").as_deref(), Some("DENY"));
    // Signed out on our own page: to sign-in, coming back to the consent page.
    let out = get(&r.router, &req.consent_path(), None).await;
    assert_eq!(out.status, StatusCode::SEE_OTHER);
    assert_eq!(out.location(), format!("/signin?next={}", pct(&req.consent_path())));
    // A password without the second factor is not signed in.
    let half = get(&r.router, &req.consent_path(), Some("sid=2fa")).await;
    assert_eq!(half.status, StatusCode::SEE_OTHER);
    assert!(half.location().starts_with("/signin?next="));
    assert_eq!(r.host.request_count(), 0, "a signed-out visitor never makes the server fetch anything");

    // Signed in: the consent page, after one fetch of the client's document.
    let page = get(&r.router, &req.authorize_path(), Some(&format!("sid={bea}"))).await;
    assert_eq!(page.status, StatusCode::OK, "{}", page.body);
    assert_eq!(r.host.hits("/claude.json"), 1);
    assert!(
        page.body.contains("Signed in as <b>Bea Lund</b> on <b>plan.example.com</b> (Northwind Studio)"),
        "{}",
        page.body
    );
    assert!(page.body.contains("<b>Claude</b> from <b>cimd.test</b>"), "{}", page.body);
    assert!(page.body.contains("name=\"write\" value=\"yes\" checked"));
    let csp = page.header("content-security-policy").unwrap();
    assert!(csp.contains(&format!("form-action 'self' https://cimd.test:{}", r.host.addr.port())), "{csp}");
    assert!(csp.contains("frame-ancestors 'none'"));
    assert_eq!(page.header("cache-control").as_deref(), Some("no-store"));
    let id = request_id(&page.body);

    // The answer must come from our own page. The page's referrer policy
    // is same-origin, not no-referrer: under no-referrer a browser sends
    // `Origin: null` even to the page's own origin, and every answer was
    // refused. Under same-origin it sends this server's origin
    // (answer_consent sends that). A null Origin passes only with
    // `Sec-Fetch-Site: same-origin`; from anywhere else it is refused.
    assert_eq!(page.header("referrer-policy").as_deref(), Some("same-origin"));
    assert!(page.body.contains("<meta name=\"referrer\" content=\"same-origin\">"));
    assert!(!page.body.contains("no-referrer"));
    let cookie = format!("sid={bea}");
    for (origin, site) in [
        (None, None),
        (Some("https://evil.example"), None),
        (Some("https://cimd.test"), None),
        (Some("https://evil.example"), Some("same-origin")),
        (Some("null"), None),
        (Some("null"), Some("cross-site")),
        (Some("null"), Some("same-site")),
        (Some("null"), Some("none")),
        (None, Some("cross-site")),
    ] {
        let mut extra = vec![("cookie", cookie.as_str())];
        if let Some(o) = origin {
            extra.push(("origin", o));
        }
        if let Some(s) = site {
            extra.push(("sec-fetch-site", s));
        }
        let x = post_form(
            &r.router,
            "/oauth/consent",
            &[("request", &id), ("decision", "allow"), ("write", "yes")],
            &extra,
        )
        .await;
        assert_eq!(x.status, StatusCode::FORBIDDEN, "{origin:?} {site:?}");
    }
    // Another member cannot answer Bea's page, and trying does not use it up.
    let x = answer_consent(&r, &r.owner, &id, "allow", true).await;
    assert_eq!(x.status, StatusCode::BAD_REQUEST);
    let back = answer_consent(&r, &bea, &id, "allow", true).await;
    assert_eq!(back.status, StatusCode::SEE_OTHER, "{}", back.body);
    let loc = back.location();
    assert!(loc.starts_with(&format!("{redirect}?code=crwc_")), "{loc}");
    let q = query_of(&loc);
    assert_eq!(q["state"], "st-123");
    assert_eq!(q["iss"], ISSUER);
    // The page is single-use.
    assert_eq!(answer_consent(&r, &bea, &id, "allow", true).await.status, StatusCode::BAD_REQUEST);

    let t = redeem(&r, &q["code"], &client, &redirect, &verifier).await;
    assert_eq!(t.status, StatusCode::OK, "{}", t.body);
    assert_eq!(t.header("cache-control").as_deref(), Some("no-store"));
    let v = t.json();
    assert_eq!(v["token_type"], "Bearer");
    assert_eq!(v["expires_in"], 3600);
    assert_eq!(v["scope"], "read write");
    let access = s(&v, "access_token");
    assert!(access.starts_with("crwo_") && s(&v, "refresh_token").starts_with("crwr_"));
    assert!(oauth::is_access_token(&access));

    let g = check(&r, &access).unwrap();
    assert_eq!(g.user_id, bea);
    assert_eq!(g.user_name, "Bea Lund");
    assert_eq!(g.name, "Claude (cimd.test)");
    assert!(g.can_write());
    assert_eq!(g.client_id, client);
    // Audience-bound: the same token at another server's /mcp is refused.
    let elsewhere =
        r.svc.store().read(|c| r.engine.verify_access_token(c, &access, "https://other.example.com/mcp")).unwrap();
    assert_eq!(elsewhere.unwrap_err(), TokenRefusal::WrongResource);
    assert_eq!(check(&r, "crwo_nope").unwrap_err(), TokenRefusal::Unknown);
    assert_eq!(
        check(&r, &s(&v, "refresh_token")).unwrap_err(),
        TokenRefusal::Unknown,
        "a refresh token is no access token"
    );

    // Claude's changes are logged under Bea's name, marked as AI.
    let actor = g.actor(Via::Mcp);
    r.svc
        .command(&actor, None, |w| {
            project::create(
                w,
                &NewProject {
                    key: "AI".into(),
                    name: "Made by Claude".into(),
                    colour: None,
                    description: None,
                    status: None,
                },
            )
        })
        .unwrap();
    let (who, via, agent): (String, String, String) = r
        .svc
        .store()
        .read(|c| {
            Ok(c.query_row(
                "SELECT actor_id, via, agent FROM activity_event WHERE entity_type = 'project' ORDER BY seq DESC LIMIT 1",
                [],
                |x| Ok((x.get(0)?, x.get(1)?, x.get(2)?)),
            )?)
        })
        .unwrap();
    assert_eq!((who.as_str(), via.as_str(), agent.as_str()), (bea.as_str(), "mcp", "Claude (cimd.test)"));

    // The grant is logged once, as an api_token event, by Bea.
    let ev = token_events(&r);
    assert_eq!(ev.len(), 1);
    let (who, entity, action, changes) = &ev[0];
    assert_eq!((who.as_deref(), action.as_str()), (Some(bea.as_str()), "created"));
    assert_eq!(entity, &g.grant_id);
    let field = |f: &str| changes.as_array().unwrap().iter().find(|c| c["field"] == f).map(|c| c["new"].clone());
    assert_eq!(field("user_id").unwrap(), bea.as_str());
    assert_eq!(field("access").unwrap(), "read_write");
    assert_eq!(field("channel").unwrap(), "http");
    assert_eq!(field("source").unwrap(), "oauth");
    assert_eq!(field("resource").unwrap(), MCP);
    assert_eq!(field("api_token_id").unwrap(), g.grant_id.as_str());
    // The ApiToken link was told, with the right shape.
    let made = r.link.made.lock().unwrap().clone();
    assert_eq!(made.len(), 1);
    assert_eq!((made[0].channel, made[0].source, made[0].access.as_str()), ("http", "oauth", "read_write"));
    assert_eq!(made[0].resource, MCP);
    assert_eq!(g.api_token_id.as_deref(), Some(g.grant_id.as_str()));

    let grants = r.svc.store().read(|c| list_grants(c, Some(&bea))).unwrap();
    assert_eq!(grants.len(), 1);
    assert_eq!(grants[0].client_host, "cimd.test");
    assert!(r.svc.store().read(|c| list_grants(c, Some(&r.owner))).unwrap().is_empty());

    // A second connection reads the document from the cache.
    connect(&r, &bea, true).await;
    assert_eq!(r.host.hits("/claude.json"), 1);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_native_client_uses_loopback_on_any_port() {
    let r = rig().await;
    let client = r.host.url("/code.json");
    let (verifier, challenge) = pkce();
    for redirect in ["http://127.0.0.1:53682/callback", "http://localhost:3118/callback"] {
        let req = AuthRequest::new(&client, redirect, &challenge);
        let page = get(&r.router, &req.consent_path(), Some(&format!("sid={}", r.owner))).await;
        assert_eq!(page.status, StatusCode::OK, "{}", page.body);
        assert!(page.body.contains("a program on this computer"), "{}", page.body);
    }
    let redirect = "http://127.0.0.1:53682/callback";
    let req = AuthRequest::new(&client, redirect, &challenge);
    let code = get_code(&r, &r.owner, &req, true).await;
    let t = redeem(&r, &code, &client, redirect, &verifier).await;
    assert_eq!(t.status, StatusCode::OK, "{}", t.body);
    assert_eq!(check(&r, &s(&t.json(), "access_token")).unwrap().name, "Claude Code (cimd.test)");

    // Loopback matches on the port only: path, query, host and scheme exactly.
    for bad in [
        "http://127.0.0.1:53682/callback2",
        "http://127.0.0.1:53682/callback?x=1",
        "http://127.0.0.2:53682/callback",
        "https://127.0.0.1:53682/callback",
        "http://[::1]:53682/callback",
    ] {
        let req = AuthRequest::new(&client, bad, &challenge);
        let x = get(&r.router, &req.consent_path(), Some(&format!("sid={}", r.owner))).await;
        assert_eq!(x.status, StatusCode::BAD_REQUEST, "{bad}");
        assert!(x.header("location").is_none(), "{bad}: never sent to a redirect that is not the client's");
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn pkce_s256_is_required_and_checked() {
    let r = rig().await;
    let (client, redirect) = web(&r);
    let (verifier, challenge) = pkce();
    let sid = format!("sid={}", r.owner);

    let mut cases: Vec<(AuthRequest, &str)> = Vec::new();
    let mut none = AuthRequest::new(&client, &redirect, &challenge);
    none.challenge = None;
    none.method = None;
    cases.push((none, "invalid_request"));
    let mut plain = AuthRequest::new(&client, &redirect, &verifier);
    plain.method = Some("plain".into());
    cases.push((plain, "invalid_request"));
    let mut no_method = AuthRequest::new(&client, &redirect, &challenge);
    no_method.method = None;
    cases.push((no_method, "invalid_request"));
    cases.push((AuthRequest::new(&client, &redirect, "short"), "invalid_request"));
    let mut implicit = AuthRequest::new(&client, &redirect, &challenge);
    implicit.response_type = "token".into();
    cases.push((implicit, "unsupported_response_type"));
    for (req, want) in cases {
        let x = get(&r.router, &req.consent_path(), Some(&sid)).await;
        assert_eq!(x.status, StatusCode::SEE_OTHER, "{}", x.body);
        let loc = x.location();
        assert!(loc.starts_with(&redirect), "{loc}");
        let q = query_of(&loc);
        assert_eq!(q["error"], want, "{loc}");
        assert_eq!(q["state"], "st-123");
        assert_eq!(q["iss"], ISSUER);
        assert!(!q.contains_key("code"));
    }

    // A wrong verifier burns the code: the right one afterwards gets nothing.
    let req = AuthRequest::new(&client, &redirect, &challenge);
    let code = get_code(&r, &r.owner, &req, true).await;
    let (other_verifier, _) = pkce();
    let bad = redeem(&r, &code, &client, &redirect, &other_verifier).await;
    assert_eq!(bad.status, StatusCode::BAD_REQUEST);
    assert_eq!(bad.json()["error"], "invalid_grant");
    let late = redeem(&r, &code, &client, &redirect, &verifier).await;
    assert_eq!(late.json()["error"], "invalid_grant");
    assert!(token_events(&r).is_empty(), "no grant was made");

    // Malformed or missing verifiers.
    let code = get_code(&r, &r.owner, &req, true).await;
    let short = redeem(&r, &code, &client, &redirect, "abc").await;
    assert_eq!(short.json()["error"], "invalid_grant");
    let missing = post_form(
        &r.router,
        "/oauth/token",
        &[("grant_type", "authorization_code"), ("code", &code), ("client_id", &client), ("redirect_uri", &redirect)],
        &[],
    )
    .await;
    assert_eq!(missing.json()["error"], "invalid_request");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn codes_are_single_use_and_a_replay_revokes_the_grant() {
    let r = rig().await;
    let (client, redirect) = web(&r);
    let (verifier, challenge) = pkce();
    let req = AuthRequest::new(&client, &redirect, &challenge);
    let code = get_code(&r, &r.owner, &req, true).await;
    let t = redeem(&r, &code, &client, &redirect, &verifier).await.json();
    let access = s(&t, "access_token");
    assert!(check(&r, &access).is_ok());

    let again = redeem(&r, &code, &client, &redirect, &verifier).await;
    assert_eq!(again.status, StatusCode::BAD_REQUEST);
    assert_eq!(again.json()["error"], "invalid_grant");
    // Whoever replayed it may hold the tokens: they die with the grant.
    assert!(check(&r, &access).is_err());
    assert_eq!(refresh(&r, &s(&t, "refresh_token"), &client, None).await.json()["error"], "invalid_grant");
    let ev = token_events(&r);
    assert_eq!(ev.len(), 2);
    assert_eq!(ev[1].2, "updated");
    assert_eq!(ev[1].0, None, "revoked by the system, not by the member");
    assert!(ev[1].3.to_string().contains("authorization code used twice"));

    // A code is bound to the client it was issued to.
    let code = get_code(&r, &r.owner, &req, true).await;
    let other_client = r.host.url("/code.json");
    assert_eq!(redeem(&r, &code, &other_client, &redirect, &verifier).await.json()["error"], "invalid_grant");

    // And to the redirect URI of its request.
    let code = get_code(&r, &r.owner, &req, true).await;
    let x = redeem(&r, &code, &client, &r.host.url("/api/mcp/other"), &verifier).await;
    assert_eq!(x.json()["error"], "invalid_grant");

    // And to this server's /mcp.
    let code = get_code(&r, &r.owner, &req, true).await;
    let x = post_form(
        &r.router,
        "/oauth/token",
        &[
            ("grant_type", "authorization_code"),
            ("code", &code),
            ("client_id", &client),
            ("redirect_uri", &redirect),
            ("code_verifier", &verifier),
            ("resource", "https://other.example.com/mcp"),
        ],
        &[],
    )
    .await;
    assert_eq!(x.json()["error"], "invalid_target");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn codes_expire() {
    let r = rig_with(|c| c.code_ttl = std::time::Duration::ZERO).await;
    let (client, redirect) = web(&r);
    let (verifier, challenge) = pkce();
    let code = get_code(&r, &r.owner, &AuthRequest::new(&client, &redirect, &challenge), true).await;
    let x = redeem(&r, &code, &client, &redirect, &verifier).await;
    assert_eq!(x.json()["error"], "invalid_grant");
    assert!(x.json()["error_description"].as_str().unwrap().contains("expired"));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn redirect_uris_must_be_the_clients_own() {
    let r = rig().await;
    let (client, redirect) = web(&r);
    let (_, challenge) = pkce();
    let sid = format!("sid={}", r.owner);
    let page = |req: AuthRequest| {
        let router = r.router.clone();
        let sid = sid.clone();
        async move { get(&router, &req.consent_path(), Some(&sid)).await }
    };

    // Not one of the document's redirect URIs: an error page, never a redirect.
    for bad in [
        r.host.url("/elsewhere"),
        format!("{redirect}/"),
        format!("{redirect}?x=1"),
        "https://evil.example/api/mcp/auth_callback".into(),
        "http://cimd.test/api/mcp/auth_callback".into(),
        "javascript:alert(1)".into(),
    ] {
        let x = page(AuthRequest::new(&client, &bad, &challenge)).await;
        assert_eq!(x.status, StatusCode::BAD_REQUEST, "{bad}");
        assert!(x.header("location").is_none(), "{bad}");
    }

    // A document that lists another site's address as its own redirect.
    let cross = r.host.url("/cross.json");
    let mut doc = web_client_doc(&r.host, "/cross.json");
    doc["redirect_uris"] = serde_json::json!(["https://evil.example/cb"]);
    r.host.serve("/cross.json", Reply::json(doc.to_string()));
    let x = page(AuthRequest::new(&cross, "https://evil.example/cb", &challenge)).await;
    assert_eq!(x.status, StatusCode::BAD_REQUEST);
    assert!(x.body.contains("another site"), "{}", x.body);

    // A document whose client_id is not its own address.
    let liar = r.host.url("/liar.json");
    r.host.serve("/liar.json", Reply::json(web_client_doc(&r.host, "/claude.json").to_string()));
    let x = page(AuthRequest::new(&liar, &redirect, &challenge)).await;
    assert_eq!(x.status, StatusCode::BAD_REQUEST);
    assert!(x.body.contains("client_id is not the address"), "{}", x.body);

    // Bad client ids never cause a fetch.
    let before = r.host.request_count();
    for bad in ["http://cimd.test/claude.json", "https://cimd.test", "not a url", "https://user@cimd.test/x.json"] {
        let x = page(AuthRequest::new(bad, &redirect, &challenge)).await;
        assert_eq!(x.status, StatusCode::BAD_REQUEST, "{bad}");
    }
    assert_eq!(r.host.request_count(), before);

    // A client that answers with an error, or isn't there.
    let gone = r.host.url("/gone.json");
    let x = page(AuthRequest::new(&gone, &redirect, &challenge)).await;
    assert_eq!(x.status, StatusCode::BAD_REQUEST);
    assert!(x.body.contains("status 404"), "{}", x.body);

    // Deny sends the browser back with access_denied, and makes no code.
    // (Sent with Origin set to this server and no Sec-Fetch-Site, as a
    // browser without Fetch Metadata does: accepted too.)
    let req = AuthRequest::new(&client, &redirect, &challenge);
    let p = get(&r.router, &req.consent_path(), Some(&sid)).await;
    let back = post_form(
        &r.router,
        "/oauth/consent",
        &[("request", &request_id(&p.body)), ("decision", "deny")],
        &[("origin", ISSUER), ("cookie", &sid)],
    )
    .await;
    assert_eq!(back.status, StatusCode::SEE_OTHER, "{}", back.body);
    let q = query_of(&back.location());
    assert_eq!(q["error"], "access_denied");
    assert_eq!(q["state"], "st-123");
    assert!(!q.contains_key("code"));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_browser_that_sends_origin_null_can_still_answer() {
    // Under a no-referrer policy (forced by a browser setting or an
    // extension, or our pages' policy before the fix) a browser's form
    // POST to its own origin carries `Origin: null` and
    // `Sec-Fetch-Site: same-origin`, as Chromium was seen to send. Both
    // Allow and Deny work with exactly those headers.
    let r = rig().await;
    let (client, redirect) = web(&r);
    let (verifier, challenge) = pkce();
    let sid = format!("sid={}", r.owner);
    let null_post = [("origin", "null"), ("sec-fetch-site", "same-origin"), ("cookie", sid.as_str())];

    let req = AuthRequest::new(&client, &redirect, &challenge);
    let p = get(&r.router, &req.consent_path(), Some(&sid)).await;
    let id = request_id(&p.body);
    let back = post_form(
        &r.router,
        "/oauth/consent",
        &[("request", &id), ("decision", "allow"), ("write", "yes")],
        &null_post,
    )
    .await;
    assert_eq!(back.status, StatusCode::SEE_OTHER, "{}", back.body);
    let q = query_of(&back.location());
    let t = redeem(&r, &q["code"], &client, &redirect, &verifier).await;
    assert_eq!(t.status, StatusCode::OK, "{}", t.body);
    assert!(check(&r, &s(&t.json(), "access_token")).unwrap().can_write());

    let p = get(&r.router, &req.consent_path(), Some(&sid)).await;
    let id = request_id(&p.body);
    let back = post_form(&r.router, "/oauth/consent", &[("request", &id), ("decision", "deny")], &null_post).await;
    assert_eq!(back.status, StatusCode::SEE_OTHER, "{}", back.body);
    assert_eq!(query_of(&back.location())["error"], "access_denied");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_server_can_take_only_listed_client_hosts() {
    let r = rig_with(|c| c.client_hosts = Some(vec!["claude.ai".into()])).await;
    let (client, redirect) = web(&r);
    let (_, challenge) = pkce();
    let x = get(
        &r.router,
        &AuthRequest::new(&client, &redirect, &challenge).consent_path(),
        Some(&format!("sid={}", r.owner)),
    )
    .await;
    assert_eq!(x.status, StatusCode::BAD_REQUEST);
    assert!(x.body.contains("does not accept apps from cimd.test"), "{}", x.body);
    assert_eq!(r.host.request_count(), 0);

    // With the same-origin rule off, a document may send people to another site.
    let r = rig_with(|c| c.same_origin_redirects = false).await;
    let cross = r.host.url("/cross.json");
    let mut doc = web_client_doc(&r.host, "/cross.json");
    doc["redirect_uris"] = serde_json::json!(["https://elsewhere.example/cb"]);
    r.host.serve("/cross.json", Reply::json(doc.to_string()));
    let x = get(
        &r.router,
        &AuthRequest::new(&cross, "https://elsewhere.example/cb", &challenge).consent_path(),
        Some(&format!("sid={}", r.owner)),
    )
    .await;
    assert_eq!(x.status, StatusCode::OK, "{}", x.body);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn scopes_and_resource_indicators() {
    let r = rig().await;
    let (client, redirect) = web(&r);
    let (verifier, challenge) = pkce();
    let sid = format!("sid={}", r.owner);

    // Read only, as asked.
    let mut req = AuthRequest::new(&client, &redirect, &challenge);
    req.scope = Some("read".into());
    let p = get(&r.router, &req.consent_path(), Some(&sid)).await;
    assert!(p.body.contains("read your plan only"));
    assert!(!p.body.contains("name=\"write\""));
    let code = get_code(&r, &r.owner, &req, true).await;
    let t = redeem(&r, &code, &client, &redirect, &verifier).await.json();
    assert_eq!(t["scope"], "read");
    let g = check(&r, &s(&t, "access_token")).unwrap();
    assert!(!g.can_write());
    assert_eq!(g.access, "read_only");
    // Refreshing cannot widen it.
    let t2 = refresh(&r, &s(&t, "refresh_token"), &client, Some("read write")).await.json();
    assert_eq!(t2["scope"], "read");

    // Read and write asked, the member leaves "changes" unticked: read only.
    let req = AuthRequest::new(&client, &redirect, &challenge);
    let code = get_code(&r, &r.owner, &req, false).await;
    let t = redeem(&r, &code, &client, &redirect, &verifier).await.json();
    assert_eq!(t["scope"], "read");

    // No scope asks for everything offered; offline_access is accepted.
    let mut req = AuthRequest::new(&client, &redirect, &challenge);
    req.scope = None;
    let t = redeem(&r, &get_code(&r, &r.owner, &req, true).await, &client, &redirect, &verifier).await.json();
    assert_eq!(t["scope"], "read write");
    // A narrower access token on refresh, the grant kept.
    let narrow = refresh(&r, &s(&t, "refresh_token"), &client, Some("read")).await.json();
    assert_eq!(narrow["scope"], "read");
    assert!(!check(&r, &s(&narrow, "access_token")).unwrap().can_write());
    let wide = refresh(&r, &s(&narrow, "refresh_token"), &client, None).await.json();
    assert_eq!(wide["scope"], "read write");
    assert!(check(&r, &s(&wide, "access_token")).unwrap().can_write());

    // Unknown scopes and other resources go back to the client as errors.
    let mut req = AuthRequest::new(&client, &redirect, &challenge);
    req.scope = Some("read admin".into());
    assert_eq!(query_of(&get(&r.router, &req.consent_path(), Some(&sid)).await.location())["error"], "invalid_scope");
    let mut req = AuthRequest::new(&client, &redirect, &challenge);
    req.resource = Some("https://other.example.com/mcp".into());
    assert_eq!(query_of(&get(&r.router, &req.consent_path(), Some(&sid)).await.location())["error"], "invalid_target");
    // Without a resource, the token is still bound to this server's /mcp.
    let mut req = AuthRequest::new(&client, &redirect, &challenge);
    req.resource = None;
    let code = get_code(&r, &r.owner, &req, true).await;
    let t = post_form(
        &r.router,
        "/oauth/token",
        &[
            ("grant_type", "authorization_code"),
            ("code", &code),
            ("client_id", &client),
            ("redirect_uri", &redirect),
            ("code_verifier", &verifier),
        ],
        &[],
    )
    .await
    .json();
    let access = s(&t, "access_token");
    assert!(check(&r, &access).is_ok());
    let elsewhere =
        r.svc.store().read(|c| r.engine.verify_access_token(c, &access, "https://plan.example.com/other")).unwrap();
    assert_eq!(elsewhere.unwrap_err(), TokenRefusal::WrongResource);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn refresh_tokens_rotate_and_a_reused_one_revokes_the_grant() {
    let r = rig().await;
    let (client, _) = web(&r);
    let t1 = connect(&r, &r.owner, true).await;
    let t2 = refresh(&r, &s(&t1, "refresh_token"), &client, None).await;
    assert_eq!(t2.status, StatusCode::OK, "{}", t2.body);
    assert_eq!(t2.header("cache-control").as_deref(), Some("no-store"));
    let t2 = t2.json();
    assert_ne!(s(&t1, "refresh_token"), s(&t2, "refresh_token"));
    assert_ne!(s(&t1, "access_token"), s(&t2, "access_token"));
    assert!(check(&r, &s(&t2, "access_token")).is_ok());
    let t3 = refresh(&r, &s(&t2, "refresh_token"), &client, None).await.json();
    assert!(check(&r, &s(&t3, "access_token")).is_ok());

    // t1's refresh token again: someone copied it. The whole grant goes.
    let reuse = refresh(&r, &s(&t1, "refresh_token"), &client, None).await;
    assert_eq!(reuse.status, StatusCode::BAD_REQUEST);
    assert_eq!(reuse.json()["error"], "invalid_grant");
    assert!(check(&r, &s(&t3, "access_token")).is_err());
    assert_eq!(refresh(&r, &s(&t3, "refresh_token"), &client, None).await.json()["error"], "invalid_grant");
    let ev = token_events(&r);
    assert_eq!(ev.last().unwrap().2, "updated");
    assert!(ev.last().unwrap().3.to_string().contains("refresh token used twice"));

    // Other refusals leave the grant alone.
    let t = connect(&r, &r.owner, true).await;
    let rt = s(&t, "refresh_token");
    let other = r.host.url("/code.json");
    assert_eq!(refresh(&r, &rt, &other, None).await.json()["error"], "invalid_grant");
    let x = post_form(
        &r.router,
        "/oauth/token",
        &[("grant_type", "refresh_token"), ("refresh_token", &rt), ("resource", "https://other.example.com/mcp")],
        &[],
    )
    .await;
    assert_eq!(x.json()["error"], "invalid_target");
    assert_eq!(refresh(&r, &rt, &client, Some("admin")).await.json()["error"], "invalid_scope");
    assert!(check(&r, &s(&t, "access_token")).is_ok());
    assert_eq!(refresh(&r, &rt, &client, None).await.status, StatusCode::OK);

    // Unknown tokens and grant types, and bodies that are not forms.
    assert_eq!(refresh(&r, &format!("crwr_{}", "0".repeat(64)), &client, None).await.json()["error"], "invalid_grant");
    assert_eq!(refresh(&r, "junk", &client, None).await.json()["error"], "invalid_grant");
    let cc = post_form(&r.router, "/oauth/token", &[("grant_type", "client_credentials")], &[]).await;
    assert_eq!(cc.json()["error"], "unsupported_grant_type");
    let json_body = send(
        &r.router,
        axum::http::Request::post("/oauth/token")
            .header("content-type", "application/json")
            .body(axum::body::Body::from(r#"{"grant_type":"refresh_token"}"#))
            .unwrap(),
    )
    .await;
    assert_eq!(json_body.json()["error"], "invalid_request");
    let twice = send(
        &r.router,
        axum::http::Request::post("/oauth/token")
            .header("content-type", "application/x-www-form-urlencoded")
            .body(axum::body::Body::from("grant_type=refresh_token&grant_type=authorization_code"))
            .unwrap(),
    )
    .await;
    assert_eq!(twice.json()["error"], "invalid_request");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_revocation_endpoint_cuts_the_connection() {
    let r = rig().await;
    let (client, _) = web(&r);

    let t = connect(&r, &r.owner, true).await;
    let x =
        post_form(&r.router, "/oauth/revoke", &[("token", &s(&t, "access_token")), ("client_id", &client)], &[]).await;
    assert_eq!(x.status, StatusCode::OK);
    assert!(check(&r, &s(&t, "access_token")).is_err());
    assert_eq!(refresh(&r, &s(&t, "refresh_token"), &client, None).await.json()["error"], "invalid_grant");
    let ev = token_events(&r);
    assert_eq!(ev.last().unwrap().0.as_deref(), Some(r.owner.as_str()), "revoked as the member");

    // By refresh token, without client_id.
    let t = connect(&r, &r.owner, true).await;
    let x = post_form(&r.router, "/oauth/revoke", &[("token", &s(&t, "refresh_token"))], &[]).await;
    assert_eq!(x.status, StatusCode::OK);
    assert!(check(&r, &s(&t, "access_token")).is_err());

    // Another client's token: answered 200, nothing changes.
    let t = connect(&r, &r.owner, true).await;
    let other = r.host.url("/code.json");
    let x =
        post_form(&r.router, "/oauth/revoke", &[("token", &s(&t, "access_token")), ("client_id", &other)], &[]).await;
    assert_eq!(x.status, StatusCode::OK);
    assert!(check(&r, &s(&t, "access_token")).is_ok());

    // Unknown and malformed tokens: 200, as RFC 7009 says.
    for tok in [format!("crwo_{}", "a".repeat(64)), "nonsense".into()] {
        assert_eq!(post_form(&r.router, "/oauth/revoke", &[("token", &tok)], &[]).await.status, StatusCode::OK);
    }
    assert_eq!(post_form(&r.router, "/oauth/revoke", &[], &[]).await.json()["error"], "invalid_request");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn revoking_one_member_leaves_everyone_else_connected() {
    let r = rig().await;
    let link: &dyn ApiTokenLink = r.link.as_ref();
    let bea = add_member(&r.svc, &admin(&r), "Bea Lund");
    let carl = add_member(&r.svc, &admin(&r), "Carl Moss");
    let (client, _) = web(&r);
    let owner_t = connect(&r, &r.owner, true).await;
    let bea_t = connect(&r, &bea, true).await;
    let bea_t2 = connect(&r, &bea, false).await;
    let carl_t = connect(&r, &carl, true).await;
    let bea_grant = check(&r, &s(&bea_t, "access_token")).unwrap().grant_id;

    // A member cannot revoke someone else's connection...
    let e = r.svc.command(&admin(&r), None, |w| oauth::service::revoke_grant(w, link, &bea_grant, Some(&carl), "x"));
    assert!(matches!(e, Err(teambrew_core::Error::NotFound(_))));
    assert!(check(&r, &s(&bea_t, "access_token")).is_ok());
    // ...an admin can, and only that one connection goes.
    r.svc
        .command(&admin(&r), None, |w| oauth::service::revoke_grant(w, link, &bea_grant, None, "revoked by an admin"))
        .unwrap();
    assert!(check(&r, &s(&bea_t, "access_token")).is_err());
    assert!(check(&r, &s(&bea_t2, "access_token")).is_ok());
    assert!(check(&r, &s(&owner_t, "access_token")).is_ok());
    assert!(check(&r, &s(&carl_t, "access_token")).is_ok());
    assert_eq!(refresh(&r, &s(&owner_t, "refresh_token"), &client, None).await.status, StatusCode::OK);
    assert_eq!(r.link.revoked.lock().unwrap().as_slice(), &[(bea_grant.clone(), "revoked by an admin".to_string())]);

    // Every connection of one member, as when they are removed.
    let n =
        r.svc.command(&admin(&r), None, |w| oauth::service::revoke_for_user(w, link, &bea, "member removed")).unwrap();
    assert_eq!(n, 1);
    assert!(check(&r, &s(&bea_t2, "access_token")).is_err());
    assert!(check(&r, &s(&carl_t, "access_token")).is_ok());

    // A disabled member's connection stops at once, before any revoke.
    disable(&r.svc, &admin(&r), &carl);
    assert_eq!(check(&r, &s(&carl_t, "access_token")).unwrap_err(), TokenRefusal::MemberInactive);
    assert_eq!(refresh(&r, &s(&carl_t, "refresh_token"), &client, None).await.json()["error"], "invalid_grant");

    // The tokens panel's revoke, through the ApiToken row.
    let t = connect(&r, &r.owner, true).await;
    let g = check(&r, &s(&t, "access_token")).unwrap();
    let api_token = g.api_token_id.clone().unwrap();
    assert!(
        r.svc
            .command(&admin(&r), None, |w| oauth::service::revoke_by_api_token(
                w,
                link,
                &api_token,
                "revoked in the tokens panel"
            ))
            .unwrap()
    );
    assert!(check(&r, &s(&t, "access_token")).is_err());

    // Everything, as "Revoke every API token and calendar link" does.
    let n = r.svc.command(&admin(&r), None, |w| oauth::service::revoke_all(w, link, "revoke everything")).unwrap();
    assert!(n >= 2, "{n}");
    assert!(check(&r, &s(&owner_t, "access_token")).is_err());
    let live =
        r.svc.store().read(|c| list_grants(c, None)).unwrap().into_iter().filter(|g| g.revoked_at.is_none()).count();
    assert_eq!(live, 0);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn no_secret_is_ever_logged_or_stored() {
    let r = rig().await;
    let (client, redirect) = web(&r);
    let (verifier, challenge) = pkce();
    let req = AuthRequest::new(&client, &redirect, &challenge);
    let page = get(&r.router, &req.consent_path(), Some(&format!("sid={}", r.owner))).await;
    let request = request_id(&page.body);
    let back = answer_consent(&r, &r.owner, &request, "allow", true).await;
    let code = query_of(&back.location())["code"].clone();
    let t = redeem(&r, &code, &client, &redirect, &verifier).await.json();
    let t2 = refresh(&r, &s(&t, "refresh_token"), &client, None).await.json();
    // A reuse, so a revocation is logged too.
    refresh(&r, &s(&t, "refresh_token"), &client, None).await;

    let secrets = [
        request,
        code,
        s(&t, "access_token"),
        s(&t, "refresh_token"),
        s(&t2, "access_token"),
        s(&t2, "refresh_token"),
        verifier,
    ];
    let log = all_log_text(&r);
    assert!(log.contains("api_token"), "grants are logged");
    let receipts: String = r
        .svc
        .store()
        .read(|c| {
            let mut st = c.prepare("SELECT response FROM op_receipt")?;
            let rows = st.query_map([], |x| x.get::<_, String>(0))?.collect::<rusqlite::Result<Vec<_>>>()?;
            Ok(rows.join("\n"))
        })
        .unwrap();
    let dump: String = r
        .svc
        .store()
        .read(|c| {
            let mut out = String::new();
            for t in ["oauth_request", "oauth_code", "oauth_grant", "oauth_token"] {
                let mut st = c.prepare(&format!("SELECT * FROM {t}"))?;
                let n = st.column_count();
                let mut rows = st.query([])?;
                while let Some(row) = rows.next()? {
                    for i in 0..n {
                        if let Ok(Some(v)) = row.get::<_, Option<String>>(i) {
                            out.push_str(&v);
                            out.push('\n');
                        }
                    }
                }
            }
            Ok(out)
        })
        .unwrap();
    for secret in &secrets {
        assert!(!log.contains(secret.as_str()), "a secret is in the log");
        assert!(!receipts.contains(secret.as_str()), "a secret is in an op receipt");
        assert!(!dump.contains(secret.as_str()), "a secret is stored in the clear");
        // Nor its hash: the log never names a credential's lookup key.
        assert!(!log.contains(&oauth::service::hash(secret)), "a secret's hash is in the log");
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn two_refreshes_at_once_do_not_cut_the_member_off() {
    let r = rig().await;
    let (client, _) = web(&r);
    let t1 = connect(&r, &r.owner, true).await;
    let rt = s(&t1, "refresh_token");

    // Two of the client's workers refresh with the same token at once. The
    // writes are serialized: one rotates it, the other finds it used.
    let (a, b) = tokio::join!(refresh(&r, &rt, &client, None), refresh(&r, &rt, &client, None));
    let (won, lost) = if a.status == StatusCode::OK { (a, b) } else { (b, a) };
    assert_eq!(won.status, StatusCode::OK, "{}", won.body);
    assert_eq!(lost.status, StatusCode::BAD_REQUEST, "{}", lost.body);
    assert_eq!(lost.json()["error"], "invalid_grant");
    // That is the client racing itself, not a thief: the grant stays, and
    // so do the tokens the winner got.
    let t2 = won.json();
    assert!(check(&r, &s(&t2, "access_token")).is_ok());
    assert!(token_events(&r).iter().all(|e| e.2 == "created"), "nothing was revoked");
    // A second late duplicate is refused the same way.
    assert_eq!(refresh(&r, &rt, &client, None).await.json()["error"], "invalid_grant");
    assert!(check(&r, &s(&t2, "access_token")).is_ok());

    // The same token from another client is theft, even at once.
    let other = r.host.url("/code.json");
    let t = connect(&r, &r.owner, true).await;
    let rt_b = s(&t, "refresh_token");
    let t_b2 = refresh(&r, &rt_b, &client, None).await.json();
    assert_eq!(refresh(&r, &rt_b, &other, None).await.json()["error"], "invalid_grant");
    assert!(check(&r, &s(&t_b2, "access_token")).is_err(), "revoked");

    // Once the newer token was itself used, the old one is reuse, however
    // soon: the whole grant goes.
    let t3 = refresh(&r, &s(&t2, "refresh_token"), &client, None).await;
    assert_eq!(t3.status, StatusCode::OK, "{}", t3.body);
    let t3 = t3.json();
    assert_eq!(refresh(&r, &rt, &client, None).await.json()["error"], "invalid_grant");
    assert!(check(&r, &s(&t3, "access_token")).is_err());
    assert!(token_events(&r).last().unwrap().3.to_string().contains("refresh token used twice"));

    // Past the grace window, a reuse revokes too.
    let t = connect(&r, &r.owner, true).await;
    let rt = s(&t, "refresh_token");
    let t2 = refresh(&r, &rt, &client, None).await.json();
    r.svc
        .store()
        .write(|tx| {
            tx.execute(
                "UPDATE oauth_token SET rotated_at = '2000-01-01T00:00:00.000Z' WHERE rotated_at IS NOT NULL",
                [],
            )?;
            Ok(())
        })
        .unwrap();
    assert_eq!(refresh(&r, &rt, &client, None).await.json()["error"], "invalid_grant");
    assert!(check(&r, &s(&t2, "access_token")).is_err());

    // With the window set to zero, even a race revokes.
    let r = rig_with(|c| c.refresh_reuse_grace = std::time::Duration::ZERO).await;
    let (client, _) = web(&r);
    let t = connect(&r, &r.owner, true).await;
    let rt = s(&t, "refresh_token");
    let t2 = refresh(&r, &rt, &client, None).await.json();
    assert_eq!(refresh(&r, &rt, &client, None).await.json()["error"], "invalid_grant");
    assert!(check(&r, &s(&t2, "access_token")).is_err());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_oauth_tables_empty_in_their_listed_order_with_foreign_keys_on() {
    let r = rig().await;
    // A grant with its tokens, a code that points at it, and an open page.
    connect(&r, &r.owner, true).await;
    let (client, redirect) = web(&r);
    let (_, challenge) = pkce();
    let page = get(
        &r.router,
        &AuthRequest::new(&client, &redirect, &challenge).consent_path(),
        Some(&format!("sid={}", r.owner)),
    )
    .await;
    assert_eq!(page.status, StatusCode::OK);
    let linked: i64 = r
        .svc
        .store()
        .read(|c| Ok(c.query_row("SELECT count(*) FROM oauth_code WHERE grant_id IS NOT NULL", [], |x| x.get(0))?))
        .unwrap();
    assert_eq!(linked, 1);

    // As a bundle's strip does: a plain connection, foreign keys on, every
    // not-content table emptied in the listed order.
    let conn = rusqlite::Connection::open(r.ws.path()).unwrap();
    conn.pragma_update(None, "foreign_keys", "ON").unwrap();
    let on: i64 = conn.query_row("PRAGMA foreign_keys", [], |x| x.get(0)).unwrap();
    assert_eq!(on, 1);
    for t in oauth::NOT_CONTENT {
        let n: i64 = conn.query_row(&format!("SELECT count(*) FROM {t}"), [], |x| x.get(0)).unwrap();
        assert!(n > 0, "{t} has rows");
        conn.execute(&format!("DELETE FROM {t}"), []).unwrap_or_else(|e| panic!("DELETE FROM {t}: {e}"));
    }

    // And in general: a not-content table comes before every not-content
    // table it points at.
    let all = teambrew_core::features::not_content_tables();
    for (i, t) in all.iter().enumerate() {
        let mut st = conn.prepare(&format!("PRAGMA foreign_key_list({t})")).unwrap();
        let targets =
            st.query_map([], |x| x.get::<_, String>(2)).unwrap().collect::<rusqlite::Result<Vec<_>>>().unwrap();
        for target in targets {
            if let Some(j) = all.iter().position(|x| *x == target) {
                assert!(j > i, "{t} points at {target}, so {target} must come after it");
            }
        }
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_error_page_does_not_map_the_servers_network() {
    let r = rig_with_policy(
        |_| {},
        |p| {
            p.with_test_host("intranet-db.test", &["10.20.0.5".parse().unwrap()])
                .with_test_host("wrong-name.test", &[std::net::IpAddr::V4(std::net::Ipv4Addr::LOCALHOST)])
        },
    )
    .await;
    let (_, challenge) = pkce();
    let sid = format!("sid={}", r.owner);
    let port = r.host.addr.port();
    let page_for = |host: &str| {
        let client = format!("https://{host}:{port}/claude.json");
        let redirect = format!("https://{host}:{port}/api/mcp/auth_callback");
        let path = AuthRequest::new(&client, &redirect, &challenge).consent_path();
        let (router, sid) = (r.router.clone(), sid.clone());
        async move { get(&router, &path, Some(&sid)).await }
    };

    // A name that resolves to a private address, and one whose TLS
    // certificate does not match: the member sees the same words for both,
    // with neither the address nor what went wrong on the network.
    let private = page_for("intranet-db.test").await;
    let tls = page_for("wrong-name.test").await;
    for (x, host) in [(&private, "intranet-db.test"), (&tls, "wrong-name.test")] {
        assert_eq!(x.status, StatusCode::BAD_REQUEST, "{}", x.body);
        assert!(x.body.contains(&format!("could not reach the app&#39;s description at {host}.")), "{}", x.body);
        for leak in [
            "10.20.0.5",
            "public address",
            "secure connection",
            "could not connect (",
            "refused",
            "resolve",
            "certificate",
            "(",
        ] {
            assert!(!x.body.contains(leak), "{leak} shown: {}", x.body);
        }
    }
    assert_eq!(private.body.replace("intranet-db.test", "H"), tls.body.replace("wrong-name.test", "H"));
    assert_eq!(r.host.request_count(), 0);
}

/// The sources of a CSP directive, each checked against CSP's grammar for
/// 'self', a scheme-source or a host-source (whose host has no IPv6 form:
/// a browser drops such a source and the directive narrows).
fn form_action_sources(csp: &str) -> Vec<String> {
    let fa = csp.split(';').map(str::trim).find_map(|d| d.strip_prefix("form-action ")).expect("a form-action");
    let sources: Vec<String> = fa.split_whitespace().map(str::to_string).collect();
    for src in &sources {
        let scheme_only = src.ends_with(':') && src[..src.len() - 1].chars().all(|c| c.is_ascii_lowercase());
        let host_source = src.split_once("://").is_some_and(|(scheme, rest)| {
            let host = rest.split_once(':').map_or(rest, |(h, port)| {
                assert!(port.chars().all(|c| c.is_ascii_digit()), "{src}");
                h
            });
            scheme.chars().all(|c| c.is_ascii_lowercase())
                && !host.is_empty()
                && host.chars().all(|c| c.is_ascii_alphanumeric() || c == '.' || c == '-')
        });
        assert!(src == "'self'" || scheme_only || host_source, "{src} is not a valid CSP source");
    }
    sources
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_native_client_on_ipv6_loopback_gets_its_code_back() {
    let r = rig().await;
    let client = r.host.url("/v6.json");
    let mut doc = native_client_doc(&r.host, "/v6.json");
    doc["redirect_uris"] = serde_json::json!(["http://[::1]/callback", "http://127.0.0.1/callback"]);
    r.host.serve("/v6.json", Reply::json(doc.to_string()));
    let (verifier, challenge) = pkce();
    let sid = format!("sid={}", r.owner);

    // CSP has no way to name [::1], and a browser drops
    // `http://[::1]:5555` from form-action, which then blocks the redirect
    // after Allow. So the page names the scheme.
    let redirect = "http://[::1]:5555/callback";
    let req = AuthRequest::new(&client, redirect, &challenge);
    let page = get(&r.router, &req.consent_path(), Some(&sid)).await;
    assert_eq!(page.status, StatusCode::OK, "{}", page.body);
    assert!(page.body.contains("a program on this computer"), "{}", page.body);
    let csp = page.header("content-security-policy").unwrap();
    assert_eq!(form_action_sources(&csp), ["'self'", "http:"], "{csp}");
    assert!(!csp.contains('['), "{csp}");

    let back = answer_consent(&r, &r.owner, &request_id(&page.body), "allow", true).await;
    assert_eq!(back.status, StatusCode::SEE_OTHER, "{}", back.body);
    assert!(back.location().starts_with("http://[::1]:5555/callback?code=crwc_"), "{}", back.location());
    let q = query_of(&back.location());
    let t = redeem(&r, &q["code"], &client, redirect, &verifier).await;
    assert_eq!(t.status, StatusCode::OK, "{}", t.body);

    // Every other page names the exact origin, as before.
    let req = AuthRequest::new(&client, "http://127.0.0.1:5555/callback", &challenge);
    let page = get(&r.router, &req.consent_path(), Some(&sid)).await;
    assert_eq!(page.status, StatusCode::OK, "{}", page.body);
    let csp = page.header("content-security-policy").unwrap();
    assert_eq!(form_action_sources(&csp), ["'self'", "http://127.0.0.1:5555"], "{csp}");
    let (web_client, web_redirect) = web(&r);
    let page =
        get(&r.router, &AuthRequest::new(&web_client, &web_redirect, &challenge).consent_path(), Some(&sid)).await;
    let csp = page.header("content-security-policy").unwrap();
    assert_eq!(form_action_sources(&csp), ["'self'".to_string(), format!("https://cimd.test:{}", r.host.addr.port())]);
}
