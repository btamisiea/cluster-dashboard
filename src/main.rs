//! Rust gateway for the Proxmox cluster dashboard.
//!
//! Replaces the Python `pve_proxy.py` + nginx pairing with one static binary:
//!   browser ── /api/pve/... ──▶ pve-gateway ── /api2/json/... ──▶ pveproxy :8006
//!
//! Read-only by default. Writes require PVE_ALLOW_WRITE=1.
//! Runs on Linux and Windows; no external runtime.

use std::sync::Arc;
use std::time::{Duration, Instant};

use anyhow::{Context, Result};
use axum::{
    body::Bytes,
    extract::{Path, Query, State},
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Response},
    routing::{get, post},
    Json, Router,
};
use regex::Regex;
use serde::Deserialize;
use serde_json::{json, Value};
use tokio::sync::Mutex;
use tower_http::services::ServeDir;
use axum::extract::DefaultBodyLimit;

mod maint;
mod console;
mod trends;
mod gpu;
mod alerts;
mod balance;
mod integrations;
mod netapp;
mod asa;
mod switch;
mod exchange;
mod setup;

// --------------------------------------------------------------------- config

#[derive(Clone)]
struct Config {
    bind: String,
    pve_url: String,
    user: String,
    password: String,
    token: Option<String>,
    static_dir: String,
    allow_write: bool,
    verify_tls: bool,
    audit_log: String,
    ingest_token: Option<String>,
}

impl Config {
    fn from_env() -> Result<Self> {
        let get = |k: &str| std::env::var(k).ok();
        let token = get("PVE_TOKEN").filter(|t| !t.is_empty());
        // Credentials are only required when no API token is configured.
        let user = get("PVE_USER").unwrap_or_default();
        let password = get("PVE_PASSWORD").unwrap_or_default();
        // A packaged image boots unconfigured and serves /setup; credentials
        // are required only once setup has run (or SETUP_MODE is unset).
        let setup_mode = matches!(get("SETUP_MODE").as_deref(), Some("1" | "true" | "yes"));
        if token.is_none() && (user.is_empty() || password.is_empty()) && !setup_mode {
            anyhow::bail!("no credentials: open /setup, or set PVE_TOKEN / PVE_USER+PVE_PASSWORD");
        }
        Ok(Self {
            bind: get("BIND").unwrap_or_else(|| "127.0.0.1:8088".into()),
            pve_url: get("PVE_API_URL").unwrap_or_else(|| "https://127.0.0.1:8006".into()),
            user,
            password,
            token,
            static_dir: get("STATIC_DIR").unwrap_or_else(|| "./public".into()),
            allow_write: matches!(get("PVE_ALLOW_WRITE").as_deref(), Some("1" | "true" | "yes")),
            verify_tls: get("PVE_VERIFY_TLS").as_deref() == Some("1"),
            audit_log: get("AUDIT_LOG").unwrap_or_else(|| "./audit.jsonl".into()),
            ingest_token: get("AUDIT_INGEST_TOKEN").filter(|t| !t.is_empty()),
        })
    }
}

// ------------------------------------------------------------------- allowlist

struct Rules {
    read: Regex,
    write: Regex,
}

impl Rules {
    fn build() -> Result<Self> {
        let node = r"[A-Za-z0-9][A-Za-z0-9._-]{0,62}";
        let vmid = r"[0-9]{1,9}";
        let storage = r"[A-Za-z0-9._-]{1,32}";
        let upid = r"[A-Za-z0-9._:%!-]{1,200}";
        let read = format!(concat!(
            "^(?:/version|/cluster/(?:resources|status|tasks|ha/resources|nextid)|/nodes|/storage",
            "|/nodes/{n}/status|/nodes/{n}/(?:qemu|lxc)|/nodes/{n}/(?:qemu|lxc)/{v}/(?:status/current|config|snapshot|pending)",
            "|/nodes/{n}/storage|/nodes/{n}/storage/{s}/content|/nodes/{n}/network|/nodes/{n}/rrddata",
            "|/nodes/{n}/netstat|/nodes/{n}/hardware/pci|/nodes/{n}/apt/update|/nodes/{n}/tasks/{u}/status|/nodes/{n}/tasks/{u}/log",
            "|/cluster/firewall/rules|/cluster/firewall/groups|/cluster/firewall/options|/nodes/{n}/firewall/rules|/nodes/{n}/firewall/options",
            "|/cluster/ha/resources|/cluster/ha/groups|/cluster/ha/rules|/cluster/ha/status/current|/cluster/replication",
            "|/nodes/{n}/replication",
            "|/nodes/{n}/(?:qemu|lxc)/{v}/firewall/rules)$"
        ), n = node, v = vmid, s = storage, u = upid);
        let write = format!(concat!(
            "^(?:/nodes/{n}/status",
            "|/nodes/{n}/(?:qemu|lxc)/{v}/status/(?:start|stop|shutdown|reboot|reset)",
            "|/nodes/{n}/(?:qemu|lxc)/{v}/(?:migrate|snapshot|clone)",
            "|/nodes/{n}/qemu|/nodes/{n}/(?:qemu|lxc)/{v}/(?:config|resize|vncproxy)",
            "|/cluster/ha/resources(?:/[A-Za-z0-9:_.!-]+)?|/cluster/ha/groups(?:/[A-Za-z0-9_.-]+)?|/cluster/ha/rules(?:/[A-Za-z0-9_.-]+)?",
            "|/nodes/{n}/(?:qemu|lxc)/{v}/snapshot(?:/[A-Za-z0-9._-]{{1,40}}(?:/rollback)?)?",
            "|/nodes/{n}/storage/{s}/upload|/nodes/{n}/storage/{s}/content/.+",
            "|/nodes/{n}/apt/(?:update|upgrade)",
            "|/nodes/{n}/network|/storage|/nodes/{n}/qemu/{v}/agent/ping|/nodes/{n}/vzdump)$"
        ), n = node, v = vmid, s = storage);
        Ok(Self { read: Regex::new(&read)?, write: Regex::new(&write)? })
    }
}

// ------------------------------------------------------------------------ auth

struct Auth {
    pub(crate) ticket: String,
    pub(crate) csrf: String,
    born: Instant,
}

pub(crate) fn actor_of(headers: &HeaderMap) -> String {
    for h in ["x-auth-user", "x-forwarded-user"] {
        if let Some(v) = headers.get(h).and_then(|v| v.to_str().ok()) {
            if !v.is_empty() { return v.to_string(); }
        }
    }
    headers.get("x-forwarded-for")
        .and_then(|v| v.to_str().ok())
        .map(|v| v.split(',').next().unwrap_or(v).trim().to_string())
        .unwrap_or_else(|| "local".into())
}

#[derive(Clone)]
struct App {
    pub(crate) cfg: Config,
    rules: Arc<Rules>,
    http: reqwest::Client,
    auth: Arc<Mutex<Option<Auth>>>,
}

impl App {
    /// Append one audit record (JSONL). Failures are logged, never fatal.
    pub(crate) fn audit(&self, actor: &str, method: &str, path: &str, status: u16, detail: &str) {
        let ts = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);
        let line = serde_json::json!({
            "ts": ts, "actor": actor, "method": method, "path": path,
            "status": status, "detail": detail
        }).to_string();
        if let Ok(mut f) = std::fs::OpenOptions::new()
            .create(true).append(true).open(&self.cfg.audit_log)
        {
            use std::io::Write;
            let _ = writeln!(f, "{line}");
        }
    }

    pub(crate) async fn ticket(&self) -> Result<Auth> {
        let mut guard = self.auth.lock().await;
        if let Some(a) = guard.as_ref() {
            if a.born.elapsed() < Duration::from_secs(90 * 60) {
                return Ok(Auth { ticket: a.ticket.clone(), csrf: a.csrf.clone(), born: a.born });
            }
        }
        let url = format!("{}/api2/json/access/ticket", self.cfg.pve_url);
        let resp: Value = self
            .http
            .post(&url)
            .form(&[("username", self.cfg.user.as_str()), ("password", self.cfg.password.as_str())])
            .send()
            .await
            .context("ticket request failed")?
            .error_for_status()
            .context("ticket rejected")?
            .json()
            .await
            .context("ticket body not JSON")?;
        let data = resp.get("data").context("no data in ticket response")?;
        let auth = Auth {
            ticket: data["ticket"].as_str().unwrap_or_default().to_string(),
            csrf: data["CSRFPreventionToken"].as_str().unwrap_or_default().to_string(),
            born: Instant::now(),
        };
        *guard = Some(Auth { ticket: auth.ticket.clone(), csrf: auth.csrf.clone(), born: auth.born });
        Ok(auth)
    }

    /// Fetch a JSON document from PVE and return it as a Value (or null on error).
    async fn fetch_value(&self, path: &str) -> Value {
        match self.forward(reqwest::Method::GET, path, None, None, None).await {
            Ok(resp) => {
                let bytes = axum::body::to_bytes(resp.into_body(), 8 * 1024 * 1024)
                    .await
                    .unwrap_or_default();
                serde_json::from_slice::<Value>(&bytes).unwrap_or(Value::Null)
            }
            Err(e) => json!({"error": e.1}),
        }
    }

    pub(crate) async fn forward(
        &self,
        method: reqwest::Method,
        path: &str,
        query: Option<String>,
        body: Option<Bytes>,
        content_type: Option<String>,
    ) -> Result<Response, (StatusCode, String)> {
        let mut url = format!("{}/api2/json{}", self.cfg.pve_url, path);
        if let Some(q) = query.filter(|q| !q.is_empty()) {
            url.push('?');
            url.push_str(&q);
        }
        let mut attempt = 0;
        loop {
            attempt += 1;
            let mut req = self.http.request(method.clone(), &url);
            if let Some(tok) = self.cfg.token.as_deref() {
                // API token: no ticket, no CSRF token.
                req = req.header("Authorization", format!("PVEAPIToken={tok}"));
            } else {
                let auth = match self.ticket().await {
                    Ok(a) => a,
                    Err(e) => return Err((StatusCode::BAD_GATEWAY, format!("auth: {e}"))),
                };
                req = req.header("Cookie", format!("PVEAuthCookie={}", auth.ticket));
                if method != reqwest::Method::GET {
                    req = req.header("CSRFPreventionToken", auth.csrf.clone());
                }
            }
            if let Some(b) = body.clone() {
                // Preserve the caller's Content-Type verbatim: a multipart upload
                // carries its boundary there, and rewriting it breaks the upload.
                let ct = content_type
                    .clone()
                    .unwrap_or_else(|| "application/x-www-form-urlencoded".to_string());
                req = req.header("Content-Type", ct).body(b);
            }
            let resp = match req.send().await {
                Ok(r) => r,
                Err(e) => return Err((StatusCode::BAD_GATEWAY, format!("upstream: {e:?}"))),
            };
            if resp.status() == reqwest::StatusCode::UNAUTHORIZED && attempt == 1 {
                let mut g = self.auth.lock().await;
                *g = None; // force re-login
                continue;
            }
            let status = StatusCode::from_u16(resp.status().as_u16()).unwrap_or(StatusCode::BAD_GATEWAY);
            let bytes = resp.bytes().await.unwrap_or_default();
            return Ok((status, [("content-type", "application/json")], bytes).into_response());
        }
    }
}

// ---------------------------------------------------------------------- routes

async fn healthz(State(app): State<App>) -> impl IntoResponse {
    Json(json!({
        "status": "ok",
        "impl": "rust",
        "pve": app.cfg.pve_url,
        "write_enabled": app.cfg.allow_write,
    }))
}

/// Minimal /api/status so the UI's polling has something valid before inventory lands.
async fn ui_config() -> Json<Value> {
    Json(json!({
        "site_name": std::env::var("SITE_NAME").unwrap_or_else(|_| "Cluster dashboard".into()),
        "gpu_note": std::env::var("GPU_NOTE").unwrap_or_else(|_| "no host-level GPU counters".into()),
    }))
}

async fn status(State(app): State<App>) -> Response {
    let version = app.fetch_value("/version").await;
    let cluster = app.fetch_value("/cluster/status").await;
    let resources = app.fetch_value("/cluster/resources").await;
    Json(json!({
        "version": version,
        "cluster": cluster,
        "resources": resources,
        "source": "rust-gateway",
    }))
    .into_response()
}

async fn proxy_get(
    State(app): State<App>,
    Path(path): Path<String>,
    Query(q): Query<std::collections::HashMap<String, String>>,
) -> Response {
    let full = format!("/{path}");
    if !app.rules.read.is_match(&full) {
        return (StatusCode::FORBIDDEN, Json(json!({"error": format!("path not allowlisted: {full}")}))).into_response();
    }
    let query = if q.is_empty() {
        None
    } else {
        Some(q.into_iter().map(|(k, v)| format!("{}={}", urlencoding::encode(&k), urlencoding::encode(&v))).collect::<Vec<_>>().join("&"))
    };
    match app.forward(reqwest::Method::GET, &full, query, None, None).await {
        Ok(r) => r,
        Err((s, m)) => (s, Json(json!({"error": m}))).into_response(),
    }
}

async fn proxy_put(State(app): State<App>, Path(path): Path<String>, headers: HeaderMap, body: Bytes) -> Response {
    if !app.cfg.allow_write {
        return (StatusCode::FORBIDDEN, Json(json!({"error": "writes disabled (PVE_ALLOW_WRITE=0)"}))).into_response();
    }
    let actor = actor_of(&headers);
    let full = format!("/{path}");
    if !app.rules.write.is_match(&full) {
        return (StatusCode::FORBIDDEN, Json(json!({"error": format!("write path not allowlisted: {full}")}))).into_response();
    }
    let ct = headers.get(axum::http::header::CONTENT_TYPE).and_then(|v| v.to_str().ok()).map(|v| v.to_string());
    let res = match app.forward(reqwest::Method::PUT, &full, None, Some(body), ct).await {
        Ok(r) => r,
        Err((s, m)) => (s, Json(json!({"error": m}))).into_response(),
    };
    app.audit(&actor, "PUT", &full, res.status().as_u16(), "");
    res
}

async fn proxy_delete(State(app): State<App>, Path(path): Path<String>, headers: HeaderMap) -> Response {
    let actor = actor_of(&headers);
    if !app.cfg.allow_write {
        return (StatusCode::FORBIDDEN, Json(json!({"error": "writes disabled (PVE_ALLOW_WRITE=0)"}))).into_response();
    }
    let full = format!("/{path}");
    if !app.rules.write.is_match(&full) {
        return (StatusCode::FORBIDDEN, Json(json!({"error": format!("write path not allowlisted: {full}")}))).into_response();
    }
    let res = match app.forward(reqwest::Method::DELETE, &full, None, None, None).await {
        Ok(r) => r,
        Err((s, m)) => (s, Json(json!({"error": m}))).into_response(),
    };
    app.audit(&actor, "DELETE", &full, res.status().as_u16(), "");
    res
}

async fn proxy_post(State(app): State<App>, Path(path): Path<String>, headers: HeaderMap, body: Bytes) -> Response {
    let actor = actor_of(&headers);
    if !app.cfg.allow_write {
        return (StatusCode::FORBIDDEN, Json(json!({"error": "writes disabled (PVE_ALLOW_WRITE=0)"}))).into_response();
    }
    let full = format!("/{path}");
    if !app.rules.write.is_match(&full) {
        return (StatusCode::FORBIDDEN, Json(json!({"error": format!("write path not allowlisted: {full}")}))).into_response();
    }
    let ct = headers.get(axum::http::header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .map(|v| v.to_string());
    let res = match app.forward(reqwest::Method::POST, &full, None, Some(body), ct).await {
        Ok(r) => r,
        Err((s, m)) => (s, Json(json!({"error": m}))).into_response(),
    };
    app.audit(&actor, "POST", &full, res.status().as_u16(), "");
    res
}

#[derive(serde::Deserialize)]
struct IngestEntry {
    #[serde(default)] ts: u64,
    #[serde(default)] node: String,
    #[serde(default)] account: String,
    #[serde(default)] result: String,
    #[serde(default)] method: String,
    #[serde(default)] source: String,
}

/// `POST /api/audit/ingest` — external collectors (e.g. the auth.log shipper)
/// append host-level logins to the same audit trail. Requires AUDIT_INGEST_TOKEN.
async fn audit_ingest(
    State(app): State<App>,
    headers: HeaderMap,
    Json(entries): Json<Vec<IngestEntry>>,
) -> Response {
    match app.cfg.ingest_token.as_deref() {
        None => return (StatusCode::SERVICE_UNAVAILABLE, Json(json!({"error": "ingest disabled (AUDIT_INGEST_TOKEN unset)"}))).into_response(),
        Some(expected) => {
            let got = headers.get("x-ingest-token").and_then(|v| v.to_str().ok()).unwrap_or("");
            if got != expected {
                return (StatusCode::UNAUTHORIZED, Json(json!({"error": "bad ingest token"}))).into_response();
            }
        }
    }
    let mut n = 0usize;
    for e in entries {
        let actor = format!("{account}@{node}", account = e.account, node = e.node);
        let ok = e.result.eq_ignore_ascii_case("accepted");
        app.audit(
            &actor,
            "SSH",
            &format!("/nodes/{}", e.node),
            if ok { 200 } else { 401 },
            &format!("{} {} from {}", e.result, e.method, e.source),
        );
        n += 1;
    }
    Json(json!({"ingested": n})).into_response()
}

async fn audit_tail(State(app): State<App>, Query(q): Query<std::collections::HashMap<String, String>>) -> Response {
    let limit: usize = q.get("limit").and_then(|v| v.parse().ok()).unwrap_or(200);
    let text = std::fs::read_to_string(&app.cfg.audit_log).unwrap_or_default();
    let mut rows: Vec<serde_json::Value> = text.lines()
        .filter_map(|l| serde_json::from_str(l).ok())
        .collect();
    let start = rows.len().saturating_sub(limit);
    rows.drain(..start);
    Json(json!({"data": rows})).into_response()
}

async fn console_ws() -> Response {
    (
        StatusCode::NOT_IMPLEMENTED,
        Json(json!({
            "error": "console websocket is not ported yet",
            "hint": "keep nginx proxying /api/pve-console to the Python bridge, or use the PVE UI directly"
        })),
    )
        .into_response()
}

// ------------------------------------------------------------------------ main

#[tokio::main]
async fn main() -> Result<()> {
    setup::apply_config_env();
    tracing_subscriber::fmt().with_env_filter("info").init();
    let cfg = Config::from_env()?;
    let mut builder = reqwest::Client::builder().timeout(Duration::from_secs(30));
    if !cfg.verify_tls {
        builder = builder.danger_accept_invalid_certs(true);
    }
    let app = App {
        http: builder.build()?,
        rules: Arc::new(Rules::build()?),
        auth: Arc::new(Mutex::new(None)),
        cfg: cfg.clone(),
    };

    tokio::spawn(alerts::run(app.clone()));

    // Fail fast if credentials are wrong, rather than 502ing on first browser hit.
    // An unconfigured packaged image boots into the setup wizard instead.
    let setup_mode = matches!(std::env::var("SETUP_MODE").as_deref(), Ok("1" | "true" | "yes"));
    if setup_mode && setup::unconfigured() {
        tracing::info!("no Proxmox credentials — serving /setup");
    } else if app.cfg.token.is_some() {
        // With a token there is no ticket to fetch: prove reachability + auth
        // with a cheap read instead.
        match app.forward(reqwest::Method::GET, "/version", None, None, None).await {
            Ok(resp) if resp.status().is_success() => {}
            Ok(resp) => anyhow::bail!("PVE rejected the API token: HTTP {}", resp.status()),
            Err((s, m)) => anyhow::bail!("PVE unreachable: {s} {m}"),
        }
    } else {
        app.ticket().await.context("initial Proxmox authentication failed")?;
    }

    let api = Router::new()
        .route("/healthz", get(healthz))
        .route("/status", get(status))
        .route("/*path", get(proxy_get).post(proxy_post).delete(proxy_delete).put(proxy_put))
        .layer(DefaultBodyLimit::max(8 * 1024 * 1024 * 1024))
        .with_state(app.clone());

    let router = Router::new()
        .nest("/api/pve", api)
        .route("/healthz", get(healthz))
        .route("/api/status", get(status))
        .route("/api/ui-config", get(ui_config))
        .route("/setup", get(setup::page))
        .route("/api/setup/status", get(setup::status))
        .route("/api/setup/probe", axum::routing::post(setup::probe))
        .route("/api/setup/save", axum::routing::post(setup::save))
        .route("/api/audit", get(audit_tail))
        .route("/api/alerts", get(alerts::list))
        .route("/api/integrations", get(integrations::list))
        .route("/api/netapp", get(netapp::panel))
        .route("/api/netapp/lag", axum::routing::post(netapp::lag_ingest))
        .route("/api/asa", get(asa::panel))
        .route("/api/asa/ingest", axum::routing::post(asa::ingest))
        .route("/api/switch", get(switch::panel))
        .route("/api/switch/ingest", axum::routing::post(switch::ingest))
        .route("/api/exchange", get(exchange::panel))
        .route("/api/exchange/plan", get(exchange::plan))
        .route("/api/exchange/ingest", axum::routing::post(exchange::ingest))
        .route("/api/balance/plan", get(balance::plan))
        .route("/api/balance/apply", axum::routing::post(balance::apply))
        .route("/api/audit/ingest", axum::routing::post(audit_ingest))
        .route("/api/maint/plan/:node", get(maint::plan))
        .route("/api/maint/execute/:node", axum::routing::post(maint::execute))
        .route("/api/maint/last/:node", get(maint::last_run))
        .route("/api/maint/updates/:node", get(maint::updates_list).post(maint::updates_scan))
        .route("/api/maint/upgrade/:node", axum::routing::post(maint::updates_apply))
        .route("/api/maint/reboot/:node", axum::routing::post(maint::node_reboot))
        .route("/api/pve-console/*path", get(console_ws))
        .route("/api/console/ws/:id", get(console::console_ws))
        .route("/api/console/session/:node/:vm_type/:vmid", axum::routing::post(console::session))
        .route("/api/console/debug", axum::routing::post(console::debug_log))
        .route("/api/trends/:node", get(trends::trends))
        .route("/api/gpu", get(gpu::panel))
        .with_state(app.clone())
        .fallback_service(ServeDir::new(&cfg.static_dir).append_index_html_on_directories(true));

    let listener = tokio::net::TcpListener::bind(&cfg.bind).await?;
    tracing::info!("pve-gateway on http://{} (pve={}, static={})", cfg.bind, cfg.pve_url, cfg.static_dir);
    axum::serve(listener, router).await?;
    Ok(())
}
