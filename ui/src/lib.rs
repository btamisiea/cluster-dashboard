//! Cluster dashboard UI — Rust/WASM (Leptos, client side).
//!
//! Vertical slice: host overview, right-click host menu, maintenance plan and
//! execute. All cluster orchestration lives in the Rust gateway
//! (`/api/maint/plan/:node`, `/api/maint/execute/:node`); this layer only
//! renders and sends requests.

use leptos::prelude::*;
use serde::Deserialize;
use wasm_bindgen::JsCast;

#[derive(Deserialize, Clone, Debug, PartialEq)]
struct NodeInfo {
    node: String,
    status: String,
    maxmem: u64,
    mem: u64,
    #[serde(default)]
    cpu: f64,
}

#[derive(Deserialize, Clone, Debug)]
struct NodesResp {
    data: Vec<NodeInfo>,
}

#[derive(Deserialize, Clone, Debug)]
struct VmInfo {
    vmid: u64,
    #[serde(default)]
    name: String,
    #[serde(default)]
    node: String,
    #[serde(default)]
    status: String,
    #[serde(default, rename = "type")]
    vm_type: String,
    #[serde(default)]
    maxmem: u64,
    #[serde(default)]
    mem: u64,
    #[serde(default)]
    cpu: f64,
    #[serde(default)]
    uptime: u64,
}

#[derive(Deserialize, Clone, Debug)]
struct VmsResp {
    data: Vec<VmInfo>,
}

#[derive(Deserialize, Clone, Debug)]
struct TaskInfo {
    #[serde(default)]
    upid: String,
    #[serde(default)]
    node: String,
    #[serde(default, rename = "type")]
    task_type: String,
    #[serde(default)]
    status: String,
    #[serde(default)]
    starttime: f64,
    #[serde(default)]
    user: String,
}

#[derive(Deserialize, Clone, Debug)]
struct GpuDevice {
    #[serde(default)]
    id: String,
    #[serde(default)]
    vendor: String,
    #[serde(default)]
    device: String,
}

#[derive(Deserialize, Clone, Debug)]
struct TrendsResp {
    node: String,
    #[serde(default)]
    points: Vec<[f64; 4]>,
    #[serde(default)]
    mem_total: f64,
    #[serde(default)]
    cores: f64,
    #[serde(default)]
    gpu_devices: Vec<GpuDevice>,
}

#[derive(Deserialize, Clone, Debug)]
struct AlertRow {
    #[serde(default)] key: String,
    #[serde(default)] severity: String,
    #[serde(default)] title: String,
    #[serde(default)] detail: String,
    #[serde(default)] ts: f64,
}

#[derive(Deserialize, Clone, Debug)]
struct AlertsResp {
    #[serde(default)] data: Vec<AlertRow>,
}

#[derive(Deserialize, Clone, Debug)]
struct AuditRow {
    #[serde(default)] ts: f64,
    #[serde(default)] actor: String,
    #[serde(default)] method: String,
    #[serde(default)] path: String,
    #[serde(default)] status: u16,
}

#[derive(Deserialize, Clone, Debug)]
struct AuditResp {
    #[serde(default)] data: Vec<AuditRow>,
}

#[derive(Deserialize, Clone, Debug)]
struct TasksResp {
    data: Vec<TaskInfo>,
}

fn spark_points(series: &[[f64; 4]], col: usize, max: f64) -> String {
    let n = series.len();
    if n < 2 {
        return String::new();
    }
    let m = if max <= 0.0 { 1.0 } else { max };
    series.iter().enumerate().map(|(i, p)| {
        let x = i as f64 / (n - 1) as f64 * 260.0;
        let y = 60.0 - (p[col] / m).clamp(0.0, 1.0) * 58.0;
        format!("{x:.1},{y:.1}")
    }).collect::<Vec<_>>().join(" ")
}

/// Like `spark_points`, but over an explicit visible window so a series that
/// only moves a few percent (memory hovering at 37–40 %) still shows its shape.
fn spark_points_range(series: &[[f64; 4]], col: usize, lo: f64, hi: f64) -> String {
    let n = series.len();
    if n < 2 || hi <= lo {
        return String::new();
    }
    series.iter().enumerate().map(|(i, p)| {
        let x = i as f64 / (n - 1) as f64 * 260.0;
        let y = 60.0 - ((p[col] - lo) / (hi - lo)).clamp(0.0, 1.0) * 58.0;
        format!("{x:.1},{y:.1}")
    }).collect::<Vec<_>>().join(" ")
}

/// Hand a host's 24 h series to the Chart.js bridge in `index.html`.
/// Retries on the next frame while the canvas or the library is still loading.
fn render_trend_chart(id: String, payload: String) {
    render_trend_chart_try(id, payload, 0);
}

fn prune_trend_charts(live: Vec<String>) {
    let Some(win) = web_sys::window() else { return };
    let Ok(bridge) = js_sys::Reflect::get(&win, &wasm_bindgen::JsValue::from_str("btChart")) else { return };
    let Ok(f) = js_sys::Reflect::get(&bridge, &wasm_bindgen::JsValue::from_str("prune")) else { return };
    let Some(func) = f.dyn_ref::<js_sys::Function>() else { return };
    let keep = serde_json::to_string(&live).unwrap_or_else(|_| "[]".into());
    let _ = func.call1(&bridge, &wasm_bindgen::JsValue::from_str(&keep));
}

fn render_trend_chart_try(id: String, payload: String, attempt: u32) {
    if let Some(win) = web_sys::window() {
        let bridge = js_sys::Reflect::get(&win, &wasm_bindgen::JsValue::from_str("btChart"))
            .ok()
            .filter(|v| !v.is_undefined() && !v.is_null());
        if let Some(bridge) = bridge {
            if let Ok(render) = js_sys::Reflect::get(&bridge, &wasm_bindgen::JsValue::from_str("render")) {
                if let Some(func) = render.dyn_ref::<js_sys::Function>() {
                    let id = wasm_bindgen::JsValue::from_str(&id);
                    let payload = wasm_bindgen::JsValue::from_str(&payload);
                    let _ = func.call2(&bridge, &id, &payload);
                    return;
                }
            }
        }
        if attempt < 60 {
            let cb = wasm_bindgen::closure::Closure::once(move || {
                render_trend_chart_try(id, payload, attempt + 1);
            });
            let _ = win.request_animation_frame(cb.as_ref().unchecked_ref());
            cb.forget();
        }
    }
}

fn peak(series: &[[f64; 4]], col: usize) -> f64 {
    series.iter().map(|p| p[col]).fold(0.0, f64::max)
}

fn ago(epoch_secs: f64) -> String {
    if epoch_secs <= 0.0 {
        return "—".into();
    }
    let now = js_sys::Date::now() / 1000.0;
    let d = (now - epoch_secs).max(0.0) as u64;
    if d < 60 { format!("{d}s ago") }
    else if d < 3600 { format!("{}m ago", d / 60) }
    else if d < 86400 { format!("{}h ago", d / 3600) }
    else { format!("{}d ago", d / 86400) }
}

fn secs(v: u64) -> String {
    let d = v / 86400;
    let h = (v % 86400) / 3600;
    if d > 0 { format!("{d}d {h}h") } else { format!("{h}h") }
}

#[derive(Deserialize, Clone, Debug)]
struct PlannedVm {
    vmid: u64,
    name: String,
    vm_type: String,
    status: String,
    mem: u64,
    target: String,
}

#[derive(Deserialize, Clone, Debug)]
struct ShutdownVm {
    vmid: u64,
    name: String,
    reason: String,
}

#[derive(Deserialize, Clone, Debug)]
struct TargetView {
    node: String,
    maxmem: u64,
    assigned: u64,
    free_after: u64,
}

#[derive(Deserialize, Clone, Debug)]
struct Plan {
    host: String,
    vms: Vec<PlannedVm>,
    shutdowns: Vec<ShutdownVm>,
    #[serde(default)]
    targets: Vec<TargetView>,
    #[serde(default)]
    warnings: Vec<String>,
}

#[derive(Deserialize, Clone, Debug)]
struct ExecResult {
    drained: bool,
    #[serde(default)]
    interrupted: bool,
    #[serde(default)]
    diagnosis: String,
    #[serde(default)]
    still_running: Vec<serde_json::Value>,
    #[serde(default)]
    results: Vec<serde_json::Value>,
}

/// Reserved layout slots: hosts added later fill these instead of reflowing the page.

fn gib(bytes: u64) -> String {
    format!("{:.1} GB", bytes as f64 / (1024.0 * 1024.0 * 1024.0))
}

fn jstr(v: &serde_json::Value, k: &str) -> String {
    v.get(k).and_then(|x| x.as_str()).unwrap_or("").to_string()
}

fn jnum(v: &serde_json::Value, k: &str) -> f64 {
    v.get(k).and_then(|x| x.as_f64()).unwrap_or(0.0)
}

async fn get_json<T: for<'de> Deserialize<'de>>(url: &str) -> Result<T, String> {
    let resp = gloo_net::http::Request::get(url)
        .send()
        .await
        .map_err(|e| e.to_string())?;
    let body = resp.text().await.map_err(|e| e.to_string())?;
    serde_json::from_str(&body).map_err(|e| format!("{e}: {body}"))
}

async fn post_json<T: for<'de> Deserialize<'de>>(url: &str) -> Result<T, String> {
    let resp = gloo_net::http::Request::post(url)
        .send()
        .await
        .map_err(|e| e.to_string())?;
    let body = resp.text().await.map_err(|e| e.to_string())?;
    serde_json::from_str(&body).map_err(|e| format!("{e}: {body}"))
}

async fn send_form(method: &str, url: &str, body: String) -> Result<(), String> {
    let req = match method {
        "PUT" => gloo_net::http::Request::put(url),
        "DELETE" => gloo_net::http::Request::delete(url),
        _ => gloo_net::http::Request::post(url),
    };
    let req = req.header("content-type", "application/x-www-form-urlencoded");
    let req = req.body(body).map_err(|e| e.to_string())?;
    let resp = req.send().await.map_err(|e| e.to_string())?;
    if resp.ok() { Ok(()) } else { Err(format!("HTTP {}: {}", resp.status(), resp.text().await.unwrap_or_default())) }
}

async fn post_form(url: &str, body: String) -> Result<(), String> {
    let resp = gloo_net::http::Request::post(url)
        .header("content-type", "application/x-www-form-urlencoded")
        .body(body)
        .map_err(|e| e.to_string())?
        .send()
        .await
        .map_err(|e| e.to_string())?;
    if resp.ok() {
        Ok(())
    } else {
        let text = resp.text().await.unwrap_or_default();
        Err(format!("HTTP {}: {}", resp.status(), text))
    }
}

/// Minimal VM identity kept for the context menu.
#[derive(Clone, Debug)]
struct VmMini {
    vmid: u64,
    name: String,
    node: String,
    vm_type: String,
    status: String,
}

#[component]
fn VmDetail(
    vm: VmMini,
    detail: RwSignal<Option<serde_json::Value>>,
    on_close: Callback<()>,
    on_enable: Callback<()>,
    on_start: Callback<()>,
    on_shutdown: Callback<()>,
    on_console: Callback<()>,
) -> impl IntoView {
    let running = vm.status == "running";
    let title = format!("{} ({}) — {}", vm.name, vm.vmid, vm.node);
    let pending = RwSignal::new(Vec::<serde_json::Value>::new());
    {
        let (n, t, v) = (vm.node.clone(), vm.vm_type.clone(), vm.vmid);
        Effect::new(move |_| {
            let path = format!("/api/pve/nodes/{n}/{t}/{v}/pending");
            leptos::task::spawn_local(async move {
                if let Ok(val) = get_json::<serde_json::Value>(&path).await {
                    pending.set(val.get("data").and_then(|d| d.as_array()).cloned().unwrap_or_default());
                }
            });
        });
    }
    view! {
        <div class="modal">
            <div class="dialog">
                <h2>{title}</h2>
                {move || match detail.get() {
                    None => view! { <p style="color:var(--dim)">"loading…"</p> }.into_any(),
                    Some(d) => {
                        let st = d.get("status").cloned().unwrap_or(serde_json::Value::Null);
                        let num = |k: &str| st.get(k).and_then(|x| x.as_f64()).unwrap_or(0.0);
                        let cpus = num("cpus");
                        let cpu_pct = num("cpu") * 100.0;
                        let (mem, maxmem) = (num("mem"), num("maxmem"));
                        let (disk, maxdisk) = (num("disk"), num("maxdisk"));
                        let (netin, netout) = (num("netin"), num("netout"));
                        let agent = d.get("agent").and_then(|a| a.as_str()).unwrap_or("unknown").to_string();
                        let agent_ok = agent == "running";
                        let mb = |b: f64| format!("{:.1} GB", b / (1024.0 * 1024.0 * 1024.0));
                        let mbs = |b: f64| format!("{:.2} MB/s", b / 1_000_000.0);
                        view! {
                            <table class="usage-table">
                                <tbody>
                                    <tr><th>"cpu"</th>
                                        <td>{format!("{cpus:.0} vCPU allocated · {cpu_pct:.1}% used · {:.1}% idle", (100.0 - cpu_pct).max(0.0))}</td></tr>
                                    <tr><th>"memory"</th>
                                        <td>{format!("{} used · {} available · of {} allocated",
                                            mb(mem), mb((maxmem - mem).max(0.0)), mb(maxmem))}</td></tr>
                                    <tr><th>"disk"</th>
                                        <td>{format!("{} used · {} free · of {}",
                                            mb(disk), mb((maxdisk - disk).max(0.0)), mb(maxdisk))}</td></tr>
                                    <tr><th>"network"</th>
                                        <td>{format!("in {} · out {}", mbs(netin), mbs(netout))}</td></tr>
                                    <tr><th>"guest agent"</th>
                                        <td>
                                            {agent.clone()}
                                            {(!agent_ok).then(|| view! {
                                                <button class="btn" style="margin-left:8px"
                                                    on:click=move |_| on_enable.run(())>"enable agent flag"</button>
                                            })}
                                        </td></tr>
                                </tbody>
                            </table>
                            <h3 style="font-size:13px;margin:14px 0 4px">"pending changes"</h3>
                            {move || {
                                // PVE returns every key with its current value; only rows carrying
                                // a `pending` (or `delete`) field are actually staged.
                                let rows: Vec<serde_json::Value> = pending.get().into_iter()
                                    .filter(|r| r.get("pending").is_some() || r.get("delete").is_some())
                                    .collect();
                                if rows.is_empty() {
                                    return view! {
                                        <p style="color:var(--dim);font-size:12px">"no staged changes — the config on disk matches the running definition"</p>
                                    }.into_any();
                                }
                                view! {
                                    <table class="usage-table">
                                        <thead><tr><th>"setting"</th><th>"current"</th><th>"staged"</th></tr></thead>
                                        <tbody>
                                            {rows.into_iter().map(|r| {
                                                let g = |k: &str| r.get(k).map(|x| match x {
                                                    serde_json::Value::String(v) => v.clone(),
                                                    other => other.to_string(),
                                                }).unwrap_or_default();
                                                let staged = if r.get("delete").is_some() {
                                                    "<delete>".to_string()
                                                } else { g("pending") };
                                                view! {
                                                    <tr>
                                                        <td>{g("key")}</td>
                                                        <td>{g("value")}</td>
                                                        <td>{staged}</td>
                                                    </tr>
                                                }
                                            }).collect_view()}
                                        </tbody>
                                    </table>
                                }.into_any()
                            }}
                            <p style="color:var(--dim);font-size:12px">
                                "staged changes are applied outside this view (the VM must be stopped or restarted for hardware changes)."</p>

                            <p style="color:var(--dim);font-size:12px">
                                "enabling the flag only tells Proxmox to talk to an agent; qemu-guest-agent must be installed inside the guest (virtio-win on Windows)."
                            </p>
                        }.into_any()
                    }
                }}
                <div class="actions">
                    {running.then(|| view! {
                        <button class="btn" on:click=move |_| on_shutdown.run(())>"shutdown"</button>
                    })}
                    {(!running).then(|| view! {
                        <button class="btn btn-primary" on:click=move |_| on_start.run(())>"start"</button>
                    })}
                    <button class="btn" on:click=move |_| on_console.run(())>"console"</button>
                    <button class="btn" on:click=move |_| on_close.run(())>"close"</button>
                </div>
            </div>
        </div>
    }
}

mod panels;

#[component]
fn App() -> impl IntoView {
    let nodes = RwSignal::new(Vec::<NodeInfo>::new());
    let vms = RwSignal::new(Vec::<VmInfo>::new());
    let tasks = RwSignal::new(Vec::<TaskInfo>::new());
    let tab = RwSignal::new(String::from("overview"));
    let expanded = RwSignal::new(Vec::<String>::new());
    let error = RwSignal::new(Option::<String>::None);
    let menu = RwSignal::new(Option::<(String, f64, f64)>::None); // node, x, y
    let vm_menu = RwSignal::new(Option::<(VmMini, f64, f64)>::None);
    let vm_sub = RwSignal::new(false); // migrate target list expanded
    // create dialogs: "vm" | "network" | "storage"
    let create = RwSignal::new(Option::<String>::None);
    let c_node = RwSignal::new(String::new());
    let c_vmid = RwSignal::new(String::new());
    let c_name = RwSignal::new(String::new());
    let c_mem = RwSignal::new(String::from("2048"));
    let c_cores = RwSignal::new(String::from("1"));
    let c_iface = RwSignal::new(String::new());
    let c_storage = RwSignal::new(String::new());
    let c_content = RwSignal::new(String::from("iso,images"));
    let c_path = RwSignal::new(String::new());
    let dc_menu = RwSignal::new(Option::<(f64, f64)>::None);
    let edit_vm = RwSignal::new(Option::<VmMini>::None);
    let clone_vm = RwSignal::new(Option::<VmMini>::None);
    let c_full = RwSignal::new(true);
    let k_newid = RwSignal::new(String::new());
    let k_name = RwSignal::new(String::new());
    let k_target = RwSignal::new(String::new());
    let k_storage = RwSignal::new(String::new());
    let k_snap = RwSignal::new(String::new());
    let dvm = RwSignal::new(Option::<VmMini>::None);
    let detail = RwSignal::new(Option::<serde_json::Value>::None);
    let e_cores = RwSignal::new(String::new());
    let e_sockets = RwSignal::new(String::new());
    let e_mem = RwSignal::new(String::new());
    let trends = RwSignal::new(Vec::<TrendsResp>::new());
    let node_names = RwSignal::new(Vec::<String>::new());
    let audit = RwSignal::new(Vec::<AuditRow>::new());
    let alerts_list = RwSignal::new(Vec::<AlertRow>::new());
    let fw_scope = RwSignal::new(String::from("cluster"));
    let fw_rules = RwSignal::new(Vec::<serde_json::Value>::new());
    let fw_enabled = RwSignal::new(Option::<bool>::None);
    let ha_status = RwSignal::new(Vec::<serde_json::Value>::new());
    let ha_res = RwSignal::new(Vec::<serde_json::Value>::new());
    let ha_sid = RwSignal::new(String::new());
    let ha_group = RwSignal::new(String::new());
    let ha_restart = RwSignal::new(String::new());
    let ha_relocate = RwSignal::new(String::new());
    let ha_mode = RwSignal::new(String::from("create"));
    let ha_rules = RwSignal::new(Vec::<serde_json::Value>::new());
    let g_name = RwSignal::new(String::new());
    let g_nodes = RwSignal::new(String::new());
    let g_resources = RwSignal::new(String::new());
    let g_affinity = RwSignal::new(String::from("positive"));
    let g_strict = RwSignal::new(false);
    let g_mode = RwSignal::new(String::from("create"));
    let repl = RwSignal::new(Vec::<serde_json::Value>::new());
    let balance = RwSignal::new(Option::<serde_json::Value>::None);
    let integrations = RwSignal::new(Vec::<serde_json::Value>::new());
    let ui_cfg = RwSignal::new(serde_json::Value::Null);
    let site_name = move || ui_cfg.get().get("site_name").and_then(|v| v.as_str())
        .unwrap_or("Cluster dashboard").to_string();
    let gpu_note = move || ui_cfg.get().get("gpu_note").and_then(|v| v.as_str())
        .unwrap_or("no host-level GPU counters").to_string();
    let netapp = RwSignal::new(Option::<serde_json::Value>::None);
    let asa = RwSignal::new(Option::<serde_json::Value>::None);
    let switch_snap = RwSignal::new(Option::<serde_json::Value>::None);
    let exchange = RwSignal::new(Option::<serde_json::Value>::None);
    let exch_plan = RwSignal::new(Option::<serde_json::Value>::None);
    let snap_target = RwSignal::new(Option::<(String, String, u64)>::None);
    let task_target = RwSignal::new(Option::<(String, String)>::None);
    let plan = RwSignal::new(Option::<Plan>::None);
    let exec = RwSignal::new(Option::<ExecResult>::None);
    let up_node = RwSignal::new(Option::<String>::None);
    let up_list = RwSignal::new(Option::<serde_json::Value>::None);
    let up_status = RwSignal::new(String::new());
    let up_busy = RwSignal::new(false);
    let busy = RwSignal::new(false);
    // Live GPU usage from the AI portal's check-in feed (src/gpu.rs).
    let gpu_live = RwSignal::new(serde_json::Value::Null);

    let reload = move || {
        leptos::task::spawn_local(async move {
            match get_json::<NodesResp>("/api/pve/nodes").await {
                Ok(r) => {
                    // PVE returns nodes in cluster order (prox3 first here); sort by
                    // name so the layout reads prox1 -> proxN.
                    let mut list = r.data;
                    list.sort_by(|a, b| a.node.cmp(&b.node));
                    node_names.set(list.iter().map(|n| n.node.clone()).collect());
                    nodes.set(list);
                    error.set(None);
                }
                Err(e) => error.set(Some(e)),
            }
            if let Ok(r) = get_json::<VmsResp>("/api/pve/cluster/resources?type=vm").await {
                vms.set(r.data);
            }
            if let Ok(r) = get_json::<TasksResp>("/api/pve/cluster/tasks").await {
                tasks.set(r.data);
            }
            let mut series = Vec::new();
            for n in nodes.get() {
                if let Ok(t) = get_json::<TrendsResp>(&format!("/api/trends/{}", n.node)).await {
                    series.push(t);
                }
            }
            trends.set(series);
            if let Ok(a) = get_json::<AuditResp>("/api/audit?limit=200").await {
                audit.set(a.data);
            }
            if let Ok(a) = get_json::<AlertsResp>("/api/alerts").await {
                alerts_list.set(a.data);
            }
            if let Ok(v) = get_json::<serde_json::Value>("/api/pve/cluster/ha/status/current").await {
                ha_status.set(v.get("data").and_then(|d| d.as_array()).cloned().unwrap_or_default());
            }
            if let Ok(v) = get_json::<serde_json::Value>("/api/pve/cluster/ha/resources").await {
                ha_res.set(v.get("data").and_then(|d| d.as_array()).cloned().unwrap_or_default());
            }
            if let Ok(v) = get_json::<serde_json::Value>("/api/pve/cluster/ha/rules").await {
                ha_rules.set(v.get("data").and_then(|d| d.as_array()).cloned().unwrap_or_default());
            }
            if let Ok(v) = get_json::<serde_json::Value>("/api/pve/cluster/replication").await {
                repl.set(v.get("data").and_then(|d| d.as_array()).cloned().unwrap_or_default());
            }
            if let Ok(v) = get_json::<serde_json::Value>("/api/balance/plan").await {
                balance.set(Some(v));
            }
            if let Ok(v) = get_json::<serde_json::Value>("/api/integrations").await {
                integrations.set(v.get("data").and_then(|d| d.as_array()).cloned().unwrap_or_default());
            }
            if let Ok(v) = get_json::<serde_json::Value>("/api/netapp").await {
                netapp.set(Some(v));
            }
            if let Ok(v) = get_json::<serde_json::Value>("/api/asa").await {
                asa.set(Some(v));
            }
            if let Ok(v) = get_json::<serde_json::Value>("/api/switch").await {
                switch_snap.set(Some(v));
            }
            if let Ok(v) = get_json::<serde_json::Value>("/api/ui-config").await {
                ui_cfg.set(v);
            }
            if let Ok(v) = get_json::<serde_json::Value>("/api/exchange").await {
                exchange.set(Some(v));
            }
            if let Ok(v) = get_json::<serde_json::Value>("/api/exchange/plan").await {
                exch_plan.set(Some(v));
            }
        });
    };
    reload();

    // GPU usage every 10 s. The portal caches check-ins for 5 s, so this is cheap.
    leptos::task::spawn_local(async move {
        loop {
            if let Ok(v) = get_json::<serde_json::Value>("/api/gpu").await {
                gpu_live.set(v);
            }
            gloo_timers::future::TimeoutFuture::new(10_000).await;
        }
    });

    // Push each host's 24 h series into three Chart.js canvases (cpu, memory,
    // network) whenever trends load. GPUs have no host usage counter on
    // Proxmox VE, so only the device inventory is rendered.
    Effect::new(move |_| {
        let mut all_live: Vec<String> = Vec::new();
        for t in trends.get() {
            let labels: Vec<String> = t.points.iter().map(|p| {
                let d = js_sys::Date::new(&wasm_bindgen::JsValue::from_f64(p[0] * 1000.0));
                format!("{:02}:{:02}", d.get_hours(), d.get_minutes())
            }).collect();
            let cpu: Vec<f64> = t.points.iter().map(|p| p[1]).collect();
            let mem: Vec<f64> = t.points.iter().map(|p| p[2]).collect();
            let net: Vec<f64> = t.points.iter().map(|p| p[3]).collect();

            let cpu_peak = cpu.iter().cloned().fold(0.0_f64, f64::max);
            let net_peak = net.iter().cloned().fold(0.0_f64, f64::max);
            // Round the cpu axis up so a quiet host still shows a readable scale.
            let cpu_max = ((cpu_peak * 1.25 / 5.0).ceil() * 5.0).max(10.0);
            let net_max = ((net_peak * 1.1 * 10.0).ceil() / 10.0).max(1.0);

            let series = [
                ("cpu", "cpu %", "%", "#58a6ff", "rgba(88,166,255,.12)", 0.0, cpu_max, cpu),
                ("mem", "memory %", "%", "#3fb950", "rgba(63,185,80,.10)", 0.0, 100.0, mem),
                ("net", "network MB/s", "MB/s", "#d29922", "rgba(210,153,34,.10)", 0.0, net_max, net),
            ];
            for (key, label, unit, color, fill, ymin, ymax, data) in series {
                let payload = serde_json::json!({
                    "label": label, "unit": unit, "color": color, "fill": fill,
                    "ymin": ymin, "ymax": ymax, "labels": labels, "data": data
                }).to_string();
                all_live.push(format!("trend-{}-{}", t.node, key));
                render_trend_chart(format!("trend-{}-{}", t.node, key), payload);
            }
        }
        prune_trend_charts(all_live);
    });

    let request_plan = move |node: String| {
        busy.set(true);
        exec.set(None);
        leptos::task::spawn_local(async move {
            let url = format!("/api/maint/plan/{}", node);
            match get_json::<Plan>(&url).await {
                Ok(p) => plan.set(Some(p)),
                Err(e) => error.set(Some(e)),
            }
            busy.set(false);
        });
    };

    let run_plan = move |_| {
        let Some(p) = plan.get() else { return };
        busy.set(true);
        leptos::task::spawn_local(async move {
            let url = format!("/api/maint/execute/{}", p.host);
            match post_json::<ExecResult>(&url).await {
                Ok(r) => {
                    exec.set(Some(r));
                    plan.set(None);
                }
                Err(e) => error.set(Some(e)),
            }
            busy.set(false);
        });
    };

    // Host updates: rescan, display, apply, reboot.
    let do_scan = move |node: String| {
        up_busy.set(true);
        up_status.set(format!("scanning {node} package index…"));
        leptos::task::spawn_local(async move {
            match post_json::<serde_json::Value>(&format!("/api/maint/updates/{node}")).await {
                Ok(v) => {
                    up_list.set(Some(v));
                    up_status.set("scan complete".to_string());
                }
                Err(e) => up_status.set(format!("scan failed: {e}")),
            }
            up_busy.set(false);
        });
    };
    let open_updates = move |node: String| {
        up_node.set(Some(node.clone()));
        up_list.set(None);
        do_scan(node);
    };
    let apply_updates = move |_| {
        let Some(node) = up_node.get() else { return };
        up_busy.set(true);
        up_status.set("applying updates…".to_string());
        leptos::task::spawn_local(async move {
            match post_json::<serde_json::Value>(&format!("/api/maint/upgrade/{node}")).await {
                Ok(v) => {
                    let ok = v.get("ok").and_then(|b| b.as_bool()).unwrap_or(false);
                    let pending = v.get("pending_after").and_then(|x| x.as_u64()).unwrap_or(0);
                    let rb = v.get("reboot_required").and_then(|x| x.as_bool()).unwrap_or(false);
                    let err = v.get("error").and_then(|x| x.as_str()).unwrap_or("").to_string();
                    up_status.set(if ok {
                        format!("upgrade finished · {pending} package(s) still pending · reboot required: {rb}")
                    } else {
                        format!("upgrade failed: {err}")
                    });
                    if let Ok(v2) = get_json::<serde_json::Value>(&format!("/api/maint/updates/{node}")).await {
                        up_list.set(Some(v2));
                    }
                }
                Err(e) => up_status.set(format!("upgrade request failed: {e}")),
            }
            up_busy.set(false);
        });
    };
    let reboot_host = move |_| {
        let Some(node) = up_node.get() else { return };
        let confirmed = web_sys::window()
            .and_then(|w| w.confirm_with_message(&format!("Reboot {node} now?")).ok())
            .unwrap_or(false);
        if !confirmed {
            return;
        }
        up_busy.set(true);
        up_status.set("reboot requested…".to_string());
        leptos::task::spawn_local(async move {
            match post_json::<serde_json::Value>(&format!("/api/maint/reboot/{node}")).await {
                Ok(_) => up_status.set("reboot scheduled — the node will drop shortly".to_string()),
                Err(e) => up_status.set(format!("reboot failed: {e}")),
            }
            up_busy.set(false);
        });
    };

    let open_detail = move |vm: VmMini| {
        dvm.set(Some(vm.clone()));
        detail.set(None);
        leptos::task::spawn_local(async move {
            let base = format!("/api/pve/nodes/{}/{}/{}", vm.node, vm.vm_type, vm.vmid);
            let st = get_json::<serde_json::Value>(&format!("{base}/status/current")).await.ok();
            let cfg = get_json::<serde_json::Value>(&format!("{base}/config")).await.ok();
            let agent_flag = cfg.as_ref()
                .and_then(|c| c.get("data"))
                .and_then(|d| d.get("agent"))
                .map(|v| v.to_string().contains('1'))
                .unwrap_or(false);
            let agent_state = if !agent_flag {
                "disabled".to_string()
            } else {
                match post_form(&format!("{base}/agent/ping"), String::new()).await {
                    Ok(_) => "running".to_string(),
                    Err(e) => format!("enabled, not responding ({})",
                                      e.chars().take(70).collect::<String>()),
                }
            };
            let data = st.and_then(|v| v.get("data").cloned()).unwrap_or(serde_json::Value::Null);
            detail.set(Some(serde_json::json!({"status": data, "agent": agent_state})));
        });
    };

    let open_clone = move |vm: VmMini| {
        k_newid.set(String::new());
        k_name.set(format!("{}-clone", if vm.name.is_empty() { format!("vm{}", vm.vmid) } else { vm.name.clone() }));
        k_target.set(vm.node.clone());
        k_storage.set(String::new());
        k_snap.set(String::new());
        c_full.set(true);
        clone_vm.set(Some(vm));
    };

    let submit_clone = move |_| {
        let Some(vm) = clone_vm.get() else { return };
        if k_newid.get().trim().is_empty() {
            error.set(Some("clone: a new VMID is required".into()));
            return;
        }
        let full = c_full.get();
        if !full && k_snap.get().trim().is_empty() {
            error.set(Some("clone: a linked clone needs a snapshot name".into()));
            return;
        }
        let url = format!("/api/pve/nodes/{}/{}/{}/clone", vm.node, vm.vm_type, vm.vmid);
        let mut parts = vec![
            format!("newid={}", urlencoding::encode(k_newid.get().trim())),
            format!("full={}", if full { 1 } else { 0 }),
        ];
        if !k_name.get().trim().is_empty() {
            parts.push(format!("name={}", urlencoding::encode(k_name.get().trim())));
        }
        if !k_target.get().trim().is_empty() {
            parts.push(format!("target={}", urlencoding::encode(k_target.get().trim())));
        }
        if !k_storage.get().trim().is_empty() {
            parts.push(format!("storage={}", urlencoding::encode(k_storage.get().trim())));
        }
        if !full {
            parts.push(format!("snapname={}", urlencoding::encode(k_snap.get().trim())));
        }
        let body = parts.join("&");
        clone_vm.set(None);
        let r = reload;
        leptos::task::spawn_local(async move {
            if let Err(e) = post_form(&url, body).await { error.set(Some(format!("clone: {e}"))); }
            r();
        });
    };

    let open_edit = move |vm: VmMini| {
        edit_vm.set(Some(vm.clone()));
        e_cores.set(String::new()); e_sockets.set(String::new()); e_mem.set(String::new());
        leptos::task::spawn_local(async move {
            let url = format!("/api/pve/nodes/{}/{}/{}/config", vm.node, vm.vm_type, vm.vmid);
            if let Ok(v) = get_json::<serde_json::Value>(&url).await {
                if let Some(d) = v.get("data") {
                    let pick = |k: &str| d.get(k).map(|x| match x {
                        serde_json::Value::String(s) => s.clone(),
                        other => other.to_string(),
                    }).unwrap_or_default();
                    e_cores.set(pick("cores"));
                    e_sockets.set(pick("sockets"));
                    e_mem.set(pick("memory"));
                }
            }
        });
    };

    let submit_edit = move |_| {
        let Some(vm) = edit_vm.get() else { return };
        let url = format!("/api/pve/nodes/{}/{}/{}/config", vm.node, vm.vm_type, vm.vmid);
        let mut parts: Vec<String> = Vec::new();
        if !e_cores.get().trim().is_empty() {
            parts.push(format!("cores={}", urlencoding::encode(e_cores.get().trim())));
        }
        if !e_sockets.get().trim().is_empty() {
            parts.push(format!("sockets={}", urlencoding::encode(e_sockets.get().trim())));
        }
        if !e_mem.get().trim().is_empty() {
            parts.push(format!("memory={}", urlencoding::encode(e_mem.get().trim())));
        }
        if parts.is_empty() { edit_vm.set(None); return; }
        let body = parts.join("&");
        edit_vm.set(None);
        let r = reload;
        leptos::task::spawn_local(async move {
            if let Err(e) = post_form(&url, body).await { error.set(Some(format!("edit: {e}"))); }
            r();
        });
    };

    Effect::new(move |_| {
        let scope = fw_scope.get();
        let path = match scope.as_str() {
            "cluster" => "/api/pve/cluster/firewall/rules".to_string(),
            s if s.starts_with("vm:") => {
                let rest = &s[3..];
                let parts: Vec<&str> = rest.split('/').collect();
                if parts.len() == 3 {
                    format!("/api/pve/nodes/{}/{}/{}/firewall/rules", parts[0], parts[1], parts[2])
                } else { return; }
            }
            s if s.starts_with("node:") => format!("/api/pve/nodes/{}/firewall/rules", &s[5..]),
            _ => return,
        };
        leptos::task::spawn_local(async move {
            if let Ok(o) = get_json::<serde_json::Value>("/api/pve/cluster/firewall/options").await {
                let en = o.get("data").and_then(|d| d.get("enable"))
                    .map(|v| v.as_u64().unwrap_or_else(|| v.as_str().and_then(|s| s.parse().ok()).unwrap_or(0)) == 1)
                    .unwrap_or(false);
                fw_enabled.set(Some(en));
            }
            match get_json::<serde_json::Value>(&path).await {
                Ok(v) => fw_rules.set(v.get("data").and_then(|d| d.as_array()).cloned().unwrap_or_default()),
                Err(e) => error.set(Some(e)),
            }
        });
    });

    let rule_save = move |_| {
        let name = g_name.get().trim().to_string();
        let nodes = g_nodes.get().trim().to_string();
        let resources = g_resources.get().trim().to_string();
        if name.is_empty() || nodes.is_empty() || resources.is_empty() {
            error.set(Some("HA rule: id, resources and nodes are required".into()));
            return;
        }
        let mut parts = vec![
            format!("rule={}", urlencoding::encode(&name)),
            format!("type=node-affinity"),
            format!("resources={}", urlencoding::encode(&resources)),
            format!("nodes={}", urlencoding::encode(&nodes)),
            format!("affinity={}", urlencoding::encode(&g_affinity.get())),
            format!("strict={}", if g_strict.get() { 1 } else { 0 }),
        ];
        let r = reload;
        if g_mode.get() == "update" {
            // PVE's rule update endpoint only accepts `type`; membership fields
            // cannot be changed in place, so replace the rule atomically.
            let del_url = format!("/api/pve/cluster/ha/rules/{}", urlencoding::encode(&name));
            let body = parts.join("&");
            leptos::task::spawn_local(async move {
                if let Err(e) = send_form("DELETE", &del_url, String::new()).await {
                    error.set(Some(format!("HA rule replace (delete): {e}")));
                }
                if let Err(e) = send_form("POST", "/api/pve/cluster/ha/rules", body).await {
                    error.set(Some(format!("HA rule replace (create): {e}")));
                }
                r();
            });
        } else {
            let body = parts.join("&");
            leptos::task::spawn_local(async move {
                if let Err(e) = send_form("POST", "/api/pve/cluster/ha/rules", body).await {
                    error.set(Some(format!("HA rule add: {e}")));
                }
                r();
            });
        }
        g_mode.set("create".into());
        g_name.set(String::new()); g_nodes.set(String::new()); g_resources.set(String::new());
    };

    let rule_remove = move |name: String| {
        let r = reload;
        leptos::task::spawn_local(async move {
            let url = format!("/api/pve/cluster/ha/rules/{}", urlencoding::encode(&name));
            if let Err(e) = send_form("DELETE", &url, String::new()).await {
                error.set(Some(format!("HA rule remove: {e}")));
            }
            r();
        });
    };

    let ha_save = move |_| {
        let sid = ha_sid.get().trim().to_string();
        if sid.is_empty() { error.set(Some("HA: resource id required (e.g. vm:134)".into())); return; }
        let mut parts = vec![];
        if !ha_group.get().trim().is_empty() {
            parts.push(format!("group={}", urlencoding::encode(ha_group.get().trim())));
        }
        if !ha_restart.get().trim().is_empty() {
            parts.push(format!("max_restart={}", urlencoding::encode(ha_restart.get().trim())));
        }
        if !ha_relocate.get().trim().is_empty() {
            parts.push(format!("max_relocate={}", urlencoding::encode(ha_relocate.get().trim())));
        }
        let body = parts.join("&");
        let (method, url) = if ha_mode.get() == "update" {
            ("PUT", format!("/api/pve/cluster/ha/resources/{}", urlencoding::encode(&sid)))
        } else {
            let b = if body.is_empty() { format!("sid={}", urlencoding::encode(&sid)) }
                    else { format!("sid={}&{body}", urlencoding::encode(&sid)) };
            let r = reload;
            leptos::task::spawn_local(async move {
                if let Err(e) = send_form("POST", "/api/pve/cluster/ha/resources", b).await {
                    error.set(Some(format!("HA add: {e}")));
                }
                r();
            });
            ha_sid.set(String::new());
            return;
        };
        let r = reload;
        leptos::task::spawn_local(async move {
            if let Err(e) = send_form(method, &url, body).await {
                error.set(Some(format!("HA save: {e}")));
            }
            r();
        });
        ha_mode.set("create".into());
        ha_sid.set(String::new());
    };

    let ha_remove = move |sid: String| {
        let r = reload;
        leptos::task::spawn_local(async move {
            let url = format!("/api/pve/cluster/ha/resources/{}", urlencoding::encode(&sid));
            if let Err(e) = send_form("DELETE", &url, String::new()).await {
                error.set(Some(format!("HA remove: {e}")));
            }
            r();
        });
    };

    let submit_create = move |_| {
        let Some(kind) = create.get() else { return };
        let node = c_node.get();
        let url = match kind.as_str() {
            "vm" => format!("/api/pve/nodes/{node}/qemu"),
            "network" => format!("/api/pve/nodes/{node}/network"),
            _ => "/api/pve/storage".to_string(),
        };
        let body = match kind.as_str() {
            "vm" => format!(
                "vmid={}&name={}&memory={}&cores={}",
                urlencoding::encode(&c_vmid.get()),
                urlencoding::encode(&c_name.get()),
                urlencoding::encode(&c_mem.get()),
                urlencoding::encode(&c_cores.get())),
            "network" => format!(
                "iface={}&type=bridge&autostart=1",
                urlencoding::encode(&c_iface.get())),
            _ => format!(
                "storage={}&type=dir&content={}&path={}",
                urlencoding::encode(&c_storage.get()),
                urlencoding::encode(&c_content.get()),
                urlencoding::encode(&c_path.get())),
        };
        create.set(None);
        let r = reload;
        leptos::task::spawn_local(async move {
            if let Err(e) = post_form(&url, body).await {
                error.set(Some(format!("create: {e}")));
            }
            r();
        });
    };

    view! {
        <a class="skip" href="#main">"skip to content"</a>

        <header class="topbar">
            <div class="ident">
                <span class="glyph" aria-hidden="true">"▤"</span>
                <h1>{site_name}</h1>
                <span class="chip">"PVE"</span>
                <span class="chip" data-state="ok">"quorate"</span>
            </div>
            <div class="controls">
                <span class="meta" role="status">
                    {move || format!("{} host(s)", nodes.get().len())}
                </span>
                <button class="btn btn-primary" on:click=move |_| reload()>"refresh"</button>
            </div>
        </header>

        {move || error.get().map(|e| view! { <div class="banner" role="alert">{e}</div> })}

        <div class="shell" on:click=move |_| { menu.set(None); vm_menu.set(None); vm_sub.set(false); }>
            <aside class="tree" aria-label="Inventory tree">
                <div class="tree-head"><span class="eyebrow">"inventory"</span></div>
                <nav aria-label="Datacenter tree">
                    <div class="tree-item root" data-kind="all"
                        on:contextmenu=move |ev: leptos::ev::MouseEvent| {
                            ev.prevent_default();
                            dc_menu.set(Some((ev.client_x() as f64, ev.client_y() as f64)));
                        }>{move || format!("▤ {}", site_name())}</div>
                    <div class="tree-group">"hosts"</div>
                    {move || nodes.get().into_iter().map(|n| {
                        let name = n.node.clone();
                        let label = n.node.clone();
                        let name_click = n.node.clone();
                        let count = vms.get().iter().filter(|v| v.node == n.node).count();
                        let open = expanded.get().contains(&n.node);
                        let node_for_vms = n.node.clone();
                        view! {
                            <div class="tree-item host" data-node=name.clone()
                                on:click=move |_| {
                                    let key = name_click.clone();
                                    expanded.update(|list| {
                                        if let Some(pos) = list.iter().position(|x| *x == key) {
                                            list.remove(pos);
                                        } else {
                                            list.push(key);
                                        }
                                    });
                                }
                                on:contextmenu=move |ev: leptos::ev::MouseEvent| {
                                    ev.prevent_default();
                                    menu.set(Some((name.clone(), ev.client_x() as f64, ev.client_y() as f64)));
                                }>
                                <span>{format!("{} {}", if open { "▾" } else { "▸" }, label)}</span>
                                <em>{count.to_string()}</em>
                            </div>
                            {open.then(|| {
                                let node_name = node_for_vms.clone();
                                vms.get().into_iter()
                                    .filter(|v| v.node == node_name)
                                    .map(|v| {
                                        let vmini = VmMini {
                                            vmid: v.vmid,
                                            name: v.name.clone(),
                                            node: v.node.clone(),
                                            vm_type: v.vm_type.clone(),
                                            status: v.status.clone(),
                                        };
                                        let vmini2 = vmini.clone();
                                        let label = if v.name.is_empty() { format!("vm{}", v.vmid) } else { v.name.clone() };
                                        view! {
                                            <div class="tree-item vm" data-vmid=v.vmid.to_string()
                                                on:click=move |ev: leptos::ev::MouseEvent| {
                                                    ev.prevent_default();
                                                    open_detail(vmini.clone());
                                                }
                                                on:contextmenu=move |ev: leptos::ev::MouseEvent| {
                                                    ev.prevent_default();
                                                    vm_sub.set(false);
                                                    vm_menu.set(Some((vmini2.clone(), ev.client_x() as f64, ev.client_y() as f64)));
                                                }>
                                                <span>{label}</span>
                                                <em>{v.vmid.to_string()}</em>
                                            </div>
                                        }
                                    }).collect_view()
                            })}
                        }
                    }).collect_view()}
                </nav>
            </aside>

            <main id="main">
                <section class="cards" aria-label="Cluster summary"></section>

                <div class="tabs" role="tablist" aria-label="Views">
                    {["overview", "vms", "storage", "tasks", "alerts", "balance", "firewall", "ha", "integrations", "netapp", "switch", "exchange", "audit"].into_iter().map(|name| {
                        let label = match name { "vms" => "virtual machines", _ => name };
                        let key = name.to_string();
                        let key2 = key.clone();
                        view! {
                            <button class="tab" role="tab"
                                aria-selected=move || (tab.get() == key2).to_string()
                                on:click=move |_| tab.set(name.to_string())>
                                {label}
                            </button>
                        }
                    }).collect_view()}
                </div>

                <section class="panel" role="tabpanel" hidden=move || (tab.get() != "overview")>
                    <div class="overview">
                        <section class="gpu-panel" aria-label="GPU usage">
                            <div class="gpu-head">
                                <span class="gpu-title">"gpus"</span>
                                <span class="gpu-note">
                                    "live from the AI portal check-in feed · refreshes every 10 s"
                                </span>
                            </div>
                            {move || {
                                let v = gpu_live.get();
                                let hosts = v.get("hosts").and_then(|h| h.as_object()).cloned().unwrap_or_default();
                                if hosts.is_empty() {
                                    return view! {
                                        <p class="gpu-empty">"no GPU check-ins yet"</p>
                                    }.into_any();
                                }
                                let mut names: Vec<String> = hosts.keys().cloned().collect();
                                names.sort();
                                let mut chips = Vec::new();
                                for name in names {
                                    let rec = hosts.get(&name).cloned().unwrap_or(serde_json::Value::Null);
                                    let age = rec.get("age").and_then(|a| a.as_f64()).unwrap_or(9999.0);
                                    let gpus = rec.get("gpus").and_then(|g| g.as_array()).cloned().unwrap_or_default();
                                    for g in gpus {
                                        let util = g.get("util").and_then(|x| x.as_f64()).unwrap_or(0.0);
                                        let used = g.get("mem_used").and_then(|x| x.as_f64()).unwrap_or(0.0) / 1024.0;
                                        let total = g.get("mem_total").and_then(|x| x.as_f64()).unwrap_or(0.0) / 1024.0;
                                        let temp = g.get("temp").and_then(|x| x.as_f64()).unwrap_or(0.0);
                                        let idx = g.get("index").and_then(|x| x.as_u64()).unwrap_or(0);
                                        let dev = g.get("name").and_then(|x| x.as_str())
                                            .unwrap_or("GPU").replace("Tesla ", "");
                                        let cls = if age > 90.0 { "gpu-live stale" }
                                            else if util >= 80.0 { "gpu-live hot" }
                                            else { "gpu-live" };
                                        chips.push(view! {
                                            <span class=cls>
                                                <b>{name.clone()}</b>
                                                {format!("{dev}#{idx}")}
                                                <span class="meter">
                                                    <span class="fill"
                                                        style=format!("width:{:.0}%", util.clamp(0.0, 100.0))>
                                                    </span>
                                                </span>
                                                {format!("{util:.0}% · {used:.1}/{total:.0}G · {temp:.0}°C")}
                                            </span>
                                        });
                                    }
                                }
                                view! { <div class="gpu-chips">{chips.collect_view()}</div> }.into_any()
                            }}
                        </section>
                        {move || nodes.get().into_iter().map(|n| {
                            let name = n.node.clone();
                            let for_plan = n.node.clone();
                            let pct = if n.maxmem > 0 { (100 * n.mem / n.maxmem) as u32 } else { 0 };
                            let cpu = (n.cpu * 100.0).round() as u32;
                            let state = if n.status == "online" { "ok" } else { "crit" };
                            // 24 h history for this host; empty paths until trends load.
                            let tr = trends.get().into_iter().find(|t| t.node == n.node);
                            // CPU and memory move within a narrow band, so plot
                            // each against its own 24 h window (padded) instead
                            // of 0–100 %, where a 3-point swing is invisible.
                            let window = |col: usize, floor: f64| -> (f64, f64) {
                                let mn = tr.as_ref().map(|t| t.points.iter().map(|p| p[col])
                                    .fold(f64::MAX, f64::min)).unwrap_or(floor);
                                let mx = tr.as_ref().map(|t| t.points.iter().map(|p| p[col])
                                    .fold(f64::MIN, f64::max)).unwrap_or(floor);
                                let pad = ((mx - mn) * 0.15).max(0.5);
                                ((mn - pad).max(0.0), mx + pad)
                            };
                            let (cpu_lo, cpu_hi) = window(1, 0.0);
                            let (mem_lo, mem_hi) = window(2, 0.0);
                            let (cpu_path, mem_path, net_path) = match &tr {
                                Some(t) => {
                                    let net_max = { let m = peak(&t.points, 3); if m > 0.1 { m } else { 0.1 } };
                                    (spark_points_range(&t.points, 1, cpu_lo, cpu_hi),
                                     spark_points_range(&t.points, 2, mem_lo, mem_hi),
                                     spark_points(&t.points, 3, net_max))
                                }
                                None => (String::new(), String::new(), String::new()),
                            };
                            let cpu_now = tr.as_ref().and_then(|t| t.points.last().map(|p| p[1])).unwrap_or(0.0);
                            let mem_now = tr.as_ref().and_then(|t| t.points.last().map(|p| p[2])).unwrap_or(0.0);
                            view! {
                                <article class="host-card" data-node=name.clone()
                                    on:contextmenu=move |ev: leptos::ev::MouseEvent| {
                                        ev.prevent_default();
                                        menu.set(Some((name.clone(), ev.client_x() as f64, ev.client_y() as f64)));
                                    }>
                                    <header>
                                        <span class=format!("dot {}", n.status)></span>
                                        <h3>{n.node.clone()}</h3>
                                        <span class="chip" data-state=state>{n.status.clone()}</span>
                                    </header>
                                    <div class="meter">
                                        <span>"cpu"</span>
                                        <div class="track"><i style=format!("width:{cpu}%")></i></div>
                                        <em>{format!("{cpu}%")}</em>
                                    </div>
                                    <div class="meter">
                                        <span>"memory"</span>
                                        <div class="track mem"><i style=format!("width:{pct}%")></i></div>
                                        <em>{format!("{} / {}", gib(n.mem), gib(n.maxmem))}</em>
                                    </div>
                                    <div class="mini-charts">
                                        <figure>
                                            <figcaption>{format!("cpu {cpu_now:.1}% · {cpu_lo:.0}–{cpu_hi:.0}%")}</figcaption>
                                            <svg viewBox="0 0 260 60" preserveAspectRatio="none">
                                                <polyline class="line cpu" points=cpu_path></polyline>
                                            </svg>
                                        </figure>
                                        <figure>
                                            <figcaption>{format!("mem {mem_now:.1}% · {mem_lo:.0}–{mem_hi:.0}%")}</figcaption>
                                            <svg viewBox="0 0 260 60" preserveAspectRatio="none">
                                                <polyline class="line mem" points=mem_path></polyline>
                                            </svg>
                                        </figure>
                                        <figure>
                                            <figcaption>"network"</figcaption>
                                            <svg viewBox="0 0 260 60" preserveAspectRatio="none">
                                                <polyline class="line net" points=net_path></polyline>
                                            </svg>
                                        </figure>
                                    </div>
                                    <div class="actions">
                                        <button class="btn" on:click=move |_| request_plan(for_plan.clone())>
                                            "maintenance"
                                        </button>
                                    </div>
                                </article>
                            }
                        }).collect_view()}
                    </div>

                    <section class="usage-block" aria-label="Capacity and usage by host">
                        <table class="usage-table">
                            <thead>
                                <tr>
                                    <th>"host"</th><th>"cpu used / available"</th>
                                    <th>"memory used / available"</th>
                                    <th>"network now"</th><th>"gpu"</th>
                                </tr>
                            </thead>
                            <tbody>
                                {move || {
                                    let ns = nodes.get();
                                    let tr = trends.get();
                                    let find = |node: &str| tr.iter().find(|t| t.node == node);
                                    let total_mem: u64 = ns.iter().map(|n| n.maxmem).sum();
                                    let used_mem: u64 = ns.iter().map(|n| n.mem).sum();
                                    let avg_cpu = if ns.is_empty() { 0.0 }
                                        else { ns.iter().map(|n| n.cpu * 100.0).sum::<f64>() / ns.len() as f64 };
                                    let threads: f64 = tr.iter().map(|t| t.cores).sum();
                                    let net_all: f64 = tr.iter()
                                        .filter_map(|t| t.points.last().map(|p| p[3])).sum();

                                    let cluster_row = view! {
                                        <tr class="usage-cluster">
                                            <td>{format!("cluster ({})", ns.len())}</td>
                                            <td class="num">{format!("{avg_cpu:.1}% / {:.1}% · {threads:.0} threads", (100.0 - avg_cpu).max(0.0))}</td>
                                            <td class="num">{format!("{} / {} of {}", gib(used_mem), gib(total_mem.saturating_sub(used_mem)), gib(total_mem))}</td>
                                            <td class="num">{format!("{net_all:.1} MB/s")}</td>
                                            <td>"0 host-visible"</td>
                                        </tr>
                                    };

                                    let rows = ns.into_iter().map(|n| {
                                        let t = find(&n.node);
                                        let cores = t.map(|x| x.cores).unwrap_or(0.0);
                                        let mem_pct = if n.maxmem > 0 { n.mem as f64 / n.maxmem as f64 * 100.0 } else { 0.0 };
                                        let cpu_pct = n.cpu * 100.0;
                                        let net_now = t.and_then(|x| x.points.last().map(|p| p[3])).unwrap_or(0.0);
                                        let free = n.maxmem.saturating_sub(n.mem);
                                        view! {
                                            <tr>
                                                <td>{n.node.clone()}</td>
                                                <td class="num">{format!("{cpu_pct:.1}% / {:.1}% · {cores:.0} threads", (100.0 - cpu_pct).max(0.0))}</td>
                                                <td class="num">{format!("{} / {} of {} ({mem_pct:.0}%)", gib(n.mem), gib(free), gib(n.maxmem))}</td>
                                                <td class="num">{format!("{net_now:.2} MB/s")}</td>
                                                <td>"n/a"</td>
                                            </tr>
                                        }
                                    }).collect_view();

                                    view! { <>{cluster_row}{rows}</> }
                                }}
                            </tbody>
                        </table>
                    </section>

                    <div class="host-labels">
                        <span class="eyebrow">"proxmox hosts"</span>
                        <div class="labels">
                            {move || nodes.get().into_iter().map(|n| {
                                let state = if n.status == "online" { "ok" } else { "crit" };
                                view! { <span class="label" data-state=state>{n.node.clone()}</span> }
                            }).collect_view()}
                        </div>
                    </div>

                    <section class="dash" aria-label="24 hour trends">
                        <h2 class="dash-title">"last 24 hours"</h2>
                        {move || trends.get().into_iter().map(|t| {
                            let node = t.node.clone();
                            let pts = t.points.clone();
                            let cpu_now = pts.last().map(|p| p[1]).unwrap_or(0.0);
                            let mem_now_pct = pts.last().map(|p| p[2]).unwrap_or(0.0);
                            let net_now = pts.last().map(|p| p[3]).unwrap_or(0.0);
                            let gibq = |b: f64| b / (1024.0 * 1024.0 * 1024.0);
                            let mem_used_gb = gibq(t.mem_total * mem_now_pct / 100.0);
                            let mem_total_gb = gibq(t.mem_total);
                            let cores_txt = format!("{:.0}", t.cores);
                            let gpus = t.gpu_devices.clone();
                            view! {
                                <article class="dash-host">
                                    <h3>{node.clone()}</h3>
                                    <div class="charts">
                                        <figure>
                                            <figcaption>{format!("cpu · {cpu_now:.1}% now · {cores_txt} threads")}</figcaption>
                                            <div class="chart-box small">
                                                <canvas id=format!("trend-{}-cpu", node)></canvas>
                                            </div>
                                        </figure>
                                        <figure>
                                            <figcaption>{format!("memory · {mem_used_gb:.1} GB of {mem_total_gb:.1} GB")}</figcaption>
                                            <div class="chart-box small">
                                                <canvas id=format!("trend-{}-mem", node)></canvas>
                                            </div>
                                        </figure>
                                        <figure>
                                            <figcaption>{format!("network · {net_now:.2} MB/s now")}</figcaption>
                                            <div class="chart-box small">
                                                <canvas id=format!("trend-{}-net", node)></canvas>
                                            </div>
                                        </figure>
                                    </div>
                                    {(!gpus.is_empty()).then(|| view! {
                                        <div class="gpu-module">
                                            <span class="gpu-title">"gpu"</span>
                                            {gpus.into_iter().map(|g| view! {
                                                <span class="gpu-chip">{format!("{} {}", g.vendor, g.device)}
                                                    <em>{g.id}</em></span>
                                            }).collect_view()}
                                            <span class="gpu-note">
                                                {move || format!("pci inventory — {}", gpu_note())}
                                            </span>
                                        </div>
                                    })}
                                </article>
                            }
                        }).collect_view()}
                    </section>
                </section>

                <section class="panel" role="tabpanel" hidden=move || (tab.get() != "storage")>
                    <panels::StoragePanel nodes=node_names error=error />
                </section>

                <section class="panel" role="tabpanel" hidden=move || (tab.get() != "vms")>
                    <table>
                        <thead>
                            <tr>
                                <th>"name"</th><th>"vmid"</th><th>"type"</th>
                                <th>"node"</th><th>"status"</th><th>"cpu"</th>
                                <th>"memory"</th><th>"uptime"</th>
                            </tr>
                        </thead>
                        <tbody>
                            {move || {
                                let mut list = vms.get();
                                list.sort_by(|a, b| (a.node.clone(), a.vmid).cmp(&(b.node.clone(), b.vmid)));
                                list.into_iter().map(|v| {
                                    let cpu = (v.cpu * 100.0).round() as u32;
                                    let vmini = VmMini {
                                        vmid: v.vmid,
                                        name: v.name.clone(),
                                        node: v.node.clone(),
                                        vm_type: v.vm_type.clone(),
                                        status: v.status.clone(),
                                    };
                                    let vmini2 = vmini.clone();
                                    view! {
                                        <tr data-vmid=v.vmid.to_string()
                                            on:contextmenu=move |ev: leptos::ev::MouseEvent| {
                                                ev.prevent_default();
                                                vm_sub.set(false);
                                                vm_menu.set(Some((vmini2.clone(), ev.client_x() as f64, ev.client_y() as f64)));
                                            }>
                                            <td>{if v.name.is_empty() { format!("vm{}", v.vmid) } else { v.name.clone() }}</td>
                                            <td>{v.vmid.to_string()}</td>
                                            <td>{v.vm_type.clone()}</td>
                                            <td>{v.node.clone()}</td>
                                            <td><span class=format!("state {}", v.status)>{v.status.clone()}</span></td>
                                            <td class="num">{format!("{cpu}%")}</td>
                                            <td class="num">{format!("{} / {}", gib(v.mem), gib(v.maxmem))}</td>
                                            <td class="num">{secs(v.uptime)}</td>
                                        </tr>
                                    }
                                }).collect_view()
                            }}
                        </tbody>
                    </table>
                </section>

                <section class="panel" role="tabpanel" hidden=move || (tab.get() != "alerts")>
                    <table class="usage-table">
                        <thead><tr><th>"severity"</th><th>"alert"</th><th>"detail"</th><th>"since"</th></tr></thead>
                        <tbody>
                            {move || {
                                let rows = alerts_list.get();
                                if rows.is_empty() {
                                    return view! { <tr><td colspan="4" style="color:var(--dim)">"no active alerts"</td></tr> }.into_any();
                                }
                                rows.into_iter().map(|a| view! {
                                    <tr>
                                        <td><span class=format!("chip {}", a.severity)>{a.severity.clone()}</span></td>
                                        <td>{a.title.clone()}</td>
                                        <td>{a.detail.clone()}</td>
                                        <td class="num">{ago(a.ts)}</td>
                                    </tr>
                                }).collect_view().into_any()
                            }}
                        </tbody>
                    </table>
                    <p style="color:var(--dim);font-size:12px">
                        "thresholds: ALERT_MEM_PCT / ALERT_STORAGE_PCT / ALERT_CPU_PCT; webhook via ALERT_WEBHOOK_URL."
                    </p>
                </section>

                <section class="panel" role="tabpanel" hidden=move || (tab.get() != "ha")>
                    <h3 style="font-size:13px;margin:12px 0 6px">"cluster manager status"</h3>
                    <table class="usage-table">
                        <thead><tr><th>"component"</th><th>"node"</th><th>"status"</th></tr></thead>
                        <tbody>
                            {move || {
                                let rows = ha_status.get();
                                if rows.is_empty() {
                                    return view! { <tr><td colspan="3" style="color:var(--dim)">"status unavailable"</td></tr> }.into_any();
                                }
                                rows.into_iter().map(|r| {
                                    let g = |k: &str| r.get(k).map(|x| match x {
                                        serde_json::Value::String(v) => v.clone(),
                                        other => other.to_string(),
                                    }).unwrap_or_default();
                                    view! {
                                        <tr>
                                            <td>{g("type")}</td>
                                            <td>{g("node")}</td>
                                            <td>{g("status")}</td>
                                        </tr>
                                    }
                                }).collect_view().into_any()
                            }}
                        </tbody>
                    </table>

                    <h3 style="font-size:13px;margin:16px 0 6px">"HA placement rules"</h3>
                    <div style="display:flex;gap:6px;align-items:center;flex-wrap:wrap;margin-bottom:8px">
                        <input placeholder="rule id" prop:value=move || g_name.get()
                            on:input=move |e| g_name.set(event_target_value(&e)) style="width:110px" />
                        <input placeholder="resources (vm:134,vm:101)" prop:value=move || g_resources.get()
                            on:input=move |e| g_resources.set(event_target_value(&e)) style="width:200px" />
                        <input placeholder="nodes (prox1,prox2)" prop:value=move || g_nodes.get()
                            on:input=move |e| g_nodes.set(event_target_value(&e)) style="width:170px" />
                        <select on:change=move |e| g_affinity.set(event_target_value(&e))>
                            <option value="positive">"positive (keep together)"</option>
                            <option value="negative">"negative (keep apart)"</option>
                        </select>
                        <label style="font-size:12px;display:flex;gap:4px;align-items:center">
                            <input type="checkbox" prop:checked=move || g_strict.get()
                                on:change=move |e| g_strict.set(event_target_checked(&e)) /> "strict"
                        </label>
                        <button class="btn btn-primary" on:click=rule_save>
                            {move || if g_mode.get() == "update" { "save rule" } else { "add rule" }}
                        </button>
                        {move || (g_mode.get() == "update").then(|| view! {
                            <button class="btn" on:click=move |_| {
                                g_mode.set("create".into());
                                g_name.set(String::new()); g_resources.set(String::new()); g_nodes.set(String::new());
                            }>"cancel"</button>
                        })}
                    </div>
                    <table class="usage-table">
                        <thead><tr><th>"rule"</th><th>"resources"</th><th>"nodes"</th><th>"affinity"</th><th>"strict"</th><th>""</th></tr></thead>
                        <tbody>
                            {move || {
                                let rows = ha_rules.get();
                                if rows.is_empty() {
                                    return view! { <tr><td colspan="6" style="color:var(--dim)">"no HA rules — add one to keep guests together or apart"</td></tr> }.into_any();
                                }
                                rows.into_iter().map(|r| {
                                    let gs = |k: &str| r.get(k).map(|x| match x {
                                        serde_json::Value::String(v) => v.clone(),
                                        other => other.to_string(),
                                    }).unwrap_or_default();
                                    let name = gs("rule");
                                    let (n1, n2, row) = (name.clone(), name.clone(), r.clone());
                                    view! {
                                        <tr>
                                            <td>{name.clone()}</td>
                                            <td>{gs("resources")}</td>
                                            <td>{gs("nodes")}</td>
                                            <td>{gs("affinity")}</td>
                                            <td>{gs("strict")}</td>
                                            <td>
                                                <button class="btn" on:click=move |_| {
                                                    g_mode.set("update".into());
                                                    g_name.set(n1.clone());
                                                    g_resources.set(row.get("resources").and_then(|x| x.as_str()).unwrap_or("").to_string());
                                                    g_nodes.set(row.get("nodes").and_then(|x| x.as_str()).unwrap_or("").to_string());
                                                }>"edit"</button>
                                                <button class="btn" on:click=move |_| rule_remove(n2.clone())>"remove"</button>
                                            </td>
                                        </tr>
                                    }
                                }).collect_view().into_any()
                            }}
                        </tbody>
                    </table>

                    <h3 style="font-size:13px;margin:16px 0 6px">"HA-managed guests"</h3>
                    <div style="display:flex;gap:6px;align-items:center;flex-wrap:wrap;margin-bottom:8px">
                        <input placeholder="resource (vm:134)" prop:value=move || ha_sid.get()
                            on:input=move |e| ha_sid.set(event_target_value(&e)) style="width:140px" />
                        <span style="color:var(--dim);font-size:12px">"placement is controlled by rules below"</span>
                        <input placeholder="max_restart" prop:value=move || ha_restart.get()
                            on:input=move |e| ha_restart.set(event_target_value(&e)) style="width:100px" />
                        <input placeholder="max_relocate" prop:value=move || ha_relocate.get()
                            on:input=move |e| ha_relocate.set(event_target_value(&e)) style="width:105px" />
                        <button class="btn btn-primary" on:click=ha_save>
                            {move || if ha_mode.get() == "update" { "save changes" } else { "add to HA" }}
                        </button>
                        {move || (ha_mode.get() == "update").then(|| view! {
                            <button class="btn" on:click=move |_| {
                                ha_mode.set("create".into());
                                ha_sid.set(String::new());
                                ha_group.set(String::new());
                                ha_restart.set(String::new());
                                ha_relocate.set(String::new());
                            }>"cancel edit"</button>
                        })}
                    </div>

                    <table class="usage-table">
                        <thead><tr><th>"guest"</th><th>"state"</th><th>"node"</th><th>"group"</th><th>""</th></tr></thead>
                        <tbody>
                            {move || {
                                let rows = ha_res.get();
                                if rows.is_empty() {
                                    return view! { <tr><td colspan="5" style="color:var(--dim)">"no HA-managed guests — nothing is protected by the cluster manager"</td></tr> }.into_any();
                                }
                                rows.into_iter().map(|r| {
                                    let g = |k: &str| r.get(k).map(|x| match x {
                                        serde_json::Value::String(v) => v.clone(),
                                        other => other.to_string(),
                                    }).unwrap_or_default();
                                    let sid = g("sid");
                                    let (sid_edit, sid_rm) = (sid.clone(), sid.clone());
                                    let row = r.clone();
                                    view! {
                                        <tr>
                                            <td>{sid.clone()}</td>
                                            <td>{g("state")}</td>
                                            <td>{g("node")}</td>
                                            <td>{g("group")}</td>
                                            <td>
                                                <button class="btn" on:click=move |_| {
                                                    let rv = row.clone();
                                                    let get = |k: &str| rv.get(k).map(|x| match x {
                                                        serde_json::Value::String(v) => v.clone(),
                                                        other => other.to_string(),
                                                    }).unwrap_or_default();
                                                    ha_mode.set("update".into());
                                                    ha_sid.set(sid_edit.clone());
                                                    ha_group.set(get("group"));
                                                    ha_restart.set(get("max_restart"));
                                                    ha_relocate.set(get("max_relocate"));
                                                }>"edit"</button>
                                                <button class="btn" on:click=move |_| ha_remove(sid_rm.clone())>"remove"</button>
                                            </td>
                                        </tr>
                                    }
                                }).collect_view().into_any()
                            }}
                        </tbody>
                    </table>

                    <h3 style="font-size:13px;margin:16px 0 6px">"storage replication jobs"</h3>
                    <table class="usage-table">
                        <thead><tr><th>"job"</th><th>"target"</th><th>"schedule"</th><th>"disabled"</th></tr></thead>
                        <tbody>
                            {move || {
                                let rows = repl.get();
                                if rows.is_empty() {
                                    return view! { <tr><td colspan="4" style="color:var(--dim)">"no PVE replication jobs configured — this cluster relies on shared storage and external replication"</td></tr> }.into_any();
                                }
                                rows.into_iter().map(|r| {
                                    let g = |k: &str| r.get(k).map(|x| match x {
                                        serde_json::Value::String(v) => v.clone(),
                                        other => other.to_string(),
                                    }).unwrap_or_default();
                                    view! {
                                        <tr>
                                            <td>{g("id")}</td>
                                            <td>{g("target")}</td>
                                            <td>{g("schedule")}</td>
                                            <td>{g("disable")}</td>
                                        </tr>
                                    }
                                }).collect_view().into_any()
                            }}
                        </tbody>
                    </table>
                </section>

                <section class="panel" role="tabpanel" hidden=move || (tab.get() != "balance")>
                    <div style="display:flex;gap:10px;align-items:center;padding:8px 0">
                        <span class="eyebrow">"balance plan"</span>
                        <button class="btn btn-primary" on:click=move |_| {
                            let go = web_sys::window()
                                .and_then(|w| w.confirm_with_message(
                                    "Apply the proposed migrations now? Each is a live migration.").ok())
                                .unwrap_or(false);
                            if !go { return; }
                            let r = reload;
                            leptos::task::spawn_local(async move {
                                if let Err(e) = post_form("/api/balance/apply", String::new()).await {
                                    error.set(Some(format!("balance apply: {e}")));
                                }
                                r();
                            });
                        }>"apply plan"</button>
                        <span style="color:var(--dim);font-size:12px">"apply is manual by design — no automatic migration loop exists yet"</span>
                    </div>
                    <h3 style="font-size:13px;margin:10px 0 4px">"node load"</h3>
                    <table class="usage-table">
                        <thead><tr><th>"node"</th><th>"score"</th><th>"memory"</th><th>"cpu"</th><th>"network"</th></tr></thead>
                        <tbody>
                            {move || balance.get().and_then(|b| b.get("nodes").and_then(|n| n.as_array()).cloned()).unwrap_or_default().into_iter().map(|n| {
                                let f = |k: &str| n.get(k).and_then(|x| x.as_f64()).unwrap_or(0.0);
                                let name = n.get("node").and_then(|x| x.as_str()).unwrap_or("").to_string();
                                view! {
                                    <tr>
                                        <td>{name}</td>
                                        <td class="num">{format!("{:.0}%", f("score") * 100.0)}</td>
                                        <td class="num">{format!("{:.0}%", f("mem_pct"))}</td>
                                        <td class="num">{format!("{:.0}%", f("cpu_pct"))}</td>
                                        <td class="num">{format!("{:.1} MB/s", f("net_mbps"))}</td>
                                    </tr>
                                }
                            }).collect_view()}
                        </tbody>
                    </table>
                    <h3 style="font-size:13px;margin:14px 0 4px">"proposed moves"</h3>
                    <table class="usage-table">
                        <thead><tr><th>"vm"</th><th>"from"</th><th>"to"</th><th>"memory"</th></tr></thead>
                        <tbody>
                            {move || {
                                let moves = balance.get().and_then(|b| b.get("moves").and_then(|m| m.as_array()).cloned()).unwrap_or_default();
                                if moves.is_empty() {
                                    return view! { <tr><td colspan="4" style="color:var(--dim)">"cluster is balanced within the threshold — no moves proposed"</td></tr> }.into_any();
                                }
                                moves.into_iter().map(|m| {
                                    let g = |k: &str| m.get(k).map(|x| match x {
                                        serde_json::Value::String(v) => v.clone(),
                                        other => other.to_string(),
                                    }).unwrap_or_default();
                                    view! {
                                        <tr>
                                            <td>{format!("{} ({})", g("name"), g("vmid"))}</td>
                                            <td>{g("from")}</td>
                                            <td>{g("to")}</td>
                                            <td class="num">{format!("{:.1} GB", m.get("mem_gb").and_then(|x| x.as_f64()).unwrap_or(0.0))}</td>
                                        </tr>
                                    }
                                }).collect_view().into_any()
                            }}
                        </tbody>
                    </table>
                    <p style="color:var(--dim);font-size:12px">
                        "memory dominates the score (0.7), cpu 0.2, network 0.1. GPU-passthrough VMs are never moved; affinity rules come from BALANCE_RULES_FILE."
                    </p>
                </section>

                <section class="panel" role="tabpanel" hidden=move || (tab.get() != "firewall")>
                    <div style="display:flex;gap:8px;align-items:center;padding:8px 0;flex-wrap:wrap">
                        <span class="eyebrow">"firewall"</span>
                        <select on:change=move |e| fw_scope.set(event_target_value(&e))>
                            <option value="cluster">"cluster"</option>
                            {move || nodes.get().into_iter().map(|n| {
                                let v = format!("node:{}", n.node);
                                view! { <option value=v.clone()>{format!("node · {}", n.node)}</option> }
                            }).collect_view()}
                            {move || vms.get().into_iter().map(|v| {
                                let val = format!("vm:{}/{}/{}", v.node, v.vm_type, v.vmid);
                                view! { <option value=val.clone()>{format!("vm · {} ({})", v.name, v.vmid)}</option> }
                            }).collect_view()}
                        </select>
                        <span style="color:var(--dim);font-size:12px">"read-only view"</span>
                        {move || match fw_enabled.get() {
                            Some(false) => view! {
                                <span style="color:var(--warn);font-size:12px">
                                    "PVE firewall is disabled at cluster level — these rules are not enforced; filtering happens on the perimeter."
                                </span>
                            }.into_any(),
                            _ => view! { <span></span> }.into_any(),
                        }}
                    </div>
                    <table class="usage-table">
                        <thead><tr><th>"action"</th><th>"direction"</th><th>"proto"</th><th>"port"</th><th>"source"</th><th>"dest"</th><th>"comment"</th></tr></thead>
                        <tbody>
                            {move || {
                                let rows = fw_rules.get();
                                if rows.is_empty() {
                                    return view! { <tr><td colspan="7" style="color:var(--dim)">"no rules"</td></tr> }.into_any();
                                }
                                rows.into_iter().map(|r| {
                                    let g = |k: &str| r.get(k).map(|x| match x {
                                        serde_json::Value::String(v) => v.clone(),
                                        other => other.to_string(),
                                    }).unwrap_or_default();
                                    view! {
                                        <tr>
                                            <td>{g("action")}</td>
                                            <td>{g("type")}</td>
                                            <td>{g("proto")}</td>
                                            <td>{g("dport")}</td>
                                            <td>{g("source")}</td>
                                            <td>{g("dest")}</td>
                                            <td>{g("comment")}</td>
                                        </tr>
                                    }
                                }).collect_view().into_any()
                            }}
                        </tbody>
                    </table>

                    <h3 style="font-size:13px;margin:16px 0 4px">"perimeter firewall (BT-FW1 / BT-FW2)"</h3>
                    {move || match asa.get() {
                        None => view! { <p style="color:var(--dim)">"loading…"</p> }.into_any(),
                        Some(v) if !v.get("configured").and_then(|c| c.as_bool()).unwrap_or(false) =>
                            view! { <p style="color:var(--dim)">"no firewall snapshot yet — the collector runs every 5 minutes"</p> }.into_any(),
                        Some(v) => {
                            let fo = v.get("failover").cloned().unwrap_or(serde_json::Value::Null);
                            let conn = v.get("conn").cloned().unwrap_or(serde_json::Value::Null);
                            let route = v.get("route").cloned().unwrap_or(serde_json::Value::Null);
                            let ver = v.get("version").and_then(|x| x.as_str()).unwrap_or("").to_string();
                            let fstate = fo.get("state").and_then(|x| x.as_str()).unwrap_or("unknown").to_string();
                            let fenabled = fo.get("enabled").and_then(|x| x.as_bool()).unwrap_or(false);
                            let peer = fo.get("peer").and_then(|x| x.as_str()).unwrap_or("").to_string();
                            let ifaces = v.get("interfaces").and_then(|x| x.as_array()).cloned().unwrap_or_default();
                            view! {
                                <p style="color:var(--dim);font-size:12px">
                                    {format!("OPNsense {ver} · sessions {} in use (max {}) · default via {} on {}",
                                        conn.get("in_use").and_then(|x| x.as_u64()).unwrap_or(0),
                                        conn.get("most_used").and_then(|x| x.as_u64()).unwrap_or(0),
                                        route.get("gateway").and_then(|x| x.as_str()).unwrap_or("?"),
                                        route.get("interface").and_then(|x| x.as_str()).unwrap_or("?"))}
                                </p>
                                <p style="font-size:12px;margin:6px 0">
                                    "failover: "
                                    <span class=format!("chip {}", if fenabled { "ok" } else { "warn" })>{fstate.clone()}</span>
                                    {(!peer.is_empty()).then(|| view! {
                                        <span style="color:var(--dim)">{format!(" · {peer}")}</span>
                                    })}
                                </p>
                                <table class="usage-table">
                                    <thead><tr><th>"interface"</th><th>"address"</th><th>"status"</th><th>"protocol"</th></tr></thead>
                                    <tbody>
                                        {ifaces.into_iter().map(|i| {
                                            let g = |k: &str| i.get(k).and_then(|x| x.as_str()).unwrap_or("").to_string();
                                            let st = g("status");
                                            view! {
                                                <tr>
                                                    <td>{g("name")}</td>
                                                    <td>{g("ip")}</td>
                                                    <td><span class=format!("chip {}", if st == "up" { "ok" } else { "crit" })>{st.clone()}</span></td>
                                                    <td>{g("protocol")}</td>
                                                </tr>
                                            }
                                        }).collect_view()}
                                    </tbody>
                                </table>
                            }.into_any()
                        }
                    }}
                </section>

                <section class="panel" role="tabpanel" hidden=move || (tab.get() != "integrations")>
                    <table class="usage-table">
                        <thead><tr><th>"integration"</th><th>"kind"</th><th>"status"</th><th>"latency"</th><th>"detail"</th></tr></thead>
                        <tbody>
                            {move || {
                                let rows = integrations.get();
                                if rows.is_empty() {
                                    return view! {
                                        <tr><td colspan="5" style="color:var(--dim)">
                                            "no integrations configured — create /etc/rust-ui/integrations.json to probe NetApp, the ASA, switches, Exchange or load balancers"
                                        </td></tr>
                                    }.into_any();
                                }
                                rows.into_iter().map(|r| {
                                    let g = |k: &str| r.get(k).map(|x| match x {
                                        serde_json::Value::String(v) => v.clone(),
                                        other => other.to_string(),
                                    }).unwrap_or_default();
                                    let up = g("status") == "up";
                                    view! {
                                        <tr>
                                            <td>{g("name")}</td>
                                            <td>{g("kind")}</td>
                                            <td><span class=format!("chip {}", if up { "ok" } else { "crit" })>{g("status")}</span></td>
                                            <td class="num">{format!("{} ms", g("ms"))}</td>
                                            <td style="font-size:12px;color:var(--dim)">{g("detail")}</td>
                                        </tr>
                                    }
                                }).collect_view().into_any()
                            }}
                        </tbody>
                    </table>
                    <p style="color:var(--dim);font-size:12px">
                        "integrations are declared in INTEGRATIONS_FILE (default /etc/rust-ui/integrations.json); secrets come from env vars named by auth_env, never the config."
                    </p>
                </section>

                <section class="panel" role="tabpanel" hidden=move || (tab.get() != "netapp")>
                    {move || match netapp.get() {
                        None => view! { <p style="color:var(--dim)">"loading…"</p> }.into_any(),
                        Some(v) if !v.get("configured").and_then(|c| c.as_bool()).unwrap_or(false) =>
                            view! {
                                <p style="color:var(--dim)">
                                    "NetApp is not configured — add an entry with kind \"netapp\" to the integrations file."
                                </p>
                            }.into_any(),
                        Some(v) => {
                            let cl = v.get("cluster").cloned().unwrap_or(serde_json::Value::Null);
                            let cname = cl.get("name").and_then(|x| x.as_str()).unwrap_or("").to_string();
                            let cver = cl.get("version").and_then(|x| x.as_str()).unwrap_or("").to_string();
                            let vols = v.get("volumes").and_then(|x| x.as_array()).cloned().unwrap_or_default();
                            let sm = v.get("snapmirror").and_then(|x| x.as_array()).cloned().unwrap_or_default();
                            view! {
                                <p style="color:var(--dim);font-size:12px">
                                    {format!("cluster {cname} · ONTAP {cver} · {} volume(s)", vols.len())}
                                </p>
                                <h3 style="font-size:13px;margin:12px 0 4px">"aggregates"</h3>
                                <table class="usage-table">
                                    <thead><tr><th>"aggregate"</th><th>"state"</th><th>"node"</th><th>"used"</th><th>"size"</th><th>"%"</th></tr></thead>
                                    <tbody>
                                        {v.get("aggregates").and_then(|x| x.as_array()).cloned().unwrap_or_default().into_iter().map(|r| {
                                            let s = |k: &str| r.get(k).and_then(|x| x.as_str()).unwrap_or("").to_string();
                                            let n = |k: &str| r.get(k).and_then(|x| x.as_f64()).unwrap_or(0.0);
                                            let gb = |b: f64| format!("{:.0} GB", b / (1024.0*1024.0*1024.0));
                                            view! {
                                                <tr>
                                                    <td>{s("name")}</td>
                                                    <td>{s("state")}</td>
                                                    <td>{s("node")}</td>
                                                    <td class="num">{gb(n("used"))}</td>
                                                    <td class="num">{gb(n("size"))}</td>
                                                    <td class="num">{format!("{:.1}%", n("pct"))}</td>
                                                </tr>
                                            }
                                        }).collect_view()}
                                    </tbody>
                                </table>

                                <h3 style="font-size:13px;margin:12px 0 4px">"SVMs / cluster nodes"</h3>
                                <table class="usage-table">
                                    <thead><tr><th>"svm"</th><th>"state"</th><th>"node"</th><th>"state"</th><th>"uptime (d)"</th></tr></thead>
                                    <tbody>
                                        {move || {
                                            let svms = v.get("svms").and_then(|x| x.as_array()).cloned().unwrap_or_default();
                                            let nodes = v.get("nodes").and_then(|x| x.as_array()).cloned().unwrap_or_default();
                                            let n = svms.len().max(nodes.len());
                                            (0..n).map(|i| {
                                                let sv = svms.get(i).cloned().unwrap_or(serde_json::Value::Null);
                                                let nd = nodes.get(i).cloned().unwrap_or(serde_json::Value::Null);
                                                let g = |j: &serde_json::Value, k: &str| j.get(k).map(|x| match x {
                                                    serde_json::Value::String(v) => v.clone(),
                                                    other => other.to_string(),
                                                }).unwrap_or_default();
                                                view! {
                                                    <tr>
                                                        <td>{g(&sv, "name")}</td>
                                                        <td>{g(&sv, "state")}</td>
                                                        <td>{g(&nd, "name")}</td>
                                                        <td>{g(&nd, "state")}</td>
                                                        <td class="num">{format!("{:.0}", nd.get("uptime").and_then(|x| x.as_f64()).unwrap_or(0.0) / 86400.0)}</td>
                                                    </tr>
                                                }
                                            }).collect_view().into_any()
                                        }}
                                    </tbody>
                                </table>

                                <table class="usage-table">
                                    <thead><tr><th>"svm"</th><th>"volume"</th><th>"state"</th><th>"used"</th><th>"size"</th><th>"%"</th><th>"snapmirror"</th></tr></thead>
                                    <tbody>
                                        {vols.into_iter().map(|r| {
                                            let g = |k: &str| r.get(k).cloned().unwrap_or(serde_json::Value::Null);
                                            let s = |k: &str| g(k).as_str().unwrap_or("").to_string();
                                            let n = |k: &str| g(k).as_f64().unwrap_or(0.0);
                                            let gb = |b: f64| format!("{:.1} GB", b / (1024.0*1024.0*1024.0));
                                            view! {
                                                <tr>
                                                    <td>{s("svm")}</td>
                                                    <td>{s("name")}</td>
                                                    <td>{s("state")}</td>
                                                    <td class="num">{gb(n("used"))}</td>
                                                    <td class="num">{gb(n("size"))}</td>
                                                    <td class="num">{format!("{:.1}%", n("pct"))}</td>
                                                    <td>
                                                        {if s("mirror").is_empty() {
                                                            view! { <span style="color:var(--dim)">"—"</span> }.into_any()
                                                        } else {
                                                            view! { <span class="chip ok">{s("mirror")}</span> }.into_any()
                                                        }}
                                                    </td>
                                                </tr>
                                            }
                                        }).collect_view()}
                                    </tbody>
                                </table>
                                <h3 style="font-size:13px;margin:14px 0 4px">"SnapMirror relationships"</h3>
                                <table class="usage-table">
                                    <thead><tr><th>"source"</th><th>"destination"</th><th>"state"</th><th>"healthy"</th><th>"lag"</th></tr></thead>
                                    <tbody>
                                        {if sm.is_empty() {
                                            view! { <tr><td colspan="5" style="color:var(--dim)">"no relationships on this cluster (they may be defined destination-side on the peer)"</td></tr> }.into_any()
                                        } else {
                                            sm.into_iter().map(|r| {
                                                let s = |k: &str| r.get(k).and_then(|x| x.as_str()).unwrap_or("").to_string();
                                                let h = r.get("healthy").and_then(|x| x.as_bool()).unwrap_or(false);
                                                view! {
                                                    <tr>
                                                        <td>{s("source")}</td>
                                                        <td>{s("destination")}</td>
                                                        <td>{s("state")}</td>
                                                        <td><span class=format!("chip {}", if h { "ok" } else { "crit" })>{if h { "true" } else { "false" }}</span></td>
                                                        <td>{s("lag")}</td>
                                                    </tr>
                                                }
                                            }).collect_view().into_any()
                                        }}
                                    </tbody>
                                </table>
                            }.into_any()
                        }
                    }}
                </section>

                <section class="panel" role="tabpanel" hidden=move || (tab.get() != "switch")>
                    {move || match switch_snap.get() {
                        None => view! { <p style="color:var(--dim)">"loading…"</p> }.into_any(),
                        Some(v) if !v.get("configured").and_then(|c| c.as_bool()).unwrap_or(false) =>
                            view! { <p style="color:var(--dim)">"no switch snapshot yet — the collector runs every 5 minutes"</p> }.into_any(),
                        Some(v) => {
                            let mems = v.get("members").and_then(|x| x.as_array()).cloned().unwrap_or_default();
                            let sps = v.get("stack_ports").and_then(|x| x.as_array()).cloned().unwrap_or_default();
                            let lags = v.get("port_channels").and_then(|x| x.as_array()).cloned().unwrap_or_default();
                            let vlans = v.get("vlans").and_then(|x| x.as_array()).cloned().unwrap_or_default();
                            let up = v.get("ports").and_then(|p| p.get("up")).and_then(|x| x.as_u64()).unwrap_or(0);
                            let down = v.get("ports").and_then(|p| p.get("down")).and_then(|x| x.as_u64()).unwrap_or(0);
                            let ver = v.get("version").and_then(|x| x.as_str()).unwrap_or("").to_string();
                            view! {
                                <p style="color:var(--dim);font-size:12px">
                                    {format!("stack fw {ver} · {} member(s) · {} stack link(s) · ports up {up} / down {down}", mems.len(), sps.len())}
                                </p>
                                <h3 style="font-size:13px;margin:10px 0 4px">"stack members"</h3>
                                <table class="usage-table">
                                    <thead><tr><th>"unit"</th><th>"role"</th><th>"status"</th></tr></thead>
                                    <tbody>
                                        {mems.into_iter().map(|m| {
                                            let g = |k: &str| m.get(k).map(|x| match x {
                                                serde_json::Value::String(v) => v.clone(),
                                                other => other.to_string(),
                                            }).unwrap_or_default();
                                            view! {
                                                <tr><td>{g("unit")}</td><td>{g("role")}</td>
                                                    <td><span class="chip ok">{g("status")}</span></td></tr>
                                            }
                                        }).collect_view()}
                                    </tbody>
                                </table>
                                <h3 style="font-size:13px;margin:12px 0 4px">"stack links"</h3>
                                <table class="usage-table">
                                    <thead><tr><th>"port"</th><th>"state"</th><th>"speed"</th></tr></thead>
                                    <tbody>
                                        {sps.into_iter().map(|p| {
                                            let g = |k: &str| p.get(k).map(|x| match x {
                                                serde_json::Value::String(v) => v.clone(),
                                                other => other.to_string(),
                                            }).unwrap_or_default();
                                            let st = g("state");
                                            view! {
                                                <tr><td>{g("port")}</td>
                                                    <td><span class=format!("chip {}", if st.contains("Up") { "ok" } else { "crit" })>{st.clone()}</span></td>
                                                    <td class="num">{g("speed")}</td></tr>
                                            }
                                        }).collect_view()}
                                    </tbody>
                                </table>
                                <h3 style="font-size:13px;margin:12px 0 4px">"port-channels"</h3>
                                <table class="usage-table">
                                    <thead><tr><th>"channel"</th><th>"active members"</th><th>"inactive"</th></tr></thead>
                                    <tbody>
                                        {lags.into_iter().map(|l| {
                                            let id = l.get("id").map(|x| x.to_string()).unwrap_or_default();
                                            let act = l.get("active").and_then(|x| x.as_array())
                                                .map(|a| a.iter().filter_map(|x| x.as_str()).collect::<Vec<_>>().join(", "))
                                                .unwrap_or_default();
                                            let ina = l.get("inactive").and_then(|x| x.as_array())
                                                .map(|a| a.iter().filter_map(|x| x.as_str()).collect::<Vec<_>>().join(", "))
                                                .unwrap_or_default();
                                            view! { <tr><td>{format!("Po{id}")}</td><td>{act}</td><td>{ina}</td></tr> }
                                        }).collect_view()}
                                    </tbody>
                                </table>
                                <h3 style="font-size:13px;margin:12px 0 4px">"vlans"</h3>
                                <table class="usage-table">
                                    <thead><tr><th>"id"</th><th>"name"</th><th>"state"</th></tr></thead>
                                    <tbody>
                                        {vlans.into_iter().map(|vl| {
                                            let g = |k: &str| vl.get(k).map(|x| match x {
                                                serde_json::Value::String(v) => v.clone(),
                                                other => other.to_string(),
                                            }).unwrap_or_default();
                                            view! { <tr><td>{g("id")}</td><td>{g("name")}</td><td>{g("state")}</td></tr> }
                                        }).collect_view()}
                                    </tbody>
                                </table>
                            }.into_any()
                        }
                    }}
                </section>

                <section class="panel" role="tabpanel" hidden=move || (tab.get() != "exchange")>
                    {move || match exchange.get() {
                        None => view! { <p style="color:var(--dim)">"loading…"</p> }.into_any(),
                        Some(v) if !v.get("configured").and_then(|c| c.as_bool()).unwrap_or(false) =>
                            view! { <p style="color:var(--dim)">"no Exchange snapshot yet — the collector runs every 5 minutes"</p> }.into_any(),
                        Some(v) => {
                            let servers = v.get("servers").and_then(|x| x.as_array()).cloned().unwrap_or_default();
                            let dag = v.get("dag").cloned().unwrap_or(serde_json::Value::Null);
                            let dag_name = jstr(&dag, "name");
                            let nodes = dag.get("nodes").and_then(|x| x.as_array()).cloned().unwrap_or_default();
                            let plan = exch_plan.get().unwrap_or(serde_json::Value::Null);
                            let ready = plan.get("ready").and_then(|x| x.as_bool()).unwrap_or(false);
                            let order = plan.get("order").and_then(|x| x.as_array()).cloned().unwrap_or_default();
                            let gates = plan.get("gates").and_then(|x| x.as_array()).cloned().unwrap_or_default();
                            let pgates = plan.get("servers").and_then(|x| x.as_array()).cloned().unwrap_or_default();
                            let steps = plan.get("steps").and_then(|x| x.as_array()).cloned().unwrap_or_default();
                            let copies = v.get("copies").and_then(|x| x.as_array()).cloned().unwrap_or_default();
                            let order_txt = order.iter().filter_map(|x| x.as_str()).collect::<Vec<_>>().join(" → ");
                            view! {
                                <p style="color:var(--dim);font-size:12px">
                                    {format!("DAG {} · members {}", if dag_name.is_empty() { "?" } else { &dag_name }, nodes.len())}
                                </p>
                                <table class="usage-table">
                                    <thead><tr>
                                        <th>"server"</th><th>"build"</th><th>"issues"</th><th>"queues"</th>
                                        <th>"OWA"</th><th>"Duo"</th><th>"uptime"</th><th>"reboot"</th>
                                        <th>"database copies"</th><th>"application errors (24 h)"</th>
                                    </tr></thead>
                                    <tbody>
                                        {servers.into_iter().map(|s| {
                                            let name = jstr(&s, "name");
                                            let build = jstr(&s, "build");
                                            let svc = s.get("services").cloned().unwrap_or(serde_json::Value::Null);
                                            let bad: Vec<String> = svc.as_object().map(|m| m.iter()
                                                .filter(|(_, v)| v.as_str().map(|x| x != "Running").unwrap_or(true))
                                                .map(|(k, v)| format!("{k}={}", v.as_str().unwrap_or("?")))
                                                .collect()).unwrap_or_default();
                                            let q = s.get("queues").cloned().unwrap_or(serde_json::Value::Null);
                                            let qtxt = format!("a{} s{} p{}", jnum(&q, "active_mailbox") as i64,
                                                               jnum(&q, "submission") as i64, jnum(&q, "poison") as i64);
                                            let qok = q.is_object() && jnum(&q, "active_mailbox") == 0.0
                                                && jnum(&q, "submission") == 0.0 && jnum(&q, "poison") == 0.0;
                                            let owa = s.get("owa").and_then(|o| o.get("status")).and_then(|x| x.as_u64()).unwrap_or(0);
                                            let duo = s.get("duoowa").and_then(|x| x.as_bool()).unwrap_or(false);
                                            let up = jnum(&s, "uptime_h");
                                            let pend = s.get("pending_reboot").and_then(|x| x.as_bool()).unwrap_or(false);
                                            let dbs = s.get("databases").and_then(|x| x.as_array()).cloned().unwrap_or_default();
                                            let db_txt = dbs.iter().map(|d| format!("{} {:.1}GB", jstr(d, "name"), jnum(d, "size_gb"))).collect::<Vec<_>>().join(", ");
                                            let errs = s.get("errors").and_then(|x| x.as_array()).cloned().unwrap_or_default();
                                            let err_txt = errs.iter().take(3).map(|e| format!("{}×{}", jstr(e, "provider"), jnum(e, "count") as i64)).collect::<Vec<_>>().join(", ");
                                            view! {
                                                <tr>
                                                    <td style="white-space:nowrap"><b>{name}</b></td>
                                                    <td>{build}</td>
                                                    <td>{if bad.is_empty() { view! { <span class="chip ok">"all services up"</span> }.into_any() }
                                                        else { view! { <span class="chip crit">{bad.join(" ")}</span> }.into_any() }}</td>
                                                    <td><span class=format!("chip {}", if qok { "ok" } else { "warn" })>{qtxt}</span></td>
                                                    <td><span class=format!("chip {}", if owa == 200 || owa == 302 { "ok" } else { "crit" })>{format!("{owa}")}</span></td>
                                                    <td><span class=format!("chip {}", if duo { "ok" } else { "warn" })>{if duo { "installed" } else { "missing" }}</span></td>
                                                    <td>{format!("{up:.1} h")}</td>
                                                    <td><span class=format!("chip {}", if pend { "warn" } else { "ok" })>{if pend { "pending" } else { "clear" }}</span></td>
                                                    <td>{db_txt}</td>
                                                    <td style="font-size:11px;color:var(--dim)">{err_txt}</td>
                                                </tr>
                                            }
                                        }).collect_view()}
                                    </tbody>
                                </table>

                                {(!copies.is_empty()).then(|| view! {
                                    <table class="usage-table" style="margin-top:12px">
                                        <thead><tr><th>"database copy"</th><th>"status"</th><th>"active"</th>
                                            <th>"copy queue"</th><th>"replay queue"</th><th>"content index"</th></tr></thead>
                                        <tbody>
                                            {copies.iter().map(|c| {
                                                let st = jstr(c, "status");
                                                let act = c.get("active").and_then(|x| x.as_bool()).unwrap_or(false);
                                                let ok = st == "Mounted" || st == "Healthy";
                                                view! { <tr>
                                                    <td>{jstr(c, "name")}</td>
                                                    <td><span class=format!("chip {}", if ok { "ok" } else { "crit" })>{st}</span></td>
                                                    <td>{if act { view! { <span class="chip ok">"active"</span> }.into_any() }
                                                        else { view! { <span style="color:var(--dim)">"passive"</span> }.into_any() }}</td>
                                                    <td>{format!("{}", jnum(c, "copy_queue") as i64)}</td>
                                                    <td>{format!("{}", jnum(c, "replay_queue") as i64)}</td>
                                                    <td>{jstr(c, "content_index")}</td>
                                                </tr> }
                                            }).collect_view()}
                                        </tbody>
                                    </table>
                                })}

                                <h3 style="margin:18px 0 6px">"Patch / reboot plan"</h3>
                                {if plan.is_null() {
                                    view! { <p style="color:var(--dim)">"plan unavailable — gateway not rebuilt or snapshot missing"</p> }.into_any()
                                } else {
                                    view! {
                                        <p style="font-size:12px;margin:6px 0">
                                            "change window status: "
                                            <span class=format!("chip {}", if ready { "ok" } else { "warn" })>
                                                {if ready { "all gates pass — safe to patch" } else { "blocked — fix failing gates" }}
                                            </span>
                                            {(!order_txt.is_empty()).then(|| view! {
                                                <span style="color:var(--dim)">{format!(" · reboot order: {order_txt}")}</span>
                                            })}
                                        </p>
                                        <table class="usage-table">
                                            <thead><tr><th>"gate"</th><th>"ok"</th><th>"detail"</th></tr></thead>
                                            <tbody>
                                                {gates.into_iter().map(|g| {
                                                    let ok = g.get("ok").and_then(|x| x.as_bool()).unwrap_or(false);
                                                    view! { <tr>
                                                        <td>{jstr(&g, "label")}</td>
                                                        <td><span class=format!("chip {}", if ok { "ok" } else { "crit" })>{if ok { "pass" } else { "fail" }}</span></td>
                                                        <td style="font-size:11px;color:var(--dim)">{jstr(&g, "detail")}</td>
                                                    </tr> }
                                                }).collect_view()}
                                            </tbody>
                                        </table>
                                        <table class="usage-table" style="margin-top:10px">
                                            <thead><tr><th>"server"</th><th>"gate"</th><th>"ok"</th><th>"detail"</th></tr></thead>
                                            <tbody>
                                                {pgates.into_iter().flat_map(|s| {
                                                    let sn = jstr(&s, "server");
                                                    let gl = s.get("gates").and_then(|x| x.as_array()).cloned().unwrap_or_default();
                                                    gl.into_iter().map(move |g| {
                                                        let ok = g.get("ok").and_then(|x| x.as_bool()).unwrap_or(false);
                                                        let sn = sn.clone();
                                                        view! { <tr>
                                                            <td>{sn}</td>
                                                            <td>{jstr(&g, "label")}</td>
                                                            <td><span class=format!("chip {}", if ok { "ok" } else { "crit" })>{if ok { "pass" } else { "fail" }}</span></td>
                                                            <td style="font-size:11px;color:var(--dim)">{jstr(&g, "detail")}</td>
                                                        </tr> }
                                                    }).collect_view()
                                                }).collect_view()}
                                            </tbody>
                                        </table>
                                        <table class="usage-table" style="margin-top:10px">
                                            <thead><tr><th>"phase"</th><th>"step"</th></tr></thead>
                                            <tbody>
                                                {steps.into_iter().map(|s| view! { <tr>
                                                    <td style="white-space:nowrap">{jstr(&s, "phase")}</td>
                                                    <td style="font-size:12px">{jstr(&s, "text")}</td>
                                                </tr> }).collect_view()}
                                            </tbody>
                                        </table>
                                    }.into_any()
                                }}
                            }.into_any()
                        }
                    }}
                </section>

                <section class="panel" role="tabpanel" hidden=move || (tab.get() != "audit")>
                    <table class="usage-table">
                        <thead><tr><th>"when"</th><th>"actor"</th><th>"method"</th><th>"path"</th><th>"status"</th></tr></thead>
                        <tbody>
                            {move || {
                                let mut rows = audit.get();
                                rows.sort_by(|a, b| b.ts.partial_cmp(&a.ts).unwrap_or(std::cmp::Ordering::Equal));
                                rows.into_iter().map(|r| view! {
                                    <tr>
                                        <td>{ago(r.ts)}</td>
                                        <td>{r.actor.clone()}</td>
                                        <td>{r.method.clone()}</td>
                                        <td style="font-family:var(--mono,monospace);font-size:12px">{r.path.clone()}</td>
                                        <td class="num">{r.status.to_string()}</td>
                                    </tr>
                                }).collect_view()
                            }}
                        </tbody>
                    </table>
                    <p style="color:var(--dim);font-size:12px">
                        "every write the dashboard performs is appended to the audit log; the actor is the client address unless the reverse proxy passes X-Auth-User."
                    </p>
                </section>

                <section class="panel" role="tabpanel" hidden=move || (tab.get() != "tasks")>
                    <table>
                        <thead>
                            <tr>
                                <th>"started"</th><th>"node"</th><th>"type"</th>
                                <th>"status"</th><th>"user"</th>
                            </tr>
                        </thead>
                        <tbody>
                            {move || {
                                let mut list = tasks.get();
                                list.sort_by(|a, b| b.starttime.partial_cmp(&a.starttime).unwrap_or(std::cmp::Ordering::Equal));
                                list.into_iter().take(40).map(|t| {
                                    view! {
                                        <tr style="cursor:pointer" on:click={
                                            let upid = t.upid.clone();
                                            let node = t.node.clone();
                                            move |_| task_target.set(Some((node.clone(), upid.clone())))
                                        }>
                                            <td>{ago(t.starttime)}</td>
                                            <td>{t.node.clone()}</td>
                                            <td>{t.task_type.clone()}</td>
                                            <td><span class=format!("state {}", t.status.to_lowercase())>{t.status.clone()}</span></td>
                                            <td>{t.user.clone()}</td>
                                        </tr>
                                    }
                                }).collect_view()
                            }}
                        </tbody>
                    </table>
                </section>
            </main>
        </div>

        {move || menu.get().map(|(node, x, y)| {
            let n = node.clone();
            let up_n = node.clone();
            view! {
                <div class="context-menu" style=format!("position:fixed;left:{x}px;top:{y}px;z-index:50")>
                    <div class="ctx-head" style="padding:4px 8px;color:var(--dim);font-size:12px">{node.clone()}</div>
                    <button on:click=move |_| {
                        menu.set(None);
                        request_plan(n.clone());
                    }>"enter maintenance mode…"</button>
                    <button on:click=move |_| {
                        menu.set(None);
                        open_updates(up_n.clone());
                    }>"check host updates…"</button>

                    <hr/>
                    <button on:click=move |_| {
                        menu.set(None);
                        c_node.set(node.clone());
                        c_vmid.set(String::new());
                        c_name.set(String::new());
                        create.set(Some("vm".into()));
                    }>"new VM on this host…"</button>
                </div>
            }
        })}

        {move || plan.get().map(|p| view! {
            <div class="modal">
                <div class="dialog">
                    <h2>{format!("maintenance plan — {}", p.host)}</h2>
                    <p>{format!("{} migration(s), {} shutdown(s)", p.vms.len(), p.shutdowns.len())}</p>
                    <table>
                        <thead><tr><th>"VM"</th><th>"type"</th><th>"memory"</th><th>"action"</th></tr></thead>
                        <tbody>
                            {p.vms.iter().map(|v| view! {
                                <tr>
                                    <td>{v.name.clone()}</td>
                                    <td>{v.vm_type.clone()}</td>
                                    <td>{gib(v.mem)}</td>
                                    <td>{format!("migrate → {}", v.target)}</td>
                                </tr>
                            }).collect_view()}
                            {p.shutdowns.iter().map(|s| view! {
                                <tr class="stop">
                                    <td>{s.name.clone()}</td>
                                    <td>"—"</td>
                                    <td>"—"</td>
                                    <td>{format!("shut down ({})", s.reason)}</td>
                                </tr>
                            }).collect_view()}
                        </tbody>
                    </table>
                    <ul class="targets">
                        {p.targets.iter().map(|t| view! {
                            <li>{format!("{}: assigned {} of {}, free after {}", t.node, gib(t.assigned), gib(t.maxmem), gib(t.free_after))}</li>
                        }).collect_view()}
                    </ul>
                    {(!p.warnings.is_empty()).then(|| view! {
                        <ul class="warn">{p.warnings.iter().map(|w| view! { <li>{w.clone()}</li> }).collect_view()}</ul>
                    })}
                    <div class="actions">
                        <button class="btn btn-primary" on:click=run_plan>"execute"</button>
                        <button class="btn" on:click=move |_| plan.set(None)>"cancel"</button>
                    </div>
                </div>
            </div>
        })}

        {move || dc_menu.get().map(|(x, y)| view! {
            <div class="context-menu" style=format!("position:fixed;left:{x}px;top:{y}px;z-index:58")>
                <div style="padding:4px 8px;color:var(--dim);font-size:12px">"datacenter"</div>
                <button on:click=move |_| {
                    dc_menu.set(None);
                    c_node.set(nodes.get().first().map(|n| n.node.clone()).unwrap_or_default());
                    c_vmid.set(String::new()); c_name.set(String::new());
                    create.set(Some("vm".into()));
                }>"new VM…"</button>
                <button on:click=move |_| {
                    dc_menu.set(None);
                    c_node.set(nodes.get().first().map(|n| n.node.clone()).unwrap_or_default());
                    c_iface.set(String::new());
                    create.set(Some("network".into()));
                }>"new network…"</button>
                <button on:click=move |_| {
                    dc_menu.set(None);
                    c_storage.set(String::new()); c_path.set(String::new());
                    create.set(Some("storage".into()));
                }>"new storage…"</button>
            </div>
        })}

        {move || dvm.get().map(|vm| {
            let vm_enable = vm.clone();
            let on_close = Callback::new(move |_| { dvm.set(None); detail.set(None); });
            let on_enable = Callback::new(move |_| {
                let v = vm_enable.clone();
                let r = reload;
                leptos::task::spawn_local(async move {
                    let u = format!("/api/pve/nodes/{}/{}/{}/config", v.node, v.vm_type, v.vmid);
                    if let Err(e) = post_form(&u, "agent=1".to_string()).await {
                        error.set(Some(format!("enable agent: {e}")));
                    }
                    r();
                });
            });
            let vm_action = vm.clone();
            let act = Callback::new(move |verb: &'static str| {
                let v = vm_action.clone();
                let r = reload;
                leptos::task::spawn_local(async move {
                    let u = format!("/api/pve/nodes/{}/{}/{}/status/{}", v.node, v.vm_type, v.vmid, verb);
                    if let Err(e) = post_form(&u, String::new()).await {
                        error.set(Some(format!("{verb}: {e}")));
                    }
                    r();
                });
            });
            let on_start = Callback::new(move |_| act.run("start"));
            let on_shutdown = Callback::new(move |_| act.run("shutdown"));
            let vm_console = vm.clone();
            let on_console = Callback::new(move |_| {
                let u = format!("/console.html?node={}&type={}&vmid={}",
                    urlencoding::encode(&vm_console.node),
                    urlencoding::encode(&vm_console.vm_type), vm_console.vmid);
                if let Some(w) = web_sys::window() { let _ = w.open_with_url(&u); }
            });
            view! { <VmDetail vm=vm.clone() detail=detail on_close=on_close on_enable=on_enable
                     on_start=on_start on_shutdown=on_shutdown on_console=on_console /> }
        })}

        {move || snap_target.get().map(|t| {
            let on_close = Callback::new(move |_| snap_target.set(None));
            view! { <panels::Snapshots vm=t on_close=on_close error=error /> }
        })}

        {move || task_target.get().map(|(node, upid)| {
            let on_close = Callback::new(move |_| task_target.set(None));
            view! { <panels::TaskLog node=node upid=upid on_close=on_close error=error /> }
        })}

        {move || clone_vm.get().map(|vm| view! {
            <div class="modal">
                <div class="dialog">
                    <h2>{format!("clone {} ({})", if vm.name.is_empty() { format!("vm{}", vm.vmid) } else { vm.name.clone() }, vm.vmid)}</h2>
                    <p><input placeholder="new VMID (required)" prop:value=move || k_newid.get()
                        on:input=move |e| k_newid.set(event_target_value(&e)) /></p>
                    <p><input placeholder="name" prop:value=move || k_name.get()
                        on:input=move |e| k_name.set(event_target_value(&e)) /></p>
                    <p><input placeholder="target node (blank = same host)" prop:value=move || k_target.get()
                        on:input=move |e| k_target.set(event_target_value(&e)) /></p>
                    <p><input placeholder="target storage (blank = source storage)" prop:value=move || k_storage.get()
                        on:input=move |e| k_storage.set(event_target_value(&e)) /></p>
                    <p>
                        <label><input type="checkbox" prop:checked=move || c_full.get()
                            on:change=move |e| c_full.set(event_target_checked(&e)) /> " full clone (independent disks)"</label>
                    </p>
                    {move || (!c_full.get()).then(|| view! {
                        <p><input placeholder="snapshot name (linked clone needs a snapshot)" prop:value=move || k_snap.get()
                            on:input=move |e| k_snap.set(event_target_value(&e)) /></p>
                    })}
                    <p style="color:var(--dim);font-size:12px">
                        "full = separate disks; linked = shares the source snapshot and must stay on the same storage."
                    </p>
                    <div class="actions">
                        <button class="btn btn-primary" on:click=submit_clone>"clone"</button>
                        <button class="btn" on:click=move |_| clone_vm.set(None)>"cancel"</button>
                    </div>
                </div>
            </div>
        })}

        {move || edit_vm.get().map(|vm| view! {
            <div class="modal">
                <div class="dialog">
                    <h2>{format!("edit hardware — {} ({})", vm.name, vm.vmid)}</h2>
                    <p><input placeholder="cores" prop:value=move || e_cores.get()
                        on:input=move |e| e_cores.set(event_target_value(&e)) /></p>
                    <p><input placeholder="sockets" prop:value=move || e_sockets.get()
                        on:input=move |e| e_sockets.set(event_target_value(&e)) /></p>
                    <p><input placeholder="memory MB" prop:value=move || e_mem.get()
                        on:input=move |e| e_mem.set(event_target_value(&e)) /></p>
                    <p style="color:var(--dim);font-size:12px">
                        "cores/memory apply to the next boot; a running guest must be stopped and started"
                    </p>
                    <div class="actions">
                        <button class="btn btn-primary" on:click=submit_edit>"save"</button>
                        <button class="btn" on:click=move |_| edit_vm.set(None)>"cancel"</button>
                    </div>
                </div>
            </div>
        })}

        {move || create.get().map(|kind| {
            let title = match kind.as_str() {
                "vm" => "create VM",
                "network" => "create network (bridge)",
                _ => "create storage",
            };
            view! {
                <div class="modal">
                    <div class="dialog">
                        <h2>{title}</h2>
                        {match kind.as_str() {
                            "vm" => view! {
                                <div>
                                    <p><input placeholder="node" prop:value=move || c_node.get()
                                        on:input=move |e| c_node.set(event_target_value(&e)) /></p>
                                    <p><input placeholder="vmid (e.g. 140)" prop:value=move || c_vmid.get()
                                        on:input=move |e| c_vmid.set(event_target_value(&e)) /></p>
                                    <p><input placeholder="name" prop:value=move || c_name.get()
                                        on:input=move |e| c_name.set(event_target_value(&e)) /></p>
                                    <p><input placeholder="memory MB" prop:value=move || c_mem.get()
                                        on:input=move |e| c_mem.set(event_target_value(&e)) /></p>
                                    <p><input placeholder="cores" prop:value=move || c_cores.get()
                                        on:input=move |e| c_cores.set(event_target_value(&e)) /></p>
                                </div>
                            }.into_any(),
                            "network" => view! {
                                <div>
                                    <p><input placeholder="node" prop:value=move || c_node.get()
                                        on:input=move |e| c_node.set(event_target_value(&e)) /></p>
                                    <p><input placeholder="iface (e.g. vmbr10)" prop:value=move || c_iface.get()
                                        on:input=move |e| c_iface.set(event_target_value(&e)) /></p>
                                    <p style="color:var(--dim);font-size:12px">
                                        "creates a bridge on that node; VLANs are added to the switch separately"
                                    </p>
                                </div>
                            }.into_any(),
                            _ => view! {
                                <div>
                                    <p><input placeholder="storage id (e.g. backup2)" prop:value=move || c_storage.get()
                                        on:input=move |e| c_storage.set(event_target_value(&e)) /></p>
                                    <p><input placeholder="content (iso,images)" prop:value=move || c_content.get()
                                        on:input=move |e| c_content.set(event_target_value(&e)) /></p>
                                    <p><input placeholder="path (dir/nfs export)" prop:value=move || c_path.get()
                                        on:input=move |e| c_path.set(event_target_value(&e)) /></p>
                                </div>
                            }.into_any(),
                        }}
                        <div class="actions">
                            <button class="btn btn-primary" on:click=submit_create>"create"</button>
                            <button class="btn" on:click=move |_| create.set(None)>"cancel"</button>
                        </div>
                    </div>
                </div>
            }
        })}

        {move || vm_menu.get().map(|(vm, x, y)| {
            let running = vm.status == "running";
            let v_start = vm.clone();
            let v_stop = vm.clone();
            let v_stop2 = vm.clone();
            let v_reboot = vm.clone();
            let v_copy = vm.clone();
            let v_copy2 = vm.clone();
            let v_copy3 = vm.clone();
            let v_snap = vm.clone();
            let v_backup = vm.clone();
            let v_mig = vm.clone();
            let v_console = vm.clone();
            let targets: Vec<String> = nodes.get().into_iter()
                .filter(|n| n.node != vm.node && n.status == "online")
                .map(|n| n.node)
                .collect();
            view! {
                <div class="context-menu" style=format!("position:fixed;left:{x}px;top:{y}px;z-index:55")>
                    <div style="padding:4px 8px;color:var(--dim);font-size:12px">
                        {format!("{} ({})", vm.name, vm.vmid)}
                    </div>
                    <button disabled=running on:click=move |_| {
                        vm_menu.set(None);
                        let r = reload;
                        let u = format!("/api/pve/nodes/{}/{}/{}/status/start", v_start.node, v_start.vm_type, v_start.vmid);
                        leptos::task::spawn_local(async move {
                            if let Err(e) = post_form(&u, String::new()).await { error.set(Some(format!("start: {e}"))); }
                            r();
                        });
                    }>"start"</button>
                    <button disabled=!running on:click=move |_| {
                        vm_menu.set(None);
                        let r = reload;
                        let u = format!("/api/pve/nodes/{}/{}/{}/status/shutdown", v_stop.node, v_stop.vm_type, v_stop.vmid);
                        leptos::task::spawn_local(async move {
                            if let Err(e) = post_form(&u, String::new()).await { error.set(Some(format!("shutdown: {e}"))); }
                            r();
                        });
                    }>"shutdown"</button>
                    <button disabled=!running on:click=move |_| {
                        vm_menu.set(None);
                        let r = reload;
                        let u = format!("/api/pve/nodes/{}/{}/{}/status/reboot", v_reboot.node, v_reboot.vm_type, v_reboot.vmid);
                        leptos::task::spawn_local(async move {
                            if let Err(e) = post_form(&u, String::new()).await { error.set(Some(format!("reboot: {e}"))); }
                            r();
                        });
                    }>"reboot"</button>
                    <button on:click=move |_| {
                        vm_menu.set(None);
                        let u = format!("/console.html?node={}&type={}&vmid={}",
                            urlencoding::encode(&v_console.node), urlencoding::encode(&v_console.vm_type), v_console.vmid);
                        if let Some(w) = web_sys::window() { let _ = w.open_with_url(&u); }
                    }>"console"</button>
                    <button on:click=move |_| {
                        vm_menu.set(None);
                        let r = reload;
                        let u = format!("/api/pve/nodes/{}/{}/{}/status/stop", v_stop2.node, v_stop2.vm_type, v_stop2.vmid);
                        leptos::task::spawn_local(async move {
                            if let Err(e) = post_form(&u, String::new()).await { error.set(Some(format!("stop: {e}"))); }
                            r();
                        });
                    }>"stop (hard)"</button>
                    <button on:click=move |_| {
                        vm_menu.set(None);
                        open_edit(v_copy2.clone());
                    }>"edit hardware…"</button>
                    <button on:click=move |_| {
                        vm_menu.set(None);
                        open_clone(v_copy3.clone());
                    }>"clone…"</button>
                    <button on:click=move |_| {
                        vm_menu.set(None);
                        snap_target.set(Some((v_snap.node.clone(), v_snap.vm_type.clone(), v_snap.vmid)));
                    }>"snapshots…"</button>
                    <button on:click=move |_| {
                        vm_menu.set(None);
                        let v = v_backup.clone();
                        let r = reload;
                        leptos::task::spawn_local(async move {
                            let u = format!("/api/pve/nodes/{}/vzdump", v.node);
                            let body = format!("vmid={}&storage=backup&mode=snapshot", v.vmid);
                            if let Err(e) = post_form(&u, body).await { error.set(Some(format!("backup: {e}"))); }
                            r();
                        });
                    }>"backup now"</button>
                    <hr/>
                    <button on:click=move |_| vm_sub.update(|s| *s = !*s)>"migrate →"</button>
                    {move || vm_sub.get().then(|| {
                        let vm = v_mig.clone();
                        let targets = targets.clone();
                        view! {
                            <div>
                                {targets.into_iter().map(|t| {
                                    let vm2 = vm.clone();
                                    let t2 = t.clone();
                                    view! {
                                        <button style="padding-left:20px" on:click=move |_| {
                                            vm_menu.set(None);
                                            let r = reload;
                                            let online = if vm2.status == "running" { "1" } else { "0" };
                                            let u = format!("/api/pve/nodes/{}/{}/{}/migrate", vm2.node, vm2.vm_type, vm2.vmid);
                                            let body = format!("target={}&online={}", t2, online);
                                            leptos::task::spawn_local(async move {
                                                if let Err(e) = post_form(&u, body).await { error.set(Some(format!("migrate: {e}"))); }
                                                r();
                                            });
                                        }>{t.clone()}</button>
                                    }
                                }).collect_view()}
                            </div>
                        }
                    })}
                    <hr/>
                    <button on:click=move |_| {
                        vm_menu.set(None);
                        let _ = js_sys::eval(&format!("navigator.clipboard && navigator.clipboard.writeText('{}')", v_copy.vmid));
                    }>"copy VMID"</button>
                </div>
            }
        })}

        {move || up_node.get().map(|node| {
            let n_scan = node.clone();
            let refresh = move |_| do_scan(n_scan.clone());
            view! {
                <div class="modal">
                    <div class="dialog">
                        <h2>{format!("host updates — {node}")}</h2>
                        <p>{move || up_status.get()}</p>
                        {move || up_list.get().map(|v| {
                            let pkgs = v.get("updates").and_then(|u| u.as_array()).cloned().unwrap_or_default();
                            let reboot = v.get("reboot_required").and_then(|b| b.as_bool()).unwrap_or(false);
                            view! {
                                <p>
                                    {if pkgs.is_empty() {
                                        "no packages pending".to_string()
                                    } else {
                                        format!("{} package(s) pending", pkgs.len())
                                    }}
                                    {reboot.then(|| view! {
                                        <span class="chip warn" style="margin-left:8px">"reboot required"</span>
                                    })}
                                </p>
                                <table>
                                    <thead><tr><th>"package"</th><th>"installed"</th><th>"available"</th></tr></thead>
                                    <tbody>
                                        {pkgs.into_iter().map(|p| {
                                            let g = |k: &str| p.get(k).and_then(|x| x.as_str()).unwrap_or("").to_string();
                                            view! { <tr><td>{g("Package")}</td><td>{g("OldVersion")}</td><td>{g("Version")}</td></tr> }
                                        }).collect_view()}
                                    </tbody>
                                </table>
                            }.into_any()
                        })}
                        <div class="actions">
                            <button class="btn" disabled=move || up_busy.get() on:click=refresh>"rescan"</button>
                            <button class="btn btn-primary" disabled=move || up_busy.get() on:click=apply_updates>"apply updates"</button>
                            <button class="btn" disabled=move || up_busy.get() on:click=reboot_host>"reboot host"</button>
                            <button class="btn" on:click=move |_| { up_node.set(None); up_list.set(None); }>"close"</button>
                        </div>
                    </div>
                </div>
            }
        })}

        {move || exec.get().map(|r| view! {
            <div class="modal">
                <div class="dialog">
                    <h2>{if r.interrupted { "maintenance interrupted" } else if r.drained { "host drained — safe to patch" } else { "NOT drained — do not patch" }}</h2>
                    <p>{format!("{} action result(s)", r.results.len())}</p>
                    {(!r.diagnosis.is_empty()).then(|| view! {
                        <p class="banner">{r.diagnosis.clone()}</p>
                    })}
                    {r.interrupted.then(|| view! {
                        <p>"The host rebooted or dropped off mid-run. Re-run the plan once it is back; nothing was left half-migrated silently."</p>
                    })}
                    {(!r.still_running.is_empty()).then(|| view! {
                        <p class="banner">{format!("still running: {}", r.still_running.len())}</p>
                    })}
                    <div class="actions"><button class="btn" on:click=move |_| exec.set(None)>"close"</button></div>
                </div>
            </div>
        })}
    }
}

#[wasm_bindgen::prelude::wasm_bindgen(start)]
pub fn start() {
    console_error_panic_hook::set_once();
    leptos::mount::mount_to_body(App);
}
