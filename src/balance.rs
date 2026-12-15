//! Cluster load balancing (DRS-style) with affinity rules.
//!
//! GET  /api/balance/plan   -> recommended migrations (read-only)
//! POST /api/balance/apply  -> execute the current plan (audited, writes required)
//!
//! Design rules, deliberately conservative:
//!   * memory placement dominates (a live migration moves memory); CPU and network
//!     contribute a smaller weight, because they change minute to minute
//!   * GPU-passthrough VMs are never moved (they cannot live-migrate)
//!   * affinity/anti-affinity groups are hard constraints
//!   * nothing happens automatically unless BALANCE_AUTO=1
//!
//! Rules file (JSON, optional):
//!   { "anti_affinity": [[134, 101]], "affinity": [[100, 101]], "pinned": [134] }

use std::collections::{HashMap, HashSet};

use axum::{
    extract::State,
    http::StatusCode,
    response::{IntoResponse, Response},
    Json,
};
use serde::Serialize;
use serde_json::{json, Value};

use crate::App;

#[derive(Clone, Debug, Serialize)]
pub struct Move {
    pub vmid: u64,
    pub name: String,
    pub from: String,
    pub to: String,
    pub mem_gb: f64,
    pub reason: String,
}

#[derive(Clone, Debug)]
struct Vm {
    vmid: u64,
    name: String,
    node: String,
    vm_type: String,
    status: String,
    mem: f64,      // allocated bytes
    cpu_use: f64,  // 0..1
    net: f64,      // bytes/s in+out
    has_pci: bool,
}

#[derive(Clone, Debug, Default)]
struct Rules {
    anti_affinity: Vec<Vec<u64>>,
    affinity: Vec<Vec<u64>>,
    pinned: Vec<u64>,
}

fn rules() -> Rules {
    let Ok(path) = std::env::var("BALANCE_RULES_FILE") else { return Rules::default() };
    let Ok(text) = std::fs::read_to_string(&path) else { return Rules::default() };
    let Ok(v) = serde_json::from_str::<Value>(&text) else { return Rules::default() };
    let list = |k: &str| -> Vec<Vec<u64>> {
        v.get(k).and_then(|x| x.as_array()).map(|arr| {
            arr.iter().filter_map(|g| {
                g.as_array().map(|ids| ids.iter().filter_map(|i| i.as_u64()).collect::<Vec<_>>())
            }).filter(|g: &Vec<u64>| !g.is_empty()).collect()
        }).unwrap_or_default()
    };
    Rules {
        anti_affinity: list("anti_affinity"),
        affinity: list("affinity"),
        pinned: v.get("pinned").and_then(|x| x.as_array())
            .map(|a| a.iter().filter_map(|i| i.as_u64()).collect()).unwrap_or_default(),
    }
}

fn num(v: &Value, k: &str) -> f64 {
    v.get(k).and_then(|x| x.as_f64()).unwrap_or(0.0)
}

fn sstr(v: &Value, k: &str) -> String {
    v.get(k).and_then(|x| x.as_str()).unwrap_or("").to_string()
}

async fn collect(app: &App) -> Result<(Vec<Vm>, Vec<(String, f64, f64, f64)>), String> {
    let res = app.pve_json("/cluster/resources?type=vm").await.map_err(|e| e)?;
    let nodes = app.pve_json("/nodes").await.map_err(|e| e)?;

    let mut vms = Vec::new();
    for v in res.get("data").and_then(|d| d.as_array()).cloned().unwrap_or_default() {
        let vmid = num(&v, "vmid") as u64;
        let vm_type = sstr(&v, "type");
        // A config read decides GPU passthrough; failure fails closed (never move).
        let cfg = app
            .pve_json(&format!("/nodes/{}/{}/{}/config", sstr(&v, "node"), vm_type, vmid))
            .await
            .ok();
        let has_pci = cfg
            .and_then(|c| c.get("data").cloned())
            .and_then(|d| d.as_object().cloned())
            .map(|o| o.keys().any(|k| k.starts_with("hostpci")))
            .unwrap_or(true); // unreadable config -> treat as unmovable
        vms.push(Vm {
            vmid,
            name: sstr(&v, "name"),
            node: sstr(&v, "node"),
            vm_type,
            status: sstr(&v, "status"),
            mem: num(&v, "maxmem"),
            cpu_use: num(&v, "cpu"),
            net: num(&v, "netin") + num(&v, "netout"),
            has_pci,
        });
    }

    let mut nodes_out = Vec::new();
    for n in nodes.get("data").and_then(|d| d.as_array()).cloned().unwrap_or_default() {
        let name = sstr(&n, "node");
        if name.is_empty() || sstr(&n, "status") != "online" {
            continue;
        }
        // Node network RATE from rrddata (bytes/s). The `netin/netout` fields in
        // cluster/resources are cumulative counters since boot and must not be
        // used as a load signal.
        let net_rate = match app
            .pve_json(&format!("/nodes/{name}/rrddata?timeframe=hour&cf=AVERAGE"))
            .await
        {
            Ok(v) => v.get("data").and_then(|d| d.as_array())
                .and_then(|a| a.last())
                .map(|p| num(p, "netin") + num(p, "netout"))
                .unwrap_or(0.0),
            Err(_) => 0.0,
        };
        nodes_out.push((name, num(&n, "maxmem"), num(&n, "mem"), net_rate));
    }
    Ok((vms, nodes_out))
}

/// Node load = 0.7 * memory allocation ratio + 0.2 * cpu usage + 0.1 * network.
fn node_scores(vms: &[Vm], nodes: &[(String, f64, f64, f64)]) -> HashMap<String, (f64, f64, f64, f64)> {
    let mut out = HashMap::new();
    for (name, maxmem, usedmem, net_rate) in nodes {
        let mem_alloc: f64 = vms.iter().filter(|v| &v.node == name).map(|v| v.mem).sum();
        let mem_ratio = if *maxmem > 0.0 { (usedmem.max(mem_alloc)) / maxmem } else { 0.0 };
        let cpu: f64 = vms.iter().filter(|v| &v.node == name).map(|v| v.cpu_use).sum();
        // Normalise the node's measured rate against a 10 GbE member (~1.25 GB/s).
        let net = (*net_rate / 1.25e9).min(1.0);
        out.insert(name.clone(), (mem_ratio, cpu, net, 0.7 * mem_ratio + 0.2 * cpu + 0.1 * net));
    }
    out
}

pub async fn plan(State(app): State<App>) -> Response {
    match build_plan(&app).await {
        Ok(v) => Json(v).into_response(),
        Err(e) => (StatusCode::BAD_GATEWAY, Json(json!({"error": e}))).into_response(),
    }
}

async fn build_plan(app: &App) -> Result<Value, String> {
    let (vms, nodes) = collect(app).await?;
    let rules = rules();
    let max_moves: usize = std::env::var("BALANCE_MAX_MOVES").ok().and_then(|v| v.parse().ok()).unwrap_or(3);
    let threshold: f64 = std::env::var("BALANCE_THRESHOLD").ok().and_then(|v| v.parse().ok()).unwrap_or(0.15);

    let mut scores = node_scores(&vms, &nodes);
    let mut placed: HashMap<String, Vec<u64>> = HashMap::new(); // node -> vmids after planning
    for v in &vms {
        placed.entry(v.node.clone()).or_default().push(v.vmid);
    }

    let mut moves: Vec<Move> = Vec::new();
    let mut skipped: Vec<Value> = Vec::new();

    for _ in 0..max_moves {
        let (hi_node, hi_score) = scores.iter().max_by(|a, b| a.1 .3.partial_cmp(&b.1 .3).unwrap()).map(|(n, s)| (n.clone(), s.3)).unwrap();
        let (lo_node, lo_score) = scores.iter().min_by(|a, b| a.1 .3.partial_cmp(&b.1 .3).unwrap()).map(|(n, s)| (n.clone(), s.3)).unwrap();
        if hi_score - lo_score < threshold {
            break;
        }
        // Candidate: largest movable VM on the busiest node whose move helps.
        let mut best: Option<(Vm, f64)> = None;
        for v in vms.iter().filter(|v| v.node == hi_node && !v.has_pci && v.status == "running") {
            if rules.pinned.contains(&v.vmid) {
                continue;
            }
            // A VM chosen in an earlier iteration is already planned onto the
            // low node; never propose the same move twice.
            if !placed.get(&hi_node).map(|l| l.contains(&v.vmid)).unwrap_or(false) {
                continue;
            }
            // anti-affinity: target must not already host a conflicting VM
            let conflict = rules.anti_affinity.iter().any(|g| {
                g.contains(&v.vmid) && g.iter().any(|other| placed.get(&lo_node).map(|l| l.contains(other)).unwrap_or(false))
            });
            if conflict {
                skipped.push(json!({"vmid": v.vmid, "name": v.name, "reason": "anti-affinity rule"}));
                continue;
            }
            // affinity: if this VM belongs to an affinity group, only move to a node
            // that already hosts another member (or keep it put)
            let group_ok = !rules.affinity.iter().any(|g| {
                g.contains(&v.vmid) && !g.iter().any(|o| o != &v.vmid && placed.get(&lo_node).map(|l| l.contains(o)).unwrap_or(false))
            });
            if !group_ok {
                skipped.push(json!({"vmid": v.vmid, "name": v.name, "reason": "affinity rule requires a group member on target"}));
                continue;
            }
            let gain = v.mem / 2f64.powi(30);
            if best.as_ref().map(|(_, g)| gain > *g).unwrap_or(true) {
                best = Some((v.clone(), gain));
            }
        }
        let Some((vm, gain)) = best else { break };

        placed.get_mut(&hi_node).map(|l| l.retain(|id| *id != vm.vmid));
        placed.entry(lo_node.clone()).or_default().push(vm.vmid);
        if let Some(s) = scores.get_mut(&hi_node) { s.0 -= vm.mem / nodes.iter().find(|n| n.0 == hi_node).map(|n| n.1).unwrap_or(1.0); }
        if let Some(s) = scores.get_mut(&lo_node) { s.0 += vm.mem / nodes.iter().find(|n| n.0 == lo_node).map(|n| n.1).unwrap_or(1.0); }
        // Recompute composite scores from the PLANNED placement, not the live
        // one: `vms` still records each VM's original node, so summing it here
        // left the busiest node's ratio unchanged and the loop proposed the
        // same move on every iteration.
        for (name, maxmem, _, _) in &nodes {
            if let Some(s) = scores.get_mut(name) {
                let placed_ids = placed.get(name).cloned().unwrap_or_default();
                let alloc: f64 = vms
                    .iter()
                    .filter(|v| placed_ids.contains(&v.vmid))
                    .map(|v| v.mem)
                    .sum();
                let mem_ratio = if *maxmem > 0.0 { alloc / *maxmem } else { 0.0 };
                s.0 = mem_ratio;
                s.3 = 0.7 * mem_ratio + 0.2 * s.1 + 0.1 * s.2.min(1.0);
            }
        }
        moves.push(Move {
            vmid: vm.vmid,
            name: vm.name,
            from: hi_node,
            to: lo_node,
            mem_gb: gain,
            reason: format!("move {} GB from {:.0}% to relieve the busiest node", gain, hi_score * 100.0),
        });
    }

    let node_view: Vec<Value> = nodes.iter().map(|(n, maxmem, used, _)| {
        let s = scores.get(n).cloned().unwrap_or((0.0, 0.0, 0.0, 0.0));
        json!({"node": n, "mem_pct": s.0 * 100.0, "cpu_pct": s.1 * 100.0,
               "net_mbps": s.2 * 1250.0, "score": s.3, "total_gb": maxmem / 2f64.powi(30),
               "used_gb": used / 2f64.powi(30)})
    }).collect();

    Ok(json!({
        "moves": moves,
        "skipped": skipped,
        "nodes": node_view,
        "threshold": threshold,
        "auto": std::env::var("BALANCE_AUTO").map(|v| v == "1").unwrap_or(false),
    }))
}

pub async fn apply(State(app): State<App>, headers: axum::http::HeaderMap) -> Response {
    if !app.cfg.allow_write {
        return (StatusCode::FORBIDDEN, Json(json!({"error": "writes disabled"}))).into_response();
    }
    let actor = crate::actor_of(&headers);
    let plan = match build_plan(&app).await {
        Ok(p) => p,
        Err(e) => return (StatusCode::BAD_GATEWAY, Json(json!({"error": e}))).into_response(),
    };
    let moves = plan.get("moves").and_then(|m| m.as_array()).cloned().unwrap_or_default();
    let mut done = Vec::new();
    for m in moves {
        let vmid = m.get("vmid").and_then(|v| v.as_u64()).unwrap_or(0);
        let from = m.get("from").and_then(|v| v.as_str()).unwrap_or("").to_string();
        let to = m.get("to").and_then(|v| v.as_str()).unwrap_or("").to_string();
        if vmid == 0 || from.is_empty() || to.is_empty() {
            continue;
        }
        let path = format!("/nodes/{from}/qemu/{vmid}/migrate");
        let body = format!("target={}&online=1", urlencoding::encode(&to));
        let res = app.pve_post_task(&path, Some(body)).await;
        app.audit(&actor, "BALANCE", &format!("/nodes/{from}/qemu/{vmid}/migrate"),
                  if res.is_ok() { 200 } else { 500 }, &format!("{from} -> {to}"));
        done.push(json!({"vmid": vmid, "from": from, "to": to, "ok": res.is_ok(), "error": res.err()}));
    }
    Json(json!({"applied": done})).into_response()
}
