//! Exchange 2019 provider (Phase 3).
//!
//! No usable API without an EMS session (the Management Shell fails over WinRM
//! because of the AD double-hop), so a collector
//! (`tools/exchange-collector.py`, 5-minute timer) gathers read-only facts over
//! WinRM — services, transport queue counters, disk space, database file sizes,
//! OWA response, DuoOwa presence, recent application errors — and POSTs them
//! here.
//!
//! GET  /api/exchange          -> latest snapshot (or {configured:false})
//! GET  /api/exchange/plan     -> patch/reboot plan with health gates
//! POST /api/exchange/ingest   -> X-Ingest-Token protected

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
    match store().lock().ok().and_then(|g| g.clone()) {
        Some(v) => Json(v).into_response(),
        None => Json(json!({
            "configured": false,
            "hint": "no snapshot yet — run tools/exchange-collector.py (5-minute timer)"
        }))
        .into_response(),
    }
}

fn num(v: Option<&Value>) -> f64 {
    v.and_then(|x| x.as_f64()).unwrap_or(0.0)
}

fn service_running(srv: &Value, name: &str) -> bool {
    srv.get("services")
        .and_then(|s| s.get(name))
        .and_then(|s| s.as_str())
        .map(|s| s.eq_ignore_ascii_case("Running"))
        .unwrap_or(false)
}

fn gate(id: &str, label: &str, ok: bool, detail: String) -> Value {
    json!({"id": id, "label": label, "ok": ok, "detail": detail})
}

/// Patch/reboot plan. Mailboxes live on one server or the other; with no DAG
/// copies every reboot is a service interruption for the databases it owns, so
/// the gates are conservative: patch one node at a time, never while transport
/// queues are non-empty, and verify the survivor is fully healthy before
/// touching the second node.
pub async fn plan() -> Response {
    let snap = match store().lock().ok().and_then(|g| g.clone()) {
        Some(v) => v,
        None => {
            return Json(json!({
                "configured": false,
                "hint": "no snapshot yet — run tools/exchange-collector.py"
            }))
            .into_response()
        }
    };
    let servers = snap.get("servers").and_then(|v| v.as_array()).cloned().unwrap_or_default();
    let collected = snap
        .get("collected_at")
        .or_else(|| snap.get("ts"))
        .cloned()
        .unwrap_or(Value::Null);
    if servers.is_empty() {
        return Json(json!({"configured": true, "ready": false,
            "gates": [gate("servers", "snapshot lists servers", false, "collector returned no servers".into())]}))
        .into_response();
    }

    let mut global = Vec::new();
    let mut per_server: Vec<Value> = Vec::new();

    global.push(gate(
        "count",
        "both Exchange servers reporting",
        servers.len() >= 2,
        format!("{} server(s) in snapshot", servers.len()),
    ));
    if let Some(ts) = collected.as_u64() {
        let now = SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
        let age = now.saturating_sub(ts);
        global.push(gate(
            "fresh",
            "snapshot is fresh (< 15 min)",
            age < 900,
            format!("last collected {age}s ago"),
        ));
    }

    let copies = snap.get("copies").and_then(|v| v.as_array()).cloned().unwrap_or_default();
    if !copies.is_empty() {
        let owner = |c: &Value| -> String {
            c.get("name")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .split('\\')
                .nth(1)
                .unwrap_or("")
                .to_string()
        };
        let bad: Vec<String> = copies
            .iter()
            .filter(|c| {
                let st = c.get("status").and_then(|v| v.as_str()).unwrap_or("");
                !matches!(st, "Mounted" | "Healthy" | "MountedAndDisconnected")
            })
            .map(|c| format!("{}={}", c.get("name").and_then(|v| v.as_str()).unwrap_or("?"),
                             c.get("status").and_then(|v| v.as_str()).unwrap_or("?")))
            .collect();
        global.push(gate(
            "copies",
            "every database copy Mounted/Healthy",
            bad.is_empty(),
            if bad.is_empty() { format!("{} copy(ies) healthy", copies.len()) } else { bad.join(" ") },
        ));

        let worst = copies
            .iter()
            .map(|c| num(c.get("copy_queue")).max(num(c.get("replay_queue"))))
            .fold(0.0_f64, f64::max);
        global.push(gate(
            "copy_queues",
            "replication queues drained (≤ 10 logs)",
            worst <= 10.0,
            format!("worst queue {worst}"),
        ));

        let ci_bad: Vec<String> = copies
            .iter()
            .filter(|c| {
                let ci = c.get("content_index").and_then(|v| v.as_str()).unwrap_or("");
                !matches!(ci, "Healthy" | "NotApplicable" | "Crawling")
            })
            .map(|c| format!("{}={}", c.get("name").and_then(|v| v.as_str()).unwrap_or("?"),
                             c.get("content_index").and_then(|v| v.as_str()).unwrap_or("?")))
            .collect();
        global.push(gate(
            "content_index",
            "content index healthy",
            ci_bad.is_empty(),
            if ci_bad.is_empty() { "no failing content index".into() } else { ci_bad.join(" ") },
        ));

        // Each database needs exactly one active copy before a reboot; a DAG
        // with no mounted copy has nothing to fail over to.
        let mut dbs: Vec<(&str, bool)> = Vec::new();
        for c in &copies {
            let full = c.get("name").and_then(|v| v.as_str()).unwrap_or("");
            let db = full.split('\\').next().unwrap_or("");
            let active = c.get("active").and_then(|v| v.as_bool()).unwrap_or(false);
            match dbs.iter_mut().find(|(d, _)| *d == db) {
                Some(x) => x.1 |= active,
                None => dbs.push((db, active)),
            }
        }
        let no_active: Vec<&str> = dbs.iter().filter(|(_, a)| !*a).map(|(d, _)| *d).collect();
        global.push(gate(
            "active_copy",
            "every database has an active copy",
            no_active.is_empty(),
            if no_active.is_empty() { "all databases mounted".into() } else { format!("no active copy: {}", no_active.join(", ")) },
        ));
        let _ = owner;
    }

    for srv in &servers {
        let name = srv.get("name").and_then(|v| v.as_str()).unwrap_or("?").to_string();
        let mut g = Vec::new();
        g.push(gate("is", "Information Store running", service_running(srv, "MSExchangeIS"), name.clone()));
        g.push(gate(
            "transport",
            "Transport + FrontEndTransport running",
            service_running(srv, "MSExchangeTransport") && service_running(srv, "MSExchangeFrontEndTransport"),
            name.clone(),
        ));
        g.push(gate(
            "rpc",
            "RPC client access running",
            service_running(srv, "MSExchangeRPC"),
            name.clone(),
        ));

        let q = srv.get("queues").cloned().unwrap_or(json!({}));
        let active = num(q.get("active_mailbox"));
        let submission = num(q.get("submission"));
        let poison = num(q.get("poison"));
        g.push(gate(
            "queues",
            "transport queues empty",
            active == 0.0 && submission == 0.0 && poison == 0.0,
            format!("active={active} submission={submission} poison={poison}"),
        ));

        let owa = srv
            .get("owa")
            .and_then(|v| v.get("status"))
            .and_then(|v| v.as_u64())
            .unwrap_or(0);
        g.push(gate(
            "owa",
            "OWA answering (200/302)",
            owa == 200 || owa == 302,
            format!("HTTP {owa}"),
        ));

        let disks = srv.get("disks").and_then(|v| v.as_array()).cloned().unwrap_or_default();
        let tight: Vec<String> = disks
            .iter()
            .filter_map(|d| {
                let free = num(d.get("free_gb"));
                let used = num(d.get("used_gb"));
                let name = d.get("name").and_then(|v| v.as_str()).unwrap_or("?");
                // Exchange refuses to mount a database without headroom; keep
                // 10 GB or 15% free, whichever is larger.
                let total = free + used;
                let floor = if total * 0.15 > 10.0 { total * 0.15 } else { 10.0 };
                if free < floor {
                    Some(format!("{name}:{free:.1}GB"))
                } else {
                    None
                }
            })
            .collect();
        g.push(gate(
            "disk",
            "database/log volumes have headroom",
            tight.is_empty(),
            if tight.is_empty() { "all volumes above floor".into() } else { tight.join(" ") },
        ));

        let pending = srv.get("pending_reboot").and_then(|v| v.as_bool()).unwrap_or(false);
        g.push(gate(
            "reboot",
            "no pending reboot flag",
            !pending,
            if pending { "component-based servicing flagged a reboot".into() } else { "clear".into() },
        ));

        let ok = g.iter().all(|x| x.get("ok").and_then(|v| v.as_bool()).unwrap_or(false));
        per_server.push(json!({"server": name, "ok": ok, "gates": g}));
    }

    let ready = global.iter().all(|x| x.get("ok").and_then(|v| v.as_bool()).unwrap_or(false))
        && per_server.iter().all(|s| s.get("ok").and_then(|v| v.as_bool()).unwrap_or(false));

    // Patch the server that is answering the least mail first: with the
    // databases hosted active/active, the first reboot takes the fewest
    // mailboxes offline. Database counts come from the collector when the
    // Mailbox Databases registry enumeration is readable.
    // Patch a node that owns only passive copies first: its reboot should not
    // interrupt a single mailbox. Nodes holding active copies go last.
    let mut order: Vec<(String, bool, f64)> = servers
        .iter()
        .map(|s| {
            let name = s.get("name").and_then(|v| v.as_str()).unwrap_or("?").to_string();
            let holds_active = copies.iter().any(|c| {
                c.get("active").and_then(|v| v.as_bool()).unwrap_or(false)
                    && c.get("name")
                        .and_then(|v| v.as_str())
                        .map(|n| n.ends_with(&format!("\\{name}")))
                        .unwrap_or(false)
            });
            let dbs = s.get("databases").and_then(|v| v.as_array()).map(|a| a.len()).unwrap_or(0) as f64;
            (name, holds_active, dbs)
        })
        .collect();
    order.sort_by(|a, b| a.1.cmp(&b.1).then(a.2.partial_cmp(&b.2).unwrap_or(std::cmp::Ordering::Equal)));

    let steps = json!([
        {"phase": "pre-flight", "text": "Close the change window in the ticket; confirm backups of all mailbox databases are complete (Veeam/VSS) and that both servers pass every gate below."},
        {"phase": "pre-flight", "text": "Tell users mail will pause for ~10-15 minutes while each server reboots; OWA should stay reachable through the surviving node."},
        {"phase": "per-server", "text": "Patch the node that holds only passive copies first (listed first). Apply the CU/SU, then reboot — Windows restart is the supported path for Exchange patches."},
        {"phase": "per-server", "text": "After reboot: MSExchangeIS, MSExchangeTransport, MSExchangeFrontEndTransport, MSExchangeRPC running; OWA returns 200/302; queue lengths back to 0; event log clear of 1022/4999/1018/1014."},
        {"phase": "between", "text": "Wait at least 15 minutes after the first node is back, confirm its copy shows Healthy with drained replay queue, then send/receive a test message across both servers before starting the second node."},
        {"phase": "post", "text": "Verify database mount state and content index state (Healthy) for every mounted database, and that transport queues across the org are empty."}
    ]);

    Json(json!({
        "configured": true,
        "ready": ready,
        "order": order.iter().map(|(n, _, _)| n.clone()).collect::<Vec<_>>(),
        "copies": copies,
        "gates": global,
        "servers": per_server,
        "steps": steps,
        "collected_at": collected,
    }))
    .into_response()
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
