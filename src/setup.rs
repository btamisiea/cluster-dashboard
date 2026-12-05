//! First-run setup wizard and config loading.
//!
//! The packaged container / ISO / appliance ships with **no** endpoint
//! defaults. Until a config file exists the gateway serves `/setup`, a single
//! page that collects the Proxmox endpoint(s), credentials, storage names,
//! appliance network settings and whether an unclustered multi-host site
//! should be clustered. Saving writes `DASHBOARD_CONFIG` (default
//! `/data/config.json`, mode 0600) and the process is restarted.
//!
//! On startup `apply_config_env()` maps that JSON onto the environment
//! variables the rest of the gateway already reads, so every value has one
//! source of truth and env vars still win when set explicitly.

use std::path::PathBuf;

use axum::{
    http::StatusCode,
    response::{Html, IntoResponse, Response},
    Json,
};
use serde_json::{json, Value};

use crate::App;

pub fn config_path() -> PathBuf {
    PathBuf::from(std::env::var("DASHBOARD_CONFIG").unwrap_or_else(|_| "/data/config.json".into()))
}

/// True when no usable config was supplied by file or environment.
pub fn unconfigured() -> bool {
    let has_token = std::env::var("PVE_TOKEN").map(|v| !v.is_empty()).unwrap_or(false);
    let has_password = std::env::var("PVE_USER").map(|v| !v.is_empty()).unwrap_or(false)
        && std::env::var("PVE_PASSWORD").map(|v| !v.is_empty()).unwrap_or(false);
    !(has_token || has_password)
}

fn set_if_absent(key: &str, val: Option<&Value>) {
    if std::env::var(key).is_ok() {
        return;
    }
    let s = match val {
        Some(Value::String(s)) => s.clone(),
        Some(Value::Array(a)) => a.iter().filter_map(|x| x.as_str()).collect::<Vec<_>>().join(","),
        Some(Value::Bool(b)) => (if *b { "1" } else { "0" }).to_string(),
        Some(Value::Number(n)) => n.to_string(),
        _ => return,
    };
    if !s.is_empty() {
        std::env::set_var(key, s);
    }
}

/// Load the saved config into the environment. Explicit env vars win.
pub fn apply_config_env() {
    let path = config_path();
    let Ok(text) = std::fs::read_to_string(&path) else { return };
    let Ok(cfg) = serde_json::from_str::<Value>(&text) else {
        eprintln!("setup: {} is not valid JSON; ignoring", path.display());
        return;
    };
    let pve = cfg.get("pve").cloned().unwrap_or(Value::Null);
    if let Some(first) = pve.get("endpoints").and_then(|v| v.as_array()).and_then(|a| a.first()) {
        set_if_absent("PVE_API_URL", Some(first));
    }
    let auth = pve.get("auth").and_then(|v| v.as_str()).unwrap_or("token");
    if auth == "password" {
        set_if_absent("PVE_USER", pve.get("user"));
        set_if_absent("PVE_PASSWORD", pve.get("password"));
    } else {
        set_if_absent("PVE_TOKEN", pve.get("token"));
    }
    let storages = cfg.get("storages").cloned().unwrap_or(Value::Null);
    set_if_absent("ISO_STORAGE", storages.get("iso"));
    set_if_absent("VM_STORAGE", storages.get("vm"));
    set_if_absent("SITE_NAME", cfg.get("site_name"));
    set_if_absent("GPU_NOTE", cfg.get("ui").and_then(|u| u.get("gpu_note")));
    let ldap = cfg.get("auth").cloned().unwrap_or(Value::Null);
    set_if_absent("LDAP_URLS", ldap.get("ldap_urls"));
    set_if_absent("LDAP_BASE_DN", ldap.get("base_dn"));
    set_if_absent("AUTH_NETBIOS", ldap.get("netbios"));
    if cfg.get("cluster").and_then(|c| c.get("create")).and_then(|v| v.as_bool()).unwrap_or(false) {
        set_if_absent("CLUSTER_CREATE_REQUESTED", Some(&json!(true)));
    }
}

/// The wizard is available only while the instance is unconfigured, unless
/// SETUP_FORCE=1 is set for reconfiguration.
fn enabled() -> bool {
    unconfigured() || std::env::var("SETUP_FORCE").as_deref() == Ok("1")
}

pub async fn page() -> Response {
    if !enabled() {
        return (StatusCode::NOT_FOUND, "setup already completed").into_response();
    }
    if !unconfigured() {
        return setup_page().into_response();
    }
    setup_page().into_response()
}

fn setup_page() -> Html<String> {
    Html(SETUP_HTML.to_string())
}

/// Probe one or more PVE endpoints and report cluster/standalone state.
pub async fn probe(Json(body): Json<Value>) -> Response {
    if !enabled() {
        return (StatusCode::FORBIDDEN, Json(json!({"error": "already configured"}))).into_response();
    }
    let endpoints: Vec<String> = body
        .get("pve")
        .and_then(|p| p.get("endpoints"))
        .and_then(|v| v.as_array())
        .map(|a| {
            a.iter()
                .filter_map(|x| x.as_str())
                .map(|s| s.trim().trim_end_matches('/').to_string())
                .filter(|s| !s.is_empty())
                .collect()
        })
        .unwrap_or_default();
    if endpoints.is_empty() {
        return Json(json!({"error": "no endpoints supplied"})).into_response();
    }
    let pve = body.get("pve").cloned().unwrap_or(Value::Null);
    let auth = pve.get("auth").and_then(|v| v.as_str()).unwrap_or("token");
    let token = pve.get("token").and_then(|v| v.as_str()).unwrap_or("");
    let user = pve.get("user").and_then(|v| v.as_str()).unwrap_or("");
    let password = pve.get("password").and_then(|v| v.as_str()).unwrap_or("");
    let verify = body.get("verify_tls").and_then(|v| v.as_bool()).unwrap_or(false);

    let client = match reqwest::Client::builder()
        .danger_accept_invalid_certs(!verify)
        .timeout(std::time::Duration::from_secs(12))
        .build()
    {
        Ok(c) => c,
        Err(e) => return Json(json!({"error": e.to_string()})).into_response(),
    };

    let mut hosts = Vec::new();
    for ep in &endpoints {
        // PVE accepts either an API token header or a ticket cookie; Basic auth
        // is not supported, so password mode logs in first.
        let ticket = if auth == "password" {
            let url = format!("{ep}/api2/json/access/ticket");
            match client
                .post(url)
                .form(&[("username", user), ("password", password)])
                .send()
                .await
            {
                Ok(r) if r.status().is_success() => r
                    .json::<Value>()
                    .await
                    .ok()
                    .and_then(|v| v.get("data").and_then(|d| d.get("ticket")).and_then(|t| t.as_str()).map(str::to_string)),
                Ok(r) => {
                    hosts.push(json!({"endpoint": ep, "reachable": false,
                                      "error": format!("login rejected: HTTP {}", r.status())}));
                    continue;
                }
                Err(e) => {
                    hosts.push(json!({"endpoint": ep, "reachable": false, "error": e.to_string()}));
                    continue;
                }
            }
        } else {
            None
        };
        if auth == "password" && ticket.is_none() {
            hosts.push(json!({"endpoint": ep, "reachable": false, "error": "no ticket in login response"}));
            continue;
        }
        let get = |path: &str| {
            let url = format!("{ep}/api2/json{path}");
            let r = client.get(url);
            if auth == "password" {
                r.header("Cookie", format!("PVEAuthCookie={}", ticket.as_deref().unwrap_or("")))
            } else {
                r.header("Authorization", format!("PVEAPIToken={token}"))
            }
        };
        let version_txt = match get("/version").send().await {
            Ok(resp) if resp.status().is_success() => resp
                .json::<Value>()
                .await
                .ok()
                .and_then(|v| v.get("data").and_then(|d| d.get("version")).and_then(|x| x.as_str()).map(str::to_string))
                .unwrap_or_default(),
            Ok(resp) => {
                hosts.push(json!({"endpoint": ep, "reachable": false, "error": format!("HTTP {}", resp.status())}));
                continue;
            }
            Err(e) => {
                hosts.push(json!({"endpoint": ep, "reachable": false, "error": e.to_string()}));
                continue;
            }
        };
        let cluster = match get("/cluster/status").send().await {
            Ok(r) => r.json::<Value>().await.ok(),
            Err(_) => None,
        };
        let nodes = match get("/nodes").send().await {
            Ok(r) => r.json::<Value>().await.ok(),
            Err(_) => None,
        };
        let node_list: Vec<String> = nodes
            .as_ref()
            .and_then(|v| v.get("data"))
            .and_then(|d| d.as_array())
            .map(|a| a.iter().filter_map(|n| n.get("node").and_then(|x| x.as_str()).map(str::to_string)).collect())
            .unwrap_or_default();
        let (cluster_name, quorate) = cluster
            .as_ref()
            .and_then(|v| v.get("data"))
            .and_then(|d| d.as_array())
            .map(|a| {
                let c = a.iter().find(|e| e.get("type").and_then(|t| t.as_str()) == Some("cluster"));
                (
                    c.and_then(|e| e.get("name")).and_then(|n| n.as_str()).unwrap_or("").to_string(),
                    c.and_then(|e| e.get("quorate")).and_then(|q| q.as_u64()).unwrap_or(0) > 0,
                )
            })
            .unwrap_or_default();
        hosts.push(json!({
            "endpoint": ep, "reachable": true, "version": version_txt,
            "nodes": node_list, "cluster": cluster_name, "quorate": quorate,
        }));
    }

    let reachable = hosts.iter().filter(|h| h.get("reachable").and_then(|v| v.as_bool()).unwrap_or(false)).count();
    let clustered = hosts.iter().any(|h| !h.get("cluster").and_then(|v| v.as_str()).unwrap_or("").is_empty());
    let total_nodes: usize = hosts
        .iter()
        .filter_map(|h| h.get("nodes").and_then(|v| v.as_array()).map(|a| a.len()))
        .sum();
    Json(json!({
        "hosts": hosts,
        "reachable": reachable,
        "clustered": clustered,
        "suggest_cluster": !clustered && reachable > 0 && total_nodes > 1,
        "node_count": total_nodes,
    }))
    .into_response()
}

/// Validate the submission again, write the config file, report what the
/// wizard could not do itself (cluster creation, network changes).
pub async fn save(Json(body): Json<Value>) -> Response {
    if !enabled() {
        return (StatusCode::FORBIDDEN, Json(json!({"error": "already configured"}))).into_response();
    }
    let pve = body.get("pve").cloned().unwrap_or(Value::Null);
    let auth = pve.get("auth").and_then(|v| v.as_str()).unwrap_or("token");
    let ok = match auth {
        "password" => {
            !pve.get("user").and_then(|v| v.as_str()).unwrap_or("").is_empty()
                && !pve.get("password").and_then(|v| v.as_str()).unwrap_or("").is_empty()
        }
        _ => !pve.get("token").and_then(|v| v.as_str()).unwrap_or("").is_empty(),
    };
    if !ok {
        return (StatusCode::BAD_REQUEST, Json(json!({"error": "missing credentials"}))).into_response();
    }
    let path = config_path();
    if let Some(dir) = path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    let text = match serde_json::to_string_pretty(&body) {
        Ok(t) => t,
        Err(e) => return (StatusCode::BAD_REQUEST, Json(json!({"error": e.to_string()}))).into_response(),
    };
    if let Err(e) = std::fs::write(&path, text) {
        return (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({"error": e.to_string()}))).into_response();
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600));
    }
    let wants_cluster = body.get("cluster").and_then(|c| c.get("create")).and_then(|v| v.as_bool()).unwrap_or(false);
    Json(json!({
        "ok": true,
        "config": path.display().to_string(),
        "restart": true,
        // The gateway cannot run pvecm itself; the appliance/ISO first-boot
        // helper picks this flag up, containers get the commands to run.
        "cluster_create_requested": wants_cluster,
        "cluster_commands": if wants_cluster { json!([
            "pvecm create <cluster-name>",
            "pvecm add <first-node-ip>   # on each additional host"
        ]) } else { Value::Null },
    }))
    .into_response()
}

pub async fn status() -> Json<Value> {
    Json(json!({
        "configured": !unconfigured(),
        "config_path": config_path().display().to_string(),
        "setup_available": enabled(),
    }))
}

/// Minimal, dependency-free wizard page. Deliberately plain HTML so it works
/// before any static assets or login gate exist.
const SETUP_HTML: &str = r#"<!doctype html>
<html lang="en"><head><meta charset="utf-8">
<meta name="viewport" content="width=device-width,initial-scale=1">
<title>Cluster dashboard setup</title>
<style>
 body{font:14px/1.45 system-ui,sans-serif;background:#0d1117;color:#e6edf3;margin:0;padding:32px}
 main{max-width:760px;margin:0 auto}
 h1{font-size:20px;margin:0 0 4px} p.lead{color:#9aa4b2;margin:0 0 24px}
 fieldset{border:1px solid #2a2f3a;border-radius:8px;margin:0 0 18px;padding:14px 16px}
 legend{padding:0 6px;color:#9aa4b2;font-size:12px;text-transform:uppercase;letter-spacing:.05em}
 label{display:block;margin:10px 0 4px;font-size:12.5px}
 input,select{width:100%;box-sizing:border-box;background:#161b22;border:1px solid #2a2f3a;
   border-radius:6px;color:inherit;padding:8px 10px;font:inherit}
 .row{display:grid;grid-template-columns:1fr 1fr;gap:12px}
 .hint{color:#9aa4b2;font-size:12px;margin-top:4px}
 button{background:#1f6feb;border:0;border-radius:6px;color:#fff;padding:10px 18px;font:inherit;cursor:pointer}
 button.secondary{background:#21262d;border:1px solid #2a2f3a}
 #result{white-space:pre-wrap;margin-top:16px;font-family:ui-monospace,monospace;font-size:12px}
 .ok{color:#3fb950}.bad{color:#f85149}
</style></head><body><main>
<h1>Cluster dashboard setup</h1>
<p class="lead">One-time configuration. Values are written to the data volume and used on every start.</p>

<fieldset><legend>Identity</legend>
 <label for="site">Site name (dashboard title)</label>
 <input id="site" value="Cluster dashboard">
</fieldset>

<fieldset><legend>Proxmox endpoint</legend>
 <label for="ep">Host(s), comma separated — https://host:8006</label>
 <input id="ep" placeholder="https://10.0.0.10:8006">
 <div class="row">
   <div><label for="auth">Authentication</label>
     <select id="auth"><option value="token">API token (recommended)</option>
     <option value="password">Username and password</option></select></div>
   <div><label for="verify">TLS verification</label>
     <select id="verify"><option value="0">Allow self-signed (typical)</option>
     <option value="1">Require a valid certificate</option></select></div>
 </div>
 <div id="tokrow"><label for="token">Token — user@realm!tokenid=secret</label>
   <input id="token" autocomplete="off"></div>
 <div id="pwrow" style="display:none"><div class="row">
   <div><label for="user">User — user@realm</label><input id="user" autocomplete="off"></div>
   <div><label for="pass">Password</label><input id="pass" type="password" autocomplete="off"></div>
 </div></div>
 <div class="hint">The gateway only needs read access for the panels; writes require an
   account with VM/datastore privileges and PVE_ALLOW_WRITE=1.</div>
</fieldset>

<fieldset><legend>Appliances and storage</legend>
 <div class="row">
  <div><label for="iso">ISO datastore</label><input id="iso" placeholder="local"></div>
  <div><label for="vm">VM disk datastore</label><input id="vm" placeholder="local-lvm"></div>
 </div>
 <div class="hint">Used by the ISO upload and creation dialogs. Leave blank to let Proxmox pick.</div>
</fieldset>

<fieldset><legend>Cluster</legend>
 <div id="clusterinfo" class="hint">Probe the endpoint to see cluster state.</div>
 <label style="display:flex;gap:8px;align-items:center;margin-top:10px">
   <input type="checkbox" id="create" style="width:auto">
   These hosts are standalone — create a cluster after setup
 </label>
 <label for="cname">Cluster name (if creating)</label>
 <input id="cname" placeholder="cluster">
</fieldset>

<fieldset><legend>Appliance network (ISO / VM appliance only)</legend>
 <div class="row">
  <div><label for="hostname">Hostname</label><input id="hostname" placeholder="dashboard"></div>
  <div><label for="cidr">Address / prefix</label><input id="cidr" placeholder="10.0.0.20/24"></div>
 </div>
 <div class="row">
  <div><label for="gw">Gateway</label><input id="gw" placeholder="10.0.0.1"></div>
  <div><label for="dns">DNS servers</label><input id="dns" placeholder="10.0.0.1,10.0.0.2"></div>
 </div>
 <div class="hint">Containers use the host network; these settings are applied by the
   appliance/ISO first-boot helper.</div>
</fieldset>

<div>
 <button id="probe" class="secondary" type="button">Test connection</button>
 <button id="save" type="button">Save and start</button>
</div>
<div id="result"></div>

<script>
const $ = id => document.getElementById(id);
$('auth').onchange = () => {
  const token = $('auth').value === 'token';
  $('tokrow').style.display = token ? '' : 'none';
  $('pwrow').style.display = token ? 'none' : '';
};
const payload = () => ({
  site_name: $('site').value.trim(),
  pve: {
    endpoints: $('ep').value.split(',').map(s => s.trim()).filter(Boolean),
    auth: $('auth').value,
    token: $('token').value,
    user: $('user').value,
    password: $('pass').value,
  },
  verify_tls: $('verify').value === '1',
  storages: { iso: $('iso').value.trim(), vm: $('vm').value.trim() },
  cluster: { create: $('create').checked, name: $('cname').value.trim() },
  network: {
    hostname: $('hostname').value.trim(),
    cidr: $('cidr').value.trim(),
    gateway: $('gw').value.trim(),
    dns: $('dns').value.split(',').map(s => s.trim()).filter(Boolean),
  },
  ui: { gpu_note: 'no host-level GPU counters' },
});
const post = async (path, body) => {
  const r = await fetch(path, {method: 'POST', headers: {'Content-Type': 'application/json'},
                              body: JSON.stringify(body)});
  return r.json();
};
$('probe').onclick = async () => {
  $('result').className = ''; $('result').textContent = 'probing…';
  try {
    const j = await post('/api/setup/probe', payload());
    if (j.error) { $('result').className = 'bad'; $('result').textContent = j.error; return; }
    $('result').className = j.reachable ? 'ok' : 'bad';
    $('result').textContent = JSON.stringify(j, null, 2);
    $('clusterinfo').textContent = j.clustered
      ? 'Existing cluster detected.'
      : (j.suggest_cluster ? j.node_count + ' standalone host(s) found — a cluster can be created.'
                           : 'No cluster detected.');
    if (j.suggest_cluster) $('create').checked = true;
  } catch (e) { $('result').className = 'bad'; $('result').textContent = String(e); }
};
$('save').onclick = async () => {
  $('result').className = ''; $('result').textContent = 'saving…';
  try {
    const j = await post('/api/setup/save', payload());
    if (j.error) { $('result').className = 'bad'; $('result').textContent = j.error; return; }
    $('result').className = 'ok';
    $('result').textContent = 'Saved to ' + j.config + '. Restarting…\n' +
      (j.cluster_create_requested ? 'Cluster creation was requested; the first-boot helper will run it on the appliance.\n' : '');
    setTimeout(() => location.href = '/', 4000);
  } catch (e) { $('result').className = 'bad'; $('result').textContent = String(e); }
};
</script>
</main></body></html>"#;
