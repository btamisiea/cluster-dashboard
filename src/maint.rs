//! Maintenance orchestration for the Rust front-end.
//!
//! GET  /api/maint/plan/:node    -> JSON plan (read-only)
//! POST /api/maint/execute/:node -> run migrations/shutdowns (requires PVE_ALLOW_WRITE)
//!
//! Rules: migrate every VM off the host, balancing allocated memory across the
//! remaining online nodes; shut down VMs with hostpci passthrough (they cannot
//! live-migrate); all transfers run over the cluster migration network.

use std::collections::HashMap;
use std::time::Duration;

use axum::{
    extract::{Path, State},
    http::StatusCode,
    response::{IntoResponse, Response},
    Json,
};
use serde::Serialize;
use serde_json::{json, Value};

use crate::App;

#[derive(Serialize, Clone)]
pub struct PlannedVm {
    pub vmid: u64,
    pub name: String,
    pub vm_type: String,
    pub status: String,
    pub mem: u64,
    pub target: String,
}

#[derive(Serialize, Clone)]
pub struct ShutdownVm {
    pub vmid: u64,
    pub name: String,
    pub vm_type: String,
    pub reason: String,
}

#[derive(Serialize)]
pub struct PlanResponse {
    pub host: String,
    pub vms: Vec<PlannedVm>,
    pub shutdowns: Vec<ShutdownVm>,
    pub excluded: Vec<Value>,
    pub targets: Vec<Value>,
    pub warnings: Vec<String>,
}

impl App {
    pub(crate) async fn pve_json(&self, path: &str) -> Result<Value, String> {
        let resp = self
            .forward(reqwest::Method::GET, path, None, None, None)
            .await
            .map_err(|(_, m)| m)?;
        let bytes = axum::body::to_bytes(resp.into_body(), 32 * 1024 * 1024)
            .await
            .map_err(|e| e.to_string())?;
        serde_json::from_slice::<Value>(&bytes).map_err(|e| e.to_string())
    }

    /// Ask PVE to run a task and wait for it to finish. Returns Ok(()) only on OK exit.
    pub(crate) async fn pve_post_task(&self, path: &str, form: Option<String>) -> Result<(), String> {
        let body = form.map(|f| axum::body::Bytes::from(f));
        let resp = self
            .forward(reqwest::Method::POST, path, None, body, None)
            .await
            .map_err(|(_, m)| m)?;
        let bytes = axum::body::to_bytes(resp.into_body(), 1024 * 1024)
            .await
            .map_err(|e| e.to_string())?;
        let v: Value = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
        let upid = v.get("data").and_then(|d| d.as_str()).unwrap_or_default().to_string();
        if upid.is_empty() {
            return Err(format!("no task returned: {v}"));
        }
        for _ in 0..1800 {
            tokio::time::sleep(Duration::from_millis(1500)).await;
            let st = self
                .pve_json(&format!("/nodes/{}/tasks/{}/status", node_of_upid(&upid), urlencode(&upid)))
                .await?;
            let data = st.get("data").cloned().unwrap_or(Value::Null);
            let status = data.get("status").and_then(|s| s.as_str()).unwrap_or("running");
            if status != "running" {
                let exit = data.get("exitstatus").and_then(|s| s.as_str()).unwrap_or("");
                return if exit.is_empty() || exit.eq_ignore_ascii_case("OK") || exit.starts_with("WARNINGS") {
                    Ok(())
                } else {
                    Err(format!("{upid}: {exit}"))
                };
            }
        }
        Err(format!("{upid}: still running after 45 min"))
    }

    /// POST that returns a JSON body directly (apt/update answers with a list,
    /// not a task UPID).
    pub(crate) async fn pve_post_json(&self, path: &str, form: Option<String>) -> Result<Value, String> {
        let body = form.map(|f| axum::body::Bytes::from(f));
        let resp = self
            .forward(reqwest::Method::POST, path, None, body, None)
            .await
            .map_err(|(_, m)| m)?;
        let bytes = axum::body::to_bytes(resp.into_body(), 32 * 1024 * 1024)
            .await
            .map_err(|e| e.to_string())?;
        Ok(serde_json::from_slice::<Value>(&bytes).unwrap_or(Value::Null))
    }
}

fn urlencode(s: &str) -> String {
    urlencoding::encode(s).into_owned()
}

/// UPID format: UPID:<node>:<pid>:<pstart>:<starttime>:<type>:<id>:<user>:
fn node_of_upid(upid: &str) -> String {
    upid.split(':').nth(1).unwrap_or("prox1").to_string()
}

fn num(v: &Value, key: &str) -> u64 {
    v.get(key).and_then(|x| x.as_u64()).unwrap_or(0)
}

fn sstr(v: &Value, key: &str) -> String {
    v.get(key).and_then(|x| x.as_str()).unwrap_or("").to_string()
}

pub async fn plan(State(app): State<App>, Path(host): Path<String>) -> Response {
    match build_plan(&app, &host).await {
        Ok(p) => Json(p).into_response(),
        Err(e) => (StatusCode::BAD_GATEWAY, Json(json!({"error": e}))).into_response(),
    }
}

async fn build_plan(app: &App, host: &str) -> Result<PlanResponse, String> {
    let vms = app.pve_json("/cluster/resources?type=vm").await?;
    let nodes = app.pve_json("/nodes").await?;
    let vms = vms.get("data").and_then(|d| d.as_array()).cloned().unwrap_or_default();
    let nodes = nodes.get("data").and_then(|d| d.as_array()).cloned().unwrap_or_default();

    if !vms.iter().any(|v| sstr(v, "node") == host) && !nodes.iter().any(|n| sstr(n, "node") == host) {
        return Err(format!("unknown host {host}"));
    }

    let host_vms: Vec<Value> = vms.iter().filter(|v| sstr(v, "node") == host).cloned().collect();

    // Config lookup decides GPU passthrough. A failed lookup fails CLOSED (never
    // migrated, never shut down on a read error).
    let mut shutdowns = Vec::new();
    let mut excluded = Vec::new();
    let mut migratable: Vec<Value> = Vec::new();
    for vm in host_vms {
        let vmid = num(&vm, "vmid");
        let vm_type = sstr(&vm, "type");
        let cfg = app
            .pve_json(&format!("/nodes/{host}/{vm_type}/{vmid}/config"))
            .await;
        let data = match cfg {
            Ok(v) => v.get("data").cloned().unwrap_or(Value::Null),
            Err(_) => Value::Null,
        };
        let has_pci = data
            .as_object()
            .map(|o| o.keys().any(|k| k.starts_with("hostpci")))
            .unwrap_or(false);
        if data.is_null() {
            excluded.push(json!({"vmid": vmid, "name": sstr(&vm, "name"), "reason": "config unavailable"}));
            continue;
        }
        if has_pci {
            excluded.push(json!({"vmid": vmid, "name": sstr(&vm, "name"), "reason": "GPU passthrough"}));
            if sstr(&vm, "status") == "running" {
                shutdowns.push(ShutdownVm {
                    vmid,
                    name: sstr(&vm, "name"),
                    vm_type: vm_type.clone(),
                    reason: "GPU passthrough".into(),
                });
            }
            continue;
        }
        migratable.push(vm);
    }

    // Balance on ALLOCATED memory (maxmem), largest first, onto the least-used target.
    migratable.sort_by(|a, b| num(b, "maxmem").cmp(&num(a, "maxmem")));
    let mut targets: Vec<(String, u64, u64)> = nodes
        .iter()
        .filter(|n| sstr(n, "node") != host && sstr(n, "status") == "online")
        .map(|n| (sstr(n, "node"), num(n, "maxmem"), num(n, "mem")))
        .collect();

    let mut warnings = Vec::new();
    let mut planned = Vec::new();
    for vm in migratable {
        let need = {
            let alloc = num(&vm, "maxmem");
            if alloc > 0 { alloc } else { num(&vm, "mem") }
        };
        if targets.is_empty() {
            warnings.push(format!("no online target host for {}", sstr(&vm, "name")));
            continue;
        }
        targets.sort_by_key(|t| t.2);
        let (mut node, maxmem, mut assigned) = targets[0].clone();
        if maxmem.saturating_sub(assigned) < need {
            if let Some(fit) = targets
                .iter()
                .filter(|t| t.1.saturating_sub(t.2) >= need)
                .min_by_key(|t| t.2)
                .cloned()
            {
                node = fit.0;
                assigned = fit.2;
            } else {
                warnings.push(format!("{} does not fit cleanly; {} will be overcommitted",
                    sstr(&vm, "name"), node));
            }
        }
        if let Some(t) = targets.iter_mut().find(|t| t.0 == node) {
            t.2 = t.2.saturating_add(need);
        }
        planned.push(PlannedVm {
            vmid: num(&vm, "vmid"),
            name: sstr(&vm, "name"),
            vm_type: sstr(&vm, "type"),
            status: sstr(&vm, "status"),
            mem: need,
            target: node,
        });
    }

    let target_view: Vec<Value> = targets
        .iter()
        .map(|(n, max, assigned)| json!({"node": n, "maxmem": max, "assigned": assigned,
                                          "free_after": max.saturating_sub(*assigned)}))
        .collect();

    Ok(PlanResponse { host: host.into(), vms: planned, shutdowns, excluded, targets: target_view, warnings })
}

pub async fn execute(State(app): State<App>, Path(host): Path<String>, headers: axum::http::HeaderMap) -> Response {
    let actor = crate::actor_of(&headers);
    if !app.cfg.allow_write {
        return (StatusCode::FORBIDDEN, Json(json!({"error": "writes disabled (PVE_ALLOW_WRITE=0)"}))).into_response();
    }
    let plan = match build_plan(&app, &host).await {
        Ok(p) => p,
        Err(e) => return (StatusCode::BAD_GATEWAY, Json(json!({"error": e}))).into_response(),
    };

    // Diagnostics: capture host uptime before/after so an interruption (host
    // rebooted or node went away mid-run) is reported instead of looking like
    // a set of unexplained migration errors.
    let uptime_before = app
        .pve_json(&format!("/nodes/{host}/status"))
        .await
        .ok()
        .and_then(|v| v.get("data").and_then(|d| d.get("uptime")).and_then(|u| u.as_u64()))
        .unwrap_or(0);
    let started = std::time::SystemTime::now();

    let mut handles = Vec::new();
    for vm in plan.vms.clone() {
        let app2 = app.clone();
        let host2 = host.clone();
        handles.push(tokio::spawn(async move {
            let online = if vm.status == "running" { "1" } else { "0" };
            let path = format!("/nodes/{}/{}/{}/migrate", host2, vm.vm_type, vm.vmid);
            let form = format!("target={}&online={}", urlencode(&vm.target), online);
            (vm.vmid, "migrate", app2.pve_post_task(&path, Some(form)).await)
        }));
    }
    for vm in plan.shutdowns.clone() {
        let app2 = app.clone();
        let host2 = host.clone();
        handles.push(tokio::spawn(async move {
            let path = format!("/nodes/{}/{}/{}/status/shutdown", host2, vm.vm_type, vm.vmid);
            (vm.vmid, "shutdown", app2.pve_post_task(&path, Some(String::new())).await)
        }));
    }

    let mut results = Vec::new();
    for h in handles {
        if let Ok((vmid, action, res)) = h.await {
            results.push(json!({"vmid": vmid, "action": action,
                                "ok": res.is_ok(), "error": res.err()}));
        }
    }

    // Drain check: anything still running on the host blocks the patch step.
    let after = app.pve_json("/cluster/resources?type=vm").await.unwrap_or(Value::Null);
    let still: Vec<Value> = after
        .get("data")
        .and_then(|d| d.as_array())
        .map(|a| a.iter()
            .filter(|v| sstr(v, "node") == host && sstr(v, "status") == "running")
            .map(|v| json!({"vmid": num(v, "vmid"), "name": sstr(v, "name")}))
            .collect())
        .unwrap_or_default();

    let drained = still.is_empty();
    let uptime_after = app
        .pve_json(&format!("/nodes/{host}/status"))
        .await
        .ok()
        .and_then(|v| v.get("data").and_then(|d| d.get("uptime")).and_then(|u| u.as_u64()))
        .unwrap_or(uptime_before);
    let failed = results.iter().filter(|r| r.get("ok").and_then(|o| o.as_bool()) == Some(false)).count();
    let interrupted = failed > 0 && uptime_after < uptime_before;
    let diagnosis = if interrupted {
        "host rebooted or became unreachable during the run; remaining actions were aborted — re-plan after the host is back".to_string()
    } else if !drained {
        format!("{} VM(s) still running on {host}; patch step is blocked", still.len())
    } else if failed > 0 {
        format!("{failed} action(s) failed; see results for the PVE task errors")
    } else {
        "all planned actions completed and the host is drained".to_string()
    };
    let run = json!({
        "started": started.duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0),
        "drained": drained,
        "interrupted": interrupted,
        "failed": failed,
        "uptime_before": uptime_before,
        "uptime_after": uptime_after,
        "still_running": still,
        "results": results,
        "diagnosis": diagnosis,
    });
    if let Ok(mut m) = last_runs().lock() {
        m.insert(host.clone(), run.clone());
    }
    app.audit(&actor, "EXECUTE", &format!("/nodes/{host}/maintenance"),
              if drained && !interrupted { 200 } else { 409 },
              &format!("{} action(s), {} failed, interrupted={interrupted}", run["results"].as_array().map(|a| a.len()).unwrap_or(0), failed));
    Json(json!({
        "host": host.clone(),
        "drained": drained,
        "interrupted": interrupted,
        "still_running": run["still_running"].clone(),
        "results": run["results"].clone(),
        "diagnosis": diagnosis,
        "uptime_before": uptime_before,
        "uptime_after": uptime_after,
    }))
    .into_response()
}

#[allow(dead_code)]
fn _unused(_: HashMap<String, String>) {}

// ------------------------------------------------------------ host updates
//
// GET  /api/maint/updates/:node  -> cached apt update list (read-only)
// POST /api/maint/updates/:node  -> refresh the apt index and return the list
// POST /api/maint/upgrade/:node  -> run the upgrade task, report reboot need
// POST /api/maint/reboot/:node   -> schedule a node reboot
// GET  /api/maint/last/:node     -> diagnostics of the last maintenance run

use std::sync::{Mutex, OnceLock};

fn last_runs() -> &'static Mutex<HashMap<String, Value>> {
    static L: OnceLock<Mutex<HashMap<String, Value>>> = OnceLock::new();
    L.get_or_init(|| Mutex::new(HashMap::new()))
}

fn reboot_required(pkgs: &Value) -> bool {
    // PVE marks a reboot as pending when the running kernel differs from the
    // installed one, or core libraries were upgraded. These prefixes cover the
    // practical cases without depending on needrestart being installed.
    const MARKERS: [&str; 8] = [
        "pve-kernel", "proxmox-kernel", "linux-image", "linux-headers",
        "systemd", "libc6", "pve-manager", "proxmox-ve",
    ];
    pkgs.get("data")
        .and_then(|d| d.as_array())
        .map(|arr| {
            arr.iter().any(|p| {
                let name = sstr(p, "Package").to_lowercase();
                MARKERS.iter().any(|m| name.starts_with(m))
            })
        })
        .unwrap_or(false)
}

pub async fn updates_list(State(app): State<App>, Path(node): Path<String>) -> Response {
    match app.pve_json(&format!("/nodes/{node}/apt/update")).await {
        Ok(v) => Json(json!({"node": node, "updates": v.get("data").cloned().unwrap_or(Value::Null), "reboot_required": reboot_required(&v)})).into_response(),
        Err(e) => (StatusCode::BAD_GATEWAY, Json(json!({"error": e}))).into_response(),
    }
}

pub async fn updates_scan(State(app): State<App>, Path(node): Path<String>) -> Response {
    // PVE's POST /apt/update starts an `aptupdate` task; wait for it, then read
    // the refreshed package list (GET /apt/update).
    if let Err(e) = app.pve_post_task(&format!("/nodes/{node}/apt/update"), Some(String::new())).await {
        return (StatusCode::BAD_GATEWAY, Json(json!({"error": e}))).into_response();
    }
    match app.pve_json(&format!("/nodes/{node}/apt/update")).await {
        Ok(v) => Json(json!({"node": node, "updates": v.get("data").cloned().unwrap_or(Value::Null), "reboot_required": reboot_required(&v)})).into_response(),
        Err(e) => (StatusCode::BAD_GATEWAY, Json(json!({"error": e}))).into_response(),
    }
}

pub async fn updates_apply(State(app): State<App>, Path(node): Path<String>, headers: axum::http::HeaderMap) -> Response {
    let actor = crate::actor_of(&headers);
    if !app.cfg.allow_write {
        return (StatusCode::FORBIDDEN, Json(json!({"error": "writes disabled (PVE_ALLOW_WRITE=0)"}))).into_response();
    }
    let before = app.pve_json(&format!("/nodes/{node}/apt/update")).await.unwrap_or(Value::Null);
    if before.get("data").and_then(|d| d.as_array()).map(|a| a.is_empty()).unwrap_or(false) {
        return Json(json!({"node": node, "ok": true, "message": "already up to date", "reboot_required": false})).into_response();
    }
    let res = app.pve_post_task(&format!("/nodes/{node}/apt/upgrade"), Some(String::new())).await;
    let after = app.pve_json(&format!("/nodes/{node}/apt/update")).await.unwrap_or(Value::Null);
    let pending = after.get("data").and_then(|d| d.as_array()).map(|a| a.len()).unwrap_or(0);
    let reboot = reboot_required(&before);
    app.audit(&actor, "EXECUTE", &format!("/nodes/{node}/apt/upgrade"),
              if res.is_ok() { 200 } else { 500 },
              &format!("pending after={pending} reboot_required={reboot}"));
    Json(json!({
        "node": node,
        "ok": res.is_ok(),
        "error": res.err(),
        "upgraded": before.get("data").cloned().unwrap_or(Value::Null),
        "pending_after": pending,
        "reboot_required": reboot,
    }))
    .into_response()
}

pub async fn node_reboot(State(app): State<App>, Path(node): Path<String>, headers: axum::http::HeaderMap) -> Response {
    let actor = crate::actor_of(&headers);
    if !app.cfg.allow_write {
        return (StatusCode::FORBIDDEN, Json(json!({"error": "writes disabled (PVE_ALLOW_WRITE=0)"}))).into_response();
    }
    let res = app
        .pve_post_json(&format!("/nodes/{node}/status"), Some("command=reboot".into()))
        .await;
    app.audit(&actor, "EXECUTE", &format!("/nodes/{node}/reboot"),
              if res.is_ok() { 200 } else { 500 }, "");
    match res {
        Ok(_) => Json(json!({"node": node, "ok": true})).into_response(),
        Err(e) => (StatusCode::BAD_GATEWAY, Json(json!({"error": e}))).into_response(),
    }
}

pub async fn last_run(State(_app): State<App>, Path(node): Path<String>) -> Response {
    let v = last_runs()
        .lock()
        .ok()
        .and_then(|m| m.get(&node).cloned())
        .unwrap_or(Value::Null);
    if v.is_null() {
        Json(json!({"node": node, "has_run": false})).into_response()
    } else {
        Json(json!({"node": node, "has_run": true, "run": v})).into_response()
    }
}
