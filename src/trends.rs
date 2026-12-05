//! 24-hour trend series for the dashboard.
//!
//! GET /api/trends/:node  ->  { node, points: [[t, cpu%, mem%, netMBps], ...], gpu }
//!
//! Source is PVE rrddata (timeframe=day, 1-minute resolution, downsampled to
//! ~240 points). GPU is reported as null: this gateway reads host-level RRD only,
//! and passthrough GPUs have no host counter.

use axum::{
    extract::{Path, State},
    http::StatusCode,
    response::{IntoResponse, Response},
    Json,
};
use serde_json::{json, Value};

use crate::App;

const TARGET_POINTS: usize = 240;

pub async fn trends(State(app): State<App>, Path(node): Path<String>) -> Response {
    match build(&app, &node).await {
        Ok(v) => Json(v).into_response(),
        Err(e) => (StatusCode::BAD_GATEWAY, Json(json!({"error": e}))).into_response(),
    }
}

async fn build(app: &App, node: &str) -> Result<Value, String> {
    let raw = app
        .pve_json(&format!("/nodes/{node}/rrddata?timeframe=day&cf=AVERAGE"))
        .await?;
    let rows = raw
        .get("data")
        .and_then(|d| d.as_array())
        .cloned()
        .unwrap_or_default();

    // Totals come from the most recent row so the UI can show used vs available.
    let last = rows.last().cloned().unwrap_or(Value::Null);
    let mem_total = last.get("memtotal").and_then(|x| x.as_f64()).unwrap_or(0.0);
    let cores = last.get("maxcpu").and_then(|x| x.as_f64()).unwrap_or(0.0);

    let step = (rows.len() / TARGET_POINTS).max(1);
    let mut points: Vec<Value> = Vec::with_capacity(TARGET_POINTS + 1);
    for row in rows.iter().step_by(step) {
        let t = row.get("time").and_then(|x| x.as_f64()).unwrap_or(0.0);
        let cpu = row.get("cpu").and_then(|x| x.as_f64()).unwrap_or(0.0) * 100.0;
        let memused = row.get("memused").and_then(|x| x.as_f64()).unwrap_or(0.0);
        let memtotal = row.get("memtotal").and_then(|x| x.as_f64()).unwrap_or(0.0);
        let mem = if memtotal > 0.0 { memused / memtotal * 100.0 } else { 0.0 };
        let netin = row.get("netin").and_then(|x| x.as_f64()).unwrap_or(0.0);
        let netout = row.get("netout").and_then(|x| x.as_f64()).unwrap_or(0.0);
        let net = (netin + netout) / 1_000_000.0; // MB/s

        points.push(json!([
            t,
            (cpu * 10.0).round() / 10.0,
            (mem * 10.0).round() / 10.0,
            (net * 100.0).round() / 100.0
        ]));
    }

    Ok(json!({
        "node": node,
        "points": points,
        "mem_total": mem_total,
        "cores": cores,
        "gpu": Value::Null,
        "gpu_note": std::env::var("GPU_NOTE").unwrap_or_else(|_| "no host-level GPU counters".into()),
    }))
}
