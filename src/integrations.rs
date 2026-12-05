//! Optional integrations (Phase 3 framework).
//!
//! A site declares the systems it wants watched in a JSON file; nothing about
//! NetApp, ASA, switches, Exchange or load balancers is compiled in. Two generic
//! probe kinds cover most gear:
//!
//!   http  GET a URL (optional bearer/basic header from an env var)
//!   tcp   open a TCP connection
//!
//! Config: INTEGRATIONS_FILE (default /etc/rust-ui/integrations.json)
//!
//!   {
//!     "integrations": [
//!       {"name": "netapp",  "kind": "http", "url": "https://10.0.0.5/api/", "insecure": true},
//!       {"name": "core-sw", "kind": "tcp",  "host": "10.0.0.2", "port": 22},
//!       {"name": "asa",     "kind": "http", "url": "https://10.0.0.1/",
//!        "auth_env": "ASA_AUTH", "header": "Authorization", "expect": 200}
//!     ]
//!   }
//!
//! `auth_env` names an environment variable holding the header value, so secrets
//! never live in the config file. Results are cached for INTEGRATIONS_TTL seconds.

use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use axum::{extract::State, response::{IntoResponse, Response}, Json};
use serde::Deserialize;
use serde_json::{json, Value};

use crate::App;

fn probe_client() -> &'static reqwest::Client {
    static C: OnceLock<reqwest::Client> = OnceLock::new();
    C.get_or_init(|| {
        reqwest::Client::builder()
            // Probe the first response: a redirect IS the signal for many
            // appliances (OWA answers 302 before login).
            .redirect(reqwest::redirect::Policy::none())
            .danger_accept_invalid_certs(true)
            .timeout(Duration::from_secs(5))
            .build()
            .expect("probe client")
    })
}

#[derive(Deserialize, Clone, Debug)]
struct Entry {
    name: String,
    kind: String,
    #[serde(default)]
    url: String,
    #[serde(default)]
    host: String,
    #[serde(default)]
    port: u16,
    #[serde(default)]
    insecure: bool,
    #[serde(default)]
    auth_env: String,
    #[serde(default = "default_header")]
    header: String,
    #[serde(default = "default_expect")]
    expect: u16,
    #[serde(default)]
    comment: String,
}

fn default_header() -> String { "Authorization".into() }
fn default_expect() -> u16 { 200 }

#[derive(Deserialize, Clone, Debug, Default)]
struct Config {
    #[serde(default)]
    integrations: Vec<Entry>,
}

fn cache() -> &'static Mutex<Option<(Instant, Vec<Value>)>> {
    static C: OnceLock<Mutex<Option<(Instant, Vec<Value>)>>> = OnceLock::new();
    C.get_or_init(|| Mutex::new(None))
}

fn load() -> Config {
    let path = std::env::var("INTEGRATIONS_FILE")
        .unwrap_or_else(|_| "/etc/rust-ui/integrations.json".into());
    std::fs::read_to_string(path)
        .ok()
        .and_then(|t| serde_json::from_str(&t).ok())
        .unwrap_or_default()
}

async fn probe(app: &App, e: &Entry) -> Value {
    let started = Instant::now();
    let result: Result<String, String> = match e.kind.as_str() {
        "tcp" => {
            let addr = format!("{}:{}", e.host, e.port);
            match tokio::time::timeout(Duration::from_secs(3), tokio::net::TcpStream::connect(&addr)).await {
                Ok(Ok(_)) => Ok(format!("connected to {addr}")),
                Ok(Err(err)) => Err(format!("{addr}: {err}")),
                Err(_) => Err(format!("{addr}: timeout")),
            }
        }
        "http" => {
            let _ = app;
            let mut req = probe_client().get(&e.url);
            if !e.auth_env.is_empty() {
                if let Ok(v) = std::env::var(&e.auth_env) {
                    req = req.header(e.header.clone(), v);
                }
            }
            match req.send().await {
                Ok(r) => {
                    let code = r.status().as_u16();
                    if code == e.expect { Ok(format!("HTTP {code}")) } else { Err(format!("HTTP {code} (expected {})", e.expect)) }
                }
                Err(err) => Err(format!("{err}")),
            }
        }
        other => Err(format!("unknown kind '{other}'")),
    };
    let ok = result.is_ok();
    json!({
        "name": e.name,
        "kind": e.kind,
        "comment": e.comment,
        "status": if ok { "up" } else { "down" },
        "ms": started.elapsed().as_millis() as u64,
        "detail": result.unwrap_or_else(|e| e),
        "ts": SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0),
    })
}

pub async fn list(State(app): State<App>) -> Response {
    let ttl: u64 = std::env::var("INTEGRATIONS_TTL").ok().and_then(|v| v.parse().ok()).unwrap_or(30);
    if let Ok(guard) = cache().lock() {
        if let Some((at, rows)) = guard.as_ref() {
            if at.elapsed() < Duration::from_secs(ttl) {
                return Json(json!({"data": rows, "cached": true})).into_response();
            }
        }
    }

    let cfg = load();
    let mut rows = Vec::with_capacity(cfg.integrations.len());
    for e in &cfg.integrations {
        rows.push(probe(&app, e).await);
    }
    if let Ok(mut guard) = cache().lock() {
        *guard = Some((Instant::now(), rows.clone()));
    }
    Json(json!({"data": rows, "cached": false})).into_response()
}
