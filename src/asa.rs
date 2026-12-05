//! Cisco ASA provider (Phase 3).
//!
//! The firewall exposes nothing over a usable API, so a collector
//! (`tools/asa-collector.py`, 5-minute timer) SSHes in, gathers the read-only
//! facts and POSTs them here. This endpoint just stores and serves the latest
//! snapshot.
//!
//! GET  /api/asa          -> latest snapshot (or {configured:false})
//! POST /api/asa/ingest   -> X-Ingest-Token protected

use std::sync::{Mutex, OnceLock};
use std::time::{SystemTime, UNIX_EPOCH};

use axum::{
    extract::State,
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Response},
    Json,
};
use serde_json::{json, Value};

use crate::App;

fn store() -> &'static Mutex<Option<Value>> {
    static S: OnceLock<Mutex<Option<Value>>> = OnceLock::new();
    S.get_or_init(|| Mutex::new(None))
}

pub async fn panel() -> Response {
    let snapshot = store().lock().ok().and_then(|g| g.clone());
    match snapshot {
        Some(v) => Json(v).into_response(),
        None => Json(json!({
            "configured": false,
            "hint": "no snapshot yet — run tools/asa-collector.py (5-minute timer)"
        }))
        .into_response(),
    }
}

pub async fn ingest(_app: State<App>, headers: HeaderMap, Json(body): Json<Value>) -> Response {
    let expected = std::env::var("AUDIT_INGEST_TOKEN").ok();
    let got = headers.get("x-ingest-token").and_then(|v| v.to_str().ok()).unwrap_or("");
    match expected {
        None => return (StatusCode::SERVICE_UNAVAILABLE, Json(json!({"error": "ingest disabled"}))).into_response(),
        Some(tok) if tok != got => return (StatusCode::UNAUTHORIZED, Json(json!({"error": "bad token"}))).into_response(),
        _ => {}
    }
    let mut snapshot = body;
    if let Some(obj) = snapshot.as_object_mut() {
        obj.insert("configured".into(), json!(true));
        obj.insert(
            "ts".into(),
            json!(SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)),
        );
    }
    if let Ok(mut g) = store().lock() {
        *g = Some(snapshot);
    }
    Json(json!({"ok": true})).into_response()
}
