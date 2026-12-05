//! Phase-1 operator panels: storage browser, snapshots, task log.
//!
//! All three are generic — they talk only to the PVE API through the gateway,
//! so nothing here depends on this particular cluster.

use leptos::prelude::*;
use wasm_bindgen::JsCast;
use serde_json::Value;

fn jstr(v: &Value, k: &str) -> String {
    v.get(k).map(|x| match x {
        Value::String(s) => s.clone(),
        other => other.to_string(),
    }).unwrap_or_default()
}

fn jnum(v: &Value, k: &str) -> f64 {
    v.get(k).and_then(|x| x.as_f64()).unwrap_or(0.0)
}

fn human(b: f64) -> String {
    const G: f64 = 1024.0 * 1024.0 * 1024.0;
    const M: f64 = 1024.0 * 1024.0;
    if b >= G { format!("{:.2} GB", b / G) }
    else if b >= M { format!("{:.0} MB", b / M) }
    else { format!("{:.0} KB", b / 1024.0) }
}

async fn get(path: &str) -> Result<Value, String> {
    let r = gloo_net::http::Request::get(path).send().await.map_err(|e| e.to_string())?;
    let t = r.text().await.map_err(|e| e.to_string())?;
    serde_json::from_str(&t).map_err(|e| format!("{e}: {t}"))
}

async fn send(method: &str, path: &str) -> Result<(), String> {
    let req = match method {
        "DELETE" => gloo_net::http::Request::delete(path),
        _ => gloo_net::http::Request::post(path),
    };
    let r = req.send().await.map_err(|e| e.to_string())?;
    if r.ok() { Ok(()) } else { Err(format!("HTTP {}: {}", r.status(), r.text().await.unwrap_or_default())) }
}

/// Storage browser: node -> storage -> volumes, with delete.
#[component]
pub fn StoragePanel(nodes: RwSignal<Vec<String>>, error: RwSignal<Option<String>>) -> impl IntoView {
    let node = RwSignal::new(String::new());
    let storages = RwSignal::new(Vec::<String>::new());
    let storage = RwSignal::new(String::new());
    let content = RwSignal::new(Vec::<Value>::new());
    let busy = RwSignal::new(false);
    let uploading = RwSignal::new(Option::<String>::None);
    let tick = RwSignal::new(0u32); // bump to refresh

    // pick a default node once available
    Effect::new(move |_| {
        if node.get_untracked().is_empty() {
            if let Some(first) = nodes.get().first() {
                node.set(first.clone());
            }
        }
    });

    Effect::new(move |_| {
        let n = node.get();
        if n.is_empty() { return; }
        leptos::task::spawn_local(async move {
            if let Ok(v) = get(&format!("/api/pve/nodes/{n}/storage")).await {
                let list: Vec<String> = v.get("data").and_then(|d| d.as_array())
                    .map(|a| a.iter().map(|s| jstr(s, "storage")).filter(|x| !x.is_empty()).collect())
                    .unwrap_or_default();
                if storage.get_untracked().is_empty() {
                    if let Some(f) = list.first() { storage.set(f.clone()); }
                }
                storages.set(list);
            }
        });
    });

    Effect::new(move |_| {
        let _ = tick.get();
        let (n, s) = (node.get(), storage.get());
        if n.is_empty() || s.is_empty() { content.set(Vec::new()); return; }
        leptos::task::spawn_local(async move {
            match get(&format!("/api/pve/nodes/{n}/storage/{s}/content")).await {
                Ok(v) => content.set(v.get("data").and_then(|d| d.as_array()).cloned().unwrap_or_default()),
                Err(e) => error.set(Some(e)),
            }
        });
    });

    let remove = move |volid: String| {
        let (n, s) = (node.get(), storage.get());
        let encoded = urlencoding::encode(&volid).into_owned();
        busy.set(true);
        let t = tick;
        leptos::task::spawn_local(async move {
            let path = format!("/api/pve/nodes/{n}/storage/{s}/content/{encoded}");
            if let Err(e) = send("DELETE", &path).await { error.set(Some(format!("delete: {e}"))); }
            busy.set(false);
            t.update(|x| *x += 1);
        });
    };

    // Browser-side multipart upload: FormData carries the file straight to the
    // gateway, which streams it to PVE. No JS glue, no base64 round-trip.
    let upload = move |_| {
        let (n, s_name) = (node.get(), storage.get());
        if n.is_empty() || s_name.is_empty() { return; }
        let Some(window) = web_sys::window() else { return };
        let Some(document) = window.document() else { return };
        let Some(input) = document
            .get_element_by_id("iso-file-input")
            .and_then(|e| e.dyn_into::<web_sys::HtmlInputElement>().ok())
        else { return };
        let files = input.files();
        let Some(file) = files.and_then(|f| f.get(0)) else {
            error.set(Some("choose an ISO first".into()));
            return;
        };
        let name = file.name();
        let form = match web_sys::FormData::new() {
            Ok(f) => f,
            Err(_) => return,
        };
        let _ = form.append_with_str("content", "iso");
        let _ = form.append_with_blob_and_filename("filename", &file, &name);

        let url = format!("/api/pve/nodes/{n}/storage/{s_name}/upload");
        let mut init = web_sys::RequestInit::new();
        init.method("POST");
        init.body(Some(&form));
        let req = match web_sys::Request::new_with_str_and_init(&url, &init) {
            Ok(r) => r,
            Err(_) => return,
        };
        uploading.set(Some(name));
        let t = tick;
        let promise = window.fetch_with_request(&req);
        wasm_bindgen_futures::spawn_local(async move {
            match wasm_bindgen_futures::JsFuture::from(promise).await {
                Ok(_) => {}
                Err(e) => error.set(Some(format!("upload failed: {e:?}"))),
            }
            uploading.set(None);
            t.update(|x| *x += 1);
        });
    };

    view! {
        <section class="panel">
            <div style="display:flex;gap:8px;align-items:center;padding:8px 0;flex-wrap:wrap">
                <span class="eyebrow">"storage"</span>
                <select on:change=move |e| node.set(event_target_value(&e))>
                    {move || nodes.get().into_iter().map(|n| {
                        let v = n.clone();
                        view! { <option value=v.clone() selected=move || node.get() == v>{n.clone()}</option> }
                    }).collect_view()}
                </select>
                <select on:change=move |e| storage.set(event_target_value(&e))>
                    {move || storages.get().into_iter().map(|s| {
                        let v = s.clone();
                        view! { <option value=v.clone() selected=move || storage.get() == v>{s.clone()}</option> }
                    }).collect_view()}
                </select>
                <button class="btn" on:click=move |_| tick.update(|x| *x += 1)>"refresh"</button>
                <input id="iso-file-input" type="file" accept=".iso" />
                <button class="btn btn-primary" on:click=upload>"upload ISO"</button>
                {move || busy.get().then(|| view! { <span style="color:var(--dim)">"working…"</span> })}
                {move || uploading.get().map(|n| view! {
                    <span style="color:var(--warn);font-size:12px">{format!("uploading {n}…")}</span>
                })}
            </div>
            <table class="usage-table">
                <thead><tr><th>"volume"</th><th>"content"</th><th>"size"</th><th>""</th></tr></thead>
                <tbody>
                    {move || content.get().into_iter().map(|c| {
                        let volid = jstr(&c, "volid");
                        let del = volid.clone();
                        view! {
                            <tr>
                                <td>{volid.clone()}</td>
                                <td>{jstr(&c, "content")}</td>
                                <td class="num">{human(jnum(&c, "size"))}</td>
                                <td><button class="btn" on:click=move |_| remove(del.clone())>"delete"</button></td>
                            </tr>
                        }
                    }).collect_view()}
                </tbody>
            </table>
            <p style="color:var(--dim);font-size:12px">
                "uploads stream browser → gateway → PVE (8 GB server-side cap; a datastore with iso content required)."
            </p>
        </section>
    }
}

/// Snapshot list / create / rollback / delete for one VM.
#[component]
pub fn Snapshots(
    vm: (String, String, u64),
    on_close: Callback<()>,
    error: RwSignal<Option<String>>,
) -> impl IntoView {
    let (node, vtype, vmid) = vm;
    let list = RwSignal::new(Vec::<Value>::new());
    let name = RwSignal::new(String::new());
    let tick = RwSignal::new(0u32);

    {
        let (node, vtype) = (node.clone(), vtype.clone());
        Effect::new(move |_| {
            let _ = tick.get();
            let (n, t) = (node.clone(), vtype.clone());
            leptos::task::spawn_local(async move {
                let path = format!("/api/pve/nodes/{n}/{t}/{vmid}/snapshot");
                match get(&path).await {
                    Ok(v) => list.set(v.get("data").and_then(|d| d.as_array()).cloned().unwrap_or_default()),
                    Err(e) => error.set(Some(e)),
                }
            });
        });
    }

    let (cnode, ctype) = (node.clone(), vtype.clone());
    let create = move |_| {
        let snap = name.get();
        if snap.trim().is_empty() { return; }
        let path = format!("/api/pve/nodes/{cnode}/{ctype}/{vmid}/snapshot");
        let body = format!("snapname={}", urlencoding::encode(snap.trim()));
        let t = tick;
        leptos::task::spawn_local(async move {
            if let Ok(req) = gloo_net::http::Request::post(&path)
                .header("content-type", "application/x-www-form-urlencoded")
                .body(body)
            {
                match req.send().await {
                    Ok(r) if r.ok() => {}
                    Ok(r) => error.set(Some(format!("snapshot: {}", r.text().await.unwrap_or_default()))),
                    Err(e) => error.set(Some(format!("snapshot: {e}"))),
                }
            }
            t.update(|x| *x += 1);
        });
    };

    let title = format!("snapshots — {vtype} ({vmid})");
    view! {
        <div class="modal">
            <div class="dialog">
                <h2>{title}</h2>
                <table class="usage-table">
                    <thead><tr><th>"name"</th><th>"description"</th><th>"when"</th><th>""</th></tr></thead>
                    <tbody>
                        {move || {
                            let rn = node.clone();
                            let rt = vtype.clone();
                            list.get().into_iter().filter(|s| jstr(s, "name") != "current").map(|s| {
                                let nm = jstr(&s, "name");
                                let (rb, rd) = (nm.clone(), nm.clone());
                                let (nn1, tt1) = (rn.clone(), rt.clone());
                                let (nn2, tt2) = (rn.clone(), rt.clone());
                                view! {
                                    <tr>
                                        <td>{nm.clone()}</td>
                                        <td>{jstr(&s, "description")}</td>
                                        <td class="num">{jstr(&s, "snaptime")}</td>
                                        <td>
                                            <button class="btn" on:click=move |_| {
                                                let (n, t, s2) = (nn1.clone(), tt1.clone(), rb.clone());
                                                leptos::task::spawn_local(async move {
                                                    let path = format!("/api/pve/nodes/{n}/{t}/{vmid}/snapshot/{}/rollback",
                                                        urlencoding::encode(&s2));
                                                    if let Err(e) = send("POST", &path).await {
                                                        error.set(Some(format!("rollback: {e}")));
                                                    }
                                                    tick.update(|x| *x += 1);
                                                });
                                            }>"rollback"</button>
                                            <button class="btn" on:click=move |_| {
                                                let (n, t, s2) = (nn2.clone(), tt2.clone(), rd.clone());
                                                leptos::task::spawn_local(async move {
                                                    let path = format!("/api/pve/nodes/{n}/{t}/{vmid}/snapshot/{}",
                                                        urlencoding::encode(&s2));
                                                    if let Err(e) = send("DELETE", &path).await {
                                                        error.set(Some(format!("delete snapshot: {e}")));
                                                    }
                                                    tick.update(|x| *x += 1);
                                                });
                                            }>"delete"</button>
                                        </td>
                                    </tr>
                                }
                            }).collect_view()
                        }}
                    </tbody>
                </table>
                <div style="display:flex;gap:8px;margin-top:10px">
                    <input placeholder="new snapshot name" prop:value=move || name.get()
                        on:input=move |e| name.set(event_target_value(&e)) />
                    <button class="btn btn-primary" on:click=create>"create"</button>
                </div>
                <p style="color:var(--dim);font-size:12px">
                    "rollback discards everything written after the snapshot."
                </p>
                <div class="actions"><button class="btn" on:click=move |_| on_close.run(())>"close"</button></div>
            </div>
        </div>
    }
}

/// Task log viewer.
#[component]
pub fn TaskLog(node: String, upid: String, on_close: Callback<()>, error: RwSignal<Option<String>>) -> impl IntoView {
    let text = RwSignal::new(String::from("loading…"));
    {
        let (n, u) = (node.clone(), upid.clone());
        Effect::new(move |_| {
            let (n, u) = (n.clone(), u.clone());
            leptos::task::spawn_local(async move {
                let path = format!("/api/pve/nodes/{}/tasks/{}/log",
                    urlencoding::encode(&n), urlencoding::encode(&u));
                match get(&path).await {
                    Ok(v) => {
                        let body = v.get("data").and_then(|d| d.as_array()).map(|rows| {
                            rows.iter().map(|r| jstr(r, "t")).collect::<Vec<_>>().join("\n")
                        }).unwrap_or_default();
                        text.set(if body.is_empty() { "(empty log)".into() } else { body });
                    }
                    Err(e) => error.set(Some(e)),
                }
            });
        });
    }

    let (cnode, cupid) = (node.clone(), upid.clone());
    let cancel = move |_| {
        let (n, u) = (cnode.clone(), cupid.clone());
        leptos::task::spawn_local(async move {
            let path = format!("/api/pve/nodes/{}/tasks/{}/status",
                urlencoding::encode(&n), urlencoding::encode(&u));
            if let Err(e) = send("DELETE", &path).await { error.set(Some(format!("cancel: {e}"))); }
        });
    };

    view! {
        <div class="modal">
            <div class="dialog">
                <h2>"task log"</h2>
                <pre style="max-height:50vh;overflow:auto;background:#0f1218;padding:10px;border-radius:6px;font-size:12px">{move || text.get()}</pre>
                <div class="actions">
                    <button class="btn" on:click=cancel>"cancel task"</button>
                    <button class="btn" on:click=move |_| on_close.run(())>"close"</button>
                </div>
            </div>
        </div>
    }
}
