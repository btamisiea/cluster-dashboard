//! NetApp ONTAP provider (Phase 3).
//!
//! Declared like any other integration, but with a richer panel:
//!
//!   {"name": "netapp", "kind": "netapp", "url": "https://10.0.0.5",
//!    "insecure": true, "auth_env": "NETAPP_AUTH"}
//!
//! `NETAPP_AUTH` holds `user:password`; the gateway turns it into Basic auth, so
//! the credential never appears in the config file.
//!
//! GET /api/netapp -> { configured, cluster, volumes[], snapmirror[], summary }

use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use axum::{response::{IntoResponse, Response}, Json};
use base64::Engine;
use serde_json::{json, Value};

/// Lag data pushed by the CLI collector (REST does not expose lag for these
/// XDP relationships). keyed by volume name.
fn lag_store() -> &'static Mutex<Vec<Value>> {
    static L: OnceLock<Mutex<Vec<Value>>> = OnceLock::new();
    L.get_or_init(|| Mutex::new(Vec::new()))
}

#[derive(serde::Deserialize)]
pub struct LagEntry {
    pub source: String,
    pub destination: String,
    #[serde(default)]
    pub lag_time: String,
    #[serde(default)]
    pub healthy: String,
    #[serde(default)]
    pub state: String,
}

pub async fn lag_ingest(
    headers: axum::http::HeaderMap,
    Json(entries): Json<Vec<LagEntry>>,
) -> Response {
    let expected = std::env::var("AUDIT_INGEST_TOKEN").ok();
    match expected {
        None => return (axum::http::StatusCode::SERVICE_UNAVAILABLE, Json(json!({"error": "ingest disabled"}))).into_response(),
        Some(tok) => {
            let got = headers.get("x-ingest-token").and_then(|v| v.to_str().ok()).unwrap_or("");
            if got != tok {
                return (axum::http::StatusCode::UNAUTHORIZED, Json(json!({"error": "bad token"}))).into_response();
            }
        }
    }
    let rows: Vec<Value> = entries.into_iter().map(|e| json!({
        "source": e.source, "destination": e.destination,
        "lag_time": e.lag_time, "healthy": e.healthy, "state": e.state,
    })).collect();
    if let Ok(mut g) = lag_store().lock() {
        *g = rows.clone();
    }
    Json(json!({"ingested": rows.len()})).into_response()
}

fn cache() -> &'static Mutex<Option<(Instant, Value)>> {
    static C: OnceLock<Mutex<Option<(Instant, Value)>>> = OnceLock::new();
    C.get_or_init(|| Mutex::new(None))
}

fn entry() -> Option<(String, bool, String)> {
    let path = std::env::var("INTEGRATIONS_FILE")
        .unwrap_or_else(|_| "/etc/rust-ui/integrations.json".into());
    let text = std::fs::read_to_string(path).ok()?;
    let v: Value = serde_json::from_str(&text).ok()?;
    let list = v.get("integrations")?.as_array()?;
    let e = list.iter().find(|i| i.get("kind").and_then(|k| k.as_str()) == Some("netapp"))?;
    let url = e.get("url").and_then(|u| u.as_str())?.trim_end_matches('/').to_string();
    let insecure = e.get("insecure").and_then(|b| b.as_bool()).unwrap_or(false);
    let auth_env = e.get("auth_env").and_then(|a| a.as_str()).unwrap_or("").to_string();
    Some((url, insecure, auth_env))
}

fn client(insecure: bool) -> reqwest::Client {
    reqwest::Client::builder()
        .danger_accept_invalid_certs(insecure || true)
        .redirect(reqwest::redirect::Policy::none())
        .timeout(Duration::from_secs(10))
        .build()
        .unwrap_or_else(|_| reqwest::Client::new())
}

async fn get(client: &reqwest::Client, base: &str, path: &str, auth: Option<&str>) -> Option<Value> {
    let mut req = client.get(format!("{base}{path}"));
    if let Some(a) = auth {
        let enc = base64::engine::general_purpose::STANDARD.encode(a.as_bytes());
        req = req.header("Authorization", format!("Basic {enc}"));
    }
    let resp = req.send().await.ok()?;
    if !resp.status().is_success() {
        return None;
    }
    resp.json::<Value>().await.ok()
}

pub async fn panel() -> Response {
    const TTL: u64 = 30;
    if let Ok(g) = cache().lock() {
        if let Some((at, v)) = g.as_ref() {
            if at.elapsed() < Duration::from_secs(TTL) {
                return Json(v.clone()).into_response();
            }
        }
    }

    let Some((base, insecure, auth_env)) = entry() else {
        return Json(json!({"configured": false})).into_response();
    };
    let auth = if auth_env.is_empty() { None } else { std::env::var(&auth_env).ok() };
    let c = client(insecure);

    let cluster = get(&c, &base, "/api/cluster?fields=name,version", auth.as_deref()).await;
    let vols = get(
        &c,
        &base,
        "/api/storage/volumes?fields=name,state,size,space,svm.name&max_records=200",
        auth.as_deref(),
    )
    .await;
    // The unfiltered list can return zero even when relationships exist; query
    // both directions explicitly and merge.
    let fields = "fields=state,healthy,lag_time,source.path,destination.path&max_records=200";
    let sm_src = get(&c, &base, &format!("/api/snapmirror/relationships?{fields}&source_only=true"), auth.as_deref()).await;
    let sm_dst = get(&c, &base, &format!("/api/snapmirror/relationships?{fields}&destination_only=true"), auth.as_deref()).await;
    let mut sm_records: Vec<Value> = Vec::new();
    for part in [sm_src, sm_dst] {
        if let Some(v) = part {
            sm_records.extend(v.get("records").and_then(|x| x.as_array()).cloned().unwrap_or_default());
        }
    }
    let sm = if sm_records.is_empty() { None } else { Some(json!({"records": sm_records})) };
    let aggs = get(
        &c,
        &base,
        "/api/storage/aggregates?fields=name,state,space,node.name&max_records=100",
        auth.as_deref(),
    )
    .await;
    let svms = get(&c, &base, "/api/svm/svms?fields=name,state&max_records=100", auth.as_deref()).await;
    let nodes = get(&c, &base, "/api/cluster/nodes?fields=name,state,uptime&max_records=100", auth.as_deref()).await;

    let mut mirrored: std::collections::HashMap<String, String> = std::collections::HashMap::new();
    if let Some(v) = &sm {
        for r in v.get("records").and_then(|x| x.as_array()).cloned().unwrap_or_default() {
            let lag = r.get("lag_time").and_then(|x| x.as_str()).unwrap_or("").to_string();
            for side in ["source", "destination"] {
                if let Some(p) = r.get(side).and_then(|s| s.get("path")).and_then(|x| x.as_str()) {
                    // path is "svm:volume" or "cluster://svm/volume"
                    let key = if p.contains(':') {
                        p.split(':').last().unwrap_or(p).to_string()
                    } else if p.contains("//") {
                        p.splitn(2, "//").nth(1).unwrap_or(p).split('/').last().unwrap_or(p).to_string()
                    } else { p.to_string() };
                    mirrored.insert(key, if lag.is_empty() { "mirrored".into() } else { lag.clone() });
                }
            }
        }
    }
    let mut volumes = Vec::new();
    let mut used_total = 0f64;
    let mut size_total = 0f64;
    if let Some(v) = &vols {
        for r in v.get("records").and_then(|x| x.as_array()).cloned().unwrap_or_default() {
            let size = r.get("size").and_then(|x| x.as_f64()).unwrap_or(0.0);
            let used = r
                .get("space")
                .and_then(|s| s.get("used"))
                .and_then(|x| x.as_f64())
                .unwrap_or(0.0);
            used_total += used;
            size_total += size;
            let vname = r.get("name").and_then(|x| x.as_str()).unwrap_or("").to_string();
            let mut mirror = mirrored.get(&vname).cloned().unwrap_or_default();
            if let Ok(lags) = lag_store().lock() {
                for l in lags.iter() {
                    let src = l.get("source").and_then(|x| x.as_str()).unwrap_or("");
                    let dst = l.get("destination").and_then(|x| x.as_str()).unwrap_or("");
                    let vol = src.split(':').last().unwrap_or(src);
                    let dvol = dst.split(':').last().unwrap_or(dst);
                    if vol == vname || dvol == vname {
                        let lag = l.get("lag_time").and_then(|x| x.as_str()).unwrap_or("");
                        let healthy = l.get("healthy").and_then(|x| x.as_str()).unwrap_or("");
                        if !lag.is_empty() {
                            mirror = format!("{lag} {healthy}").trim().to_string();
                        } else {
                            let st = l.get("state").and_then(|x| x.as_str()).unwrap_or("");
                            if !st.is_empty() {
                                mirror = st.to_string();
                            }
                        }
                    }
                }
            }
            volumes.push(json!({
                "svm": r.get("svm").and_then(|s| s.get("name")).and_then(|x| x.as_str()).unwrap_or(""),
                "name": vname,
                "mirror": mirror,
                "state": r.get("state").and_then(|x| x.as_str()).unwrap_or(""),
                "size": size,
                "used": used,
                "pct": if size > 0.0 { (used / size * 100.0 * 10.0).round() / 10.0 } else { 0.0 },
            }));
        }
    }

    let mut mirrors = Vec::new();
    if let Some(v) = &sm {
        for r in v.get("records").and_then(|x| x.as_array()).cloned().unwrap_or_default() {
            mirrors.push(json!({
                "source": r.get("source").and_then(|s| s.get("path")).and_then(|x| x.as_str()).unwrap_or(""),
                "destination": r.get("destination").and_then(|s| s.get("path")).and_then(|x| x.as_str()).unwrap_or(""),
                "state": r.get("state").and_then(|x| x.as_str()).unwrap_or(""),
                "healthy": r.get("healthy").and_then(|x| x.as_bool()).unwrap_or(false),
                "lag": r.get("lag_time").and_then(|x| x.as_str()).unwrap_or(""),
            }));
        }
    }

    let mut aggregates = Vec::new();
    if let Some(v) = &aggs {
        for r in v.get("records").and_then(|x| x.as_array()).cloned().unwrap_or_default() {
            let sp = r.get("space").cloned().unwrap_or(Value::Null);
            let total = sp.get("block_storage").and_then(|b| b.get("size")).and_then(|x| x.as_f64())
                .or_else(|| sp.get("size").and_then(|x| x.as_f64())).unwrap_or(0.0);
            let used = sp.get("block_storage").and_then(|b| b.get("used")).and_then(|x| x.as_f64())
                .unwrap_or(0.0);
            aggregates.push(json!({
                "name": r.get("name").and_then(|x| x.as_str()).unwrap_or(""),
                "state": r.get("state").and_then(|x| x.as_str()).unwrap_or(""),
                "node": r.get("node").and_then(|n| n.get("name")).and_then(|x| x.as_str()).unwrap_or(""),
                "size": total,
                "used": used,
                "pct": if total > 0.0 { (used / total * 1000.0).round() / 10.0 } else { 0.0 },
            }));
        }
    }
    let mut svm_list = Vec::new();
    if let Some(v) = &svms {
        for r in v.get("records").and_then(|x| x.as_array()).cloned().unwrap_or_default() {
            svm_list.push(json!({
                "name": r.get("name").and_then(|x| x.as_str()).unwrap_or(""),
                "state": r.get("state").and_then(|x| x.as_str()).unwrap_or(""),
            }));
        }
    }
    let mut node_list = Vec::new();
    if let Some(v) = &nodes {
        for r in v.get("records").and_then(|x| x.as_array()).cloned().unwrap_or_default() {
            node_list.push(json!({
                "name": r.get("name").and_then(|x| x.as_str()).unwrap_or(""),
                "state": r.get("state").and_then(|x| x.as_str()).unwrap_or(""),
                "uptime": r.get("uptime").and_then(|x| x.as_f64()).unwrap_or(0.0),
            }));
        }
    }

    let body = json!({
        "configured": true,
        "aggregates": aggregates,
        "svms": svm_list,
        "nodes": node_list,
        "cluster": cluster.map(|c| json!({
            "name": c.get("name").and_then(|x| x.as_str()).unwrap_or(""),
            "version": c.get("version").and_then(|x| x.as_str()).unwrap_or(""),
        })).unwrap_or(Value::Null),
        "volumes": volumes,
        "snapmirror": mirrors,
        "summary": {
            "volume_count": volumes.len(),
            "used": used_total,
            "size": size_total,
        },
    });

    if let Ok(mut g) = cache().lock() {
        *g = Some((Instant::now(), body.clone()));
    }
    Json(body).into_response()
}
