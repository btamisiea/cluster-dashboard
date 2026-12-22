//! GPU usage feed.
//!
//! Proxmox has no host-level GPU counters, and this gateway runs on a host with
//! no GPU of its own. The AI portal on VM129 collects nvidia-smi check-ins from
//! every GPU host (`/api/gpu`, see its `gpu-report.timer` agents); this handler
//! republishes that snapshot for the dashboard.
//!
//! Configured with:
//!   GPU_FEED_URL    default https://ai.bt-tech.local/api/gpu
//!   GPU_FEED_TOKEN  shared token the portal issued for the check-in API

use std::sync::OnceLock;
use std::time::{Duration, Instant};

use axum::Json;
use serde_json::{json, Value};
use tokio::sync::Mutex;

const CACHE_TTL: Duration = Duration::from_secs(5);
const FEED_TIMEOUT: Duration = Duration::from_secs(6);

struct Cache {
    at: Instant,
    body: Value,
}

static CACHE: OnceLock<Mutex<Cache>> = OnceLock::new();

fn cache() -> &'static Mutex<Cache> {
    CACHE.get_or_init(|| {
        Mutex::new(Cache {
            // Age the empty entry so the first request always fetches.
            at: Instant::now() - Duration::from_secs(3600),
            body: Value::Null,
        })
    })
}

pub async fn panel() -> Json<Value> {
    let slot = cache();
    let mut guard = slot.lock().await;
    if guard.body.is_object() && guard.at.elapsed() < CACHE_TTL {
        return Json(guard.body.clone());
    }
    let body = match fetch().await {
        Ok(v) => v,
        Err(e) => json!({ "hosts": {}, "error": e }),
    };
    *guard = Cache { at: Instant::now(), body: body.clone() };
    Json(body)
}

async fn fetch() -> Result<Value, String> {
    let url = std::env::var("GPU_FEED_URL")
        .unwrap_or_else(|_| "https://ai.bt-tech.local/api/gpu".to_string());
    let token = std::env::var("GPU_FEED_TOKEN").unwrap_or_default();

    let client = reqwest::Client::builder()
        // The portal's vhost uses the internal BT-CA; nothing here is public.
        .danger_accept_invalid_certs(true)
        .timeout(FEED_TIMEOUT)
        .build()
        .map_err(|e| e.to_string())?;

    let mut req = client.get(&url);
    if !token.is_empty() {
        req = req.header("X-GPU-Token", token);
    }
    let resp = req.send().await.map_err(|e| format!("{url}: {e}"))?;
    let status = resp.status();
    let body = resp.text().await.map_err(|e| e.to_string())?;
    if !status.is_success() {
        return Err(format!("{url} returned {status}: {}", body.chars().take(200).collect::<String>()));
    }
    serde_json::from_str(&body).map_err(|e| format!("{url}: {e}"))
}
