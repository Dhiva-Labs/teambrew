//! The L1 spikes' helper (docs/spikes/L1-*.md). Not part of the app.
//!
//! ```text
//! lan_spike issue <dir> <name>...          CA in <dir>, leaf.pem for the names, bad-*.pem outside the constraints
//! lan_spike serve <dir> <ip> <port> <secs> [--force <name>...] [--no-constraints]
//!                                          serve "/" and /api/instance with TLS on <ip>:<port>
//! lan_spike hello <ip> <port> <pin-b64url> fetch and verify a signed hello over a pinned connection
//! lan_spike advertise <id> <port> <secs> <iface>  mDNS advert of _crewline._tcp
//! lan_spike browse <secs> <iface>          mDNS browse, prints each advert as JSON
//! ```

use std::net::{IpAddr, SocketAddr};
use std::path::PathBuf;
use std::sync::{Arc, RwLock};
use std::time::Duration;

use axum::Router;
use axum::routing::get;
use chrono::Utc;
use rustls::ServerConfig;
use rustls::pki_types::{PrivateKeyDer, PrivatePkcs8KeyDer};
use teambrew_core::features::lan::discovery::{self, Advert, short_id};
use teambrew_core::features::lan::identity::{Epoch, InstanceKey};
use teambrew_core::features::lan::listener::{HostAllowlist, LanHooks, LanListener};
use teambrew_core::features::lan::pin::{self, CaPin};
use teambrew_core::features::lan::tls::{CaOptions, TlsManager};
use teambrew_core::features::lan::{self, InstanceInfo, LanState, client};

fn pem(der: &[u8]) -> String {
    let b = data_encoding::BASE64.encode(der);
    let mut s = String::from("-----BEGIN CERTIFICATE-----\n");
    for c in b.as_bytes().chunks(64) {
        s.push_str(std::str::from_utf8(c).unwrap());
        s.push('\n');
    }
    s + "-----END CERTIFICATE-----\n"
}

fn opts(constrained: bool) -> CaOptions {
    CaOptions { local_name: Some("spike-host.local".into()), name_constraints: constrained }
}

fn issue(dir: PathBuf, names: Vec<String>) {
    let m = TlsManager::open_or_create(&dir, &opts(true)).unwrap();
    std::fs::write(dir.join("ca.pem"), m.ca_pem()).unwrap();
    let today = Utc::now().date_naive();
    let (nb, na) = (today - chrono::Duration::days(1), today + chrono::Duration::days(30));
    let good = m.issue_leaf_dated(&names, nb, na).unwrap();
    std::fs::write(dir.join("leaf.pem"), pem(&good.cert)).unwrap();
    for (f, n) in [
        ("bad-dns.pem", "example.com"),
        ("bad-ip.pem", "8.8.8.8"),
        ("bad-local.pem", "other-host.local"),
        ("bad-loopback.pem", "127.0.0.1"),
    ] {
        let l = m.issue_leaf_dated(&[n.to_string()], nb, na).unwrap();
        std::fs::write(dir.join(f), pem(&l.cert)).unwrap();
    }
    println!("{}", serde_json::json!({ "pin": m.ca_pin().to_b64url(), "display": m.ca_pin().display() }));
}

async fn serve(dir: PathBuf, ip: IpAddr, port: u16, secs: u64, force: Vec<String>, constrained: bool) {
    let tls = Arc::new(TlsManager::open_or_create(&dir, &opts(constrained)).unwrap());
    std::fs::write(dir.join("ca.pem"), tls.ca_pem()).unwrap();
    let mut names = vec![ip.to_string(), "spike-host.local".to_string()];
    let config: Arc<ServerConfig> = if force.is_empty() {
        tls.ensure_leaf(&names).unwrap();
        tls.server_config()
    } else {
        // A leaf for names the CA may not sign, served as is (negative controls).
        let today = Utc::now().date_naive();
        let l = tls
            .issue_leaf_dated(&force, today - chrono::Duration::days(1), today + chrono::Duration::days(30))
            .unwrap();
        names.extend(force.iter().cloned());
        let mut c = ServerConfig::builder_with_provider(pin::provider())
            .with_safe_default_protocol_versions()
            .unwrap()
            .with_no_client_auth()
            .with_single_cert(
                vec![l.cert, tls.ca_der().clone()],
                PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(l.key_pkcs8)),
            )
            .unwrap();
        c.alpn_protocols = vec![b"http/1.1".to_vec()];
        Arc::new(c)
    };
    let key = InstanceKey::load_or_create(&dir).unwrap();
    let state = Arc::new(LanState {
        key,
        info: RwLock::new(InstanceInfo {
            instance_id: "0193f9a0-7b2c-7def-8abc-0123456789ab".into(),
            epoch: Epoch { counter: 1, nonce: "spike".into() },
            public_url: None,
        }),
        tls: Some(tls.clone()),
    });
    let router = Router::new().route("/", get(|| async { "teambrew lan spike ok" })).merge(lan::routes(state));
    let hosts = HostAllowlist::new(names);
    let addr = SocketAddr::new(ip, port);
    let l = if ip.is_loopback() {
        LanListener::start_loopback(&[addr], config, router, LanHooks::default(), hosts).await.unwrap()
    } else {
        LanListener::start(&[addr], false, config, router, LanHooks::default(), hosts).await.unwrap()
    };
    println!(
        "{}",
        serde_json::json!({ "addr": l.local_addrs()[0].to_string(), "pin": tls.ca_pin().to_b64url(), "ca": dir.join("ca.pem") })
    );
    tokio::time::sleep(Duration::from_secs(secs)).await;
    l.stop().await;
}

#[tokio::main]
async fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let a = |i: usize| args.get(i).cloned().unwrap_or_default();
    match a(0).as_str() {
        "issue" => issue(PathBuf::from(a(1)), args[2..].to_vec()),
        "serve" => {
            let rest = &args[5..];
            let force: Vec<String> = rest
                .iter()
                .skip_while(|x| *x != "--force")
                .skip(1)
                .take_while(|x| !x.starts_with("--"))
                .cloned()
                .collect();
            let constrained = !rest.iter().any(|x| x == "--no-constraints");
            serve(
                PathBuf::from(a(1)),
                a(2).parse().unwrap(),
                a(3).parse().unwrap(),
                a(4).parse().unwrap(),
                force,
                constrained,
            )
            .await
        }
        "hello" => {
            let addr = SocketAddr::new(a(1).parse().unwrap(), a(2).parse().unwrap());
            let pin = CaPin::from_b64url(&a(3)).unwrap();
            match client::fetch_hello(addr, &a(1), pin, None, None).await {
                Ok((ans, v)) => println!(
                    "verified hello: instance {} epoch {} ca {:?}",
                    v.instance_id, v.epoch.counter, ans.ca_display
                ),
                Err(e) => {
                    println!("refused: {e}");
                    std::process::exit(1);
                }
            }
        }
        "advertise" => {
            let ifaces = vec![a(4)];
            let ip =
                teambrew_core::features::lan::net::NetSource::snapshot(&teambrew_core::features::lan::net::SystemNet)
                    .unwrap()
                    .interfaces
                    .into_iter()
                    .find(|i| i.name == a(4))
                    .and_then(|i| i.addrs.into_iter().map(|x| x.ip).find(|ip| ip.is_ipv4()))
                    .expect("an IPv4 address on that interface");
            let adv = Advert {
                short_id: short_id(&a(1)),
                ca_hex16: "0123456789abcdef".into(),
                version: 1,
                name: None,
                host: "teambrew-spike.local.".into(),
                port: a(2).parse().unwrap(),
                addresses: vec![ip],
            };
            let h = discovery::Advertiser::start(&adv, &ifaces).unwrap();
            println!("advertising {}", h.fullname());
            std::thread::sleep(Duration::from_secs(a(3).parse().unwrap()));
            h.stop();
        }
        "browse" => {
            let found = discovery::browse(Duration::from_secs(a(1).parse().unwrap()), &[a(2)]).unwrap();
            for f in found {
                println!("{}", serde_json::to_string(&f).unwrap());
            }
        }
        _ => eprintln!("see the doc comment at the top of examples/lan_spike.rs"),
    }
}
