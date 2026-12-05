//! Threshold alerts.
//!
//! A background loop reads cluster state every minute and maintains the current
//! alert set. When a key starts firing it is pushed to an optional webhook, so a
//! dashboard you are not looking at can still tell you something.
//!
//! Thresholds (env, all optional):
//!   ALERT_MEM_PCT      default 90   node memory used %
//!   ALERT_STORAGE_PCT  default 85   datastore used %
//!   ALERT_CPU_PCT      default 95   node cpu %
//!   ALERT_WEBHOOK_URL  default unset (no notification)
//!   ALERT_INTERVAL_S   default 60

use std::collections::HashSet;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::Serialize;
use serde_json::Value;

use crate::App;

#[derive(Serialize, Clone, Debug, PartialEq)]
pub struct Alert {
    pub key: String,
    pub severity: String,
    pub title: String,
    pub detail: String,
    pub ts: u64,
}

fn store() -> &'static Mutex<Vec<Alert>> {
    static A: OnceLock<Mutex<Vec<Alert>>> = OnceLock::new();
    A.get_or_init(|| Mutex::new(Vec::new()))
}

pub fn current() -> Vec<Alert> {
    store().lock().map(|v| v.clone()).unwrap_or_default()
}

fn now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

fn envf(k: &str, d: f64) -> f64 {
    std::env::var(k).ok().and_then(|v| v.parse().ok()).unwrap_or(d)
}

fn num(v: &Value, k: &str) -> f64 {
    v.get(k).and_then(|x| x.as_f64()).unwrap_or(0.0)
}

fn sstr(v: &Value, k: &str) -> String {
    v.get(k).and_then(|x| x.as_str()).unwrap_or("").to_string()
}

/// Evaluate once and return the alert set.
async fn evaluate(app: &App) -> Vec<Alert> {
    let mem_pct = envf("ALERT_MEM_PCT", 90.0);
    let store_pct = envf("ALERT_STORAGE_PCT", 85.0);
    let cpu_pct = envf("ALERT_CPU_PCT", 95.0);
    let ts = now();
    let mut out = Vec::new();

    if let Ok(v) = app.pve_json("/nodes").await {
        for n in v.get("data").and_then(|d| d.as_array()).cloned().unwrap_or_default() {
            let node = sstr(&n, "node");
            if node.is_empty() || sstr(&n, "status") != "online" {
                continue;
            }
            let maxmem = num(&n, "maxmem");
            let mem = num(&n, "mem");
            if maxmem > 0.0 {
                let pct = mem / maxmem * 100.0;
                if pct >= mem_pct {
                    out.push(Alert {
                        key: format!("mem:{node}"),
                        severity: if pct >= 95.0 { "critical" } else { "warning" }.into(),
                        title: format!("{node} memory {pct:.0}%"),
                        detail: format!("{:.1} GB of {:.1} GB in use (threshold {mem_pct:.0}%)",
                            mem / 2f64.powi(30), maxmem / 2f64.powi(30)),
                        ts,
                    });
                }
            }
            let cpu = num(&n, "cpu") * 100.0;
            if cpu >= cpu_pct {
                out.push(Alert {
                    key: format!("cpu:{node}"),
                    severity: "warning".into(),
                    title: format!("{node} cpu {cpu:.0}%"),
                    detail: format!("above {cpu_pct:.0}% threshold"),
                    ts,
                });
            }
        }
    }

    if let Ok(v) = app.pve_json("/cluster/resources?type=storage").await {
        for s in v.get("data").and_then(|d| d.as_array()).cloned().unwrap_or_default() {
            let id = sstr(&s, "storage");
            if id.is_empty() {
                continue;
            }
            let total = num(&s, "maxdisk");
            let used = num(&s, "disk");
            if total > 0.0 {
                let pct = used / total * 100.0;
                if pct >= store_pct {
                    out.push(Alert {
                        key: format!("storage:{id}"),
                        severity: if pct >= 95.0 { "critical" } else { "warning" }.into(),
                        title: format!("datastore {id} {pct:.0}%"),
                        detail: format!("{:.1} GB free of {:.1} GB (threshold {store_pct:.0}%)",
                            (total - used) / 2f64.powi(30), total / 2f64.powi(30)),
                        ts,
                    });
                }
            }
        }
    }
    out
}

async fn notify(app: &App, alert: &Alert) {
    let Some(url) = std::env::var("ALERT_WEBHOOK_URL").ok().filter(|u| !u.is_empty()) else { return };
    let payload = serde_json::json!({
        "text": format!("[{}] {} — {}", alert.severity, alert.title, alert.detail),
        "alert": alert,
    });
    if let Err(e) = app
        .http
        .post(&url)
        .json(&payload)
        .timeout(std::time::Duration::from_secs(10))
        .send()
        .await
    {
        tracing::warn!("alert webhook failed: {e}");
    }
}

/// Background loop: refresh the alert set and notify on newly-firing keys.
pub async fn run(app: App) {
    let interval = envf("ALERT_INTERVAL_S", 60.0).max(15.0) as u64;
    let mut last: HashSet<String> = HashSet::new();
    loop {
        let alerts = evaluate(&app).await;
        let keys: HashSet<String> = alerts.iter().map(|a| a.key.clone()).collect();
        for a in &alerts {
            if !last.contains(&a.key) {
                tracing::warn!("ALERT {} {} — {}", a.severity, a.title, a.detail);
                notify(&app, a).await;
            }
        }
        if let Ok(mut cur) = store().lock() {
            *cur = alerts;
        }
        last = keys;
        tokio::time::sleep(std::time::Duration::from_secs(interval)).await;
    }
}

pub async fn list() -> axum::response::Response {
    axum::Json(serde_json::json!({"data": current()})).into_response()
}

use axum::response::IntoResponse as _;
