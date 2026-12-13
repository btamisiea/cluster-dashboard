//! VNC console tunnel.
//!
//! Browser  ──wss──▶ gateway  ──wss (PVEAuthCookie)──▶ pveproxy vncwebsocket
//!
//! PVE requires a privileged POST (vncproxy) which returns a port and a
//! short-lived ticket; the websocket URL then carries that ticket and the
//! normal auth cookie. The gateway performs both steps server-side so the
//! browser never sees PVE credentials, then pipes frames in both directions.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{SystemTime, UNIX_EPOCH};

use axum::{
    extract::{Path, State, WebSocketUpgrade},
    response::{IntoResponse, Response},
    Json,
};
use futures_util::{SinkExt, StreamExt};
use tokio_rustls::rustls::{
    client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier},
    pki_types::{CertificateDer, ServerName, UnixTime},
    ClientConfig, DigitallySignedStruct, SignatureScheme,
};
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::Message;

use serde_json::json;

use crate::App;

/// Short-lived console sessions: id -> (node, vm_type, vmid, port, ticket, password, created).
type Session = (String, String, String, u64, String, String, u64);
fn sessions() -> &'static Mutex<HashMap<String, Session>> {
    static S: OnceLock<Mutex<HashMap<String, Session>>> = OnceLock::new();
    S.get_or_init(|| Mutex::new(HashMap::new()))
}

#[derive(Debug)]
struct NoVerify;

impl ServerCertVerifier for NoVerify {
    fn verify_server_cert(
        &self,
        _end_entity: &CertificateDer<'_>,
        _intermediates: &[CertificateDer<'_>],
        _server_name: &ServerName<'_>,
        _ocsp: &[u8],
        _now: UnixTime,
    ) -> Result<ServerCertVerified, tokio_rustls::rustls::Error> {
        Ok(ServerCertVerified::assertion())
    }

    fn verify_tls12_signature(
        &self,
        _message: &[u8],
        _cert: &CertificateDer<'_>,
        _dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, tokio_rustls::rustls::Error> {
        Ok(HandshakeSignatureValid::assertion())
    }

    fn verify_tls13_signature(
        &self,
        _message: &[u8],
        _cert: &CertificateDer<'_>,
        _dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, tokio_rustls::rustls::Error> {
        Ok(HandshakeSignatureValid::assertion())
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        vec![
            SignatureScheme::RSA_PKCS1_SHA256,
            SignatureScheme::RSA_PKCS1_SHA384,
            SignatureScheme::RSA_PKCS1_SHA512,
            SignatureScheme::ECDSA_NISTP256_SHA256,
            SignatureScheme::ECDSA_NISTP384_SHA384,
            SignatureScheme::RSA_PSS_SHA256,
            SignatureScheme::RSA_PSS_SHA384,
            SignatureScheme::RSA_PSS_SHA512,
            SignatureScheme::ED25519,
        ]
    }
}

/// `POST /api/console/debug` — page-side console diagnostics (temporary).
pub async fn debug_log(body: String) -> Response {
    tracing::warn!("console-page: {}", body.chars().take(300).collect::<String>());
    Json(json!({"ok": true})).into_response()
}


/// Log in against the node that hosts the VM. Cluster auth tickets are shared
/// across nodes, but the vncproxy port/vncticket pair only exists on the host
/// node, so both console steps are issued against that node.
async fn node_auth(app: &App, host: &str) -> Result<(String, String), String> {
    // VNC sessions cannot be opened with an API token: pveproxy's vncproxy and
    // vncwebsocket endpoints require a real ticket cookie.
    if app.cfg.user.is_empty() || app.cfg.password.is_empty() {
        return Err("console auth needs PVE_USER/PVE_PASSWORD (API tokens cannot open VNC consoles)".into());
    }
    let url = format!("https://{host}/api2/json/access/ticket");
    let resp: serde_json::Value = app
        .http
        .post(&url)
        .form(&[
            ("username", app.cfg.user.as_str()),
            ("password", app.cfg.password.as_str()),
        ])
        .send()
        .await
        .map_err(|e| format!("node auth request: {e}"))?
        .error_for_status()
        .map_err(|e| format!("node auth rejected: {e}"))?
        .json()
        .await
        .map_err(|e| format!("node auth body: {e}"))?;
    let d = resp.get("data").ok_or("no data in node auth")?;
    Ok((
        d["ticket"].as_str().unwrap_or_default().to_string(),
        d["CSRFPreventionToken"].as_str().unwrap_or_default().to_string(),
    ))
}

/// The `{node}` path segment is interpolated into an upstream URL host, so it
/// must not be able to point somewhere else.
fn valid_target(node: &str, vm_type: &str, vmid: &str) -> bool {
    let node_ok = !node.is_empty()
        && node.len() <= 63
        && node.chars().next().is_some_and(|c| c.is_ascii_alphanumeric())
        && node
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'));
    node_ok && matches!(vm_type, "qemu" | "lxc") && vmid.parse::<u32>().is_ok()
}

fn api_port(app: &App) -> u16 {
    app.cfg
        .pve_url
        .rsplit(':')
        .next()
        .and_then(|p| p.trim_end_matches('/').parse::<u16>().ok())
        .unwrap_or(8006)
}

/// `POST /api/console/session/{node}/{vm_type}/{vmid}` — allocate a console and
/// return the VNC password (PVE requires it for the RFB security handshake).
pub async fn session(
    State(app): State<App>,
    Path((node, vm_type, vmid)): Path<(String, String, String)>,
) -> Response {
    if !valid_target(&node, &vm_type, &vmid) {
        return (axum::http::StatusCode::BAD_REQUEST, Json(json!({"error": "invalid console target"})))
            .into_response();
    }
    let host = format!("{node}:{}", api_port(&app));
    let (ticket_auth, csrf) = match node_auth(&app, &host).await {
        Ok(v) => v,
        Err(m) => return (axum::http::StatusCode::BAD_GATEWAY, Json(json!({"error": m}))).into_response(),
    };
    let url = format!("https://{host}/api2/json/nodes/{node}/{vm_type}/{vmid}/vncproxy?websocket=1");
    let resp = match app
        .http
        .post(&url)
        .header("Cookie", format!("PVEAuthCookie={ticket_auth}"))
        .header("CSRFPreventionToken", csrf)
        .send()
        .await
    {
        Ok(r) => r,
        Err(e) => return (axum::http::StatusCode::BAD_GATEWAY, Json(json!({"error": format!("vncproxy: {e}")}))).into_response(),
    };
    let bytes = resp.bytes().await.unwrap_or_default();
    let v: serde_json::Value = serde_json::from_slice(&bytes).unwrap_or(serde_json::Value::Null);
    let data = match v.get("data") {
        Some(d) => d,
        None => return (axum::http::StatusCode::BAD_GATEWAY, Json(json!({"error": v}))).into_response(),
    };
    let port = data.get("port")
        .and_then(|p| p.as_u64().or_else(|| p.as_str().and_then(|s| s.parse().ok())))
        .unwrap_or(0);
    let ticket = data.get("ticket").and_then(|t| t.as_str()).unwrap_or_default().to_string();
    let password = data.get("password").and_then(|t| t.as_str()).unwrap_or_default().to_string();
    if port == 0 || ticket.is_empty() {
        return (axum::http::StatusCode::BAD_GATEWAY, Json(json!({"error": "incomplete vncproxy response"}))).into_response();
    }
    let id = format!("{:x}{:x}",
        SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0),
        std::process::id());
    let now = SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
    if let Ok(mut map) = sessions().lock() {
        map.retain(|_, s| now.saturating_sub(s.6) < 120);   // drop stale entries
        map.insert(id.clone(), (node, vm_type, vmid, port, ticket, password.clone(), now));
    }
    Json(json!({"id": id, "password": password})).into_response()
}

/// `GET /api/console/ws/{id}` — WebSocket upgrade for a prepared session.
pub async fn console_ws(
    ws: WebSocketUpgrade,
    State(app): State<App>,
    Path(id): Path<String>,
) -> Response {
    // noVNC requests the "binary" subprotocol; a browser aborts the socket
    // unless the server echoes it in the 101 response.
    ws.protocols(["binary"]).on_upgrade(move |socket| async move {
        if let Err(e) = bridge(app, socket, id).await {
            tracing::warn!("console tunnel closed: {e}");
        }
    })
}

async fn bridge(
    app: App,
    socket: axum::extract::ws::WebSocket,
    id: String,
) -> Result<(), String> {
    // 1. Look up the console allocated by /api/console/session.
    let (node, vm_type, vmid, port, ticket, _password, _created) = {
        let mut map = sessions().lock().map_err(|e| e.to_string())?;
        // Consume the entry: a vncproxy result (port + vncticket + password) is
        // single-use. A second vncwebsocket with the same vncticket is closed by
        // pveproxy before it even sends an HTTP response, and the password is
        // regenerated on every vncproxy call, so replaying a session cannot work.
        // The console page re-allocates by reloading on Reconnect.
        map.remove(&id).ok_or_else(|| format!("unknown console session {id}"))?
    };

    // 2. Build the upstream websocket URL.
    // vncwebsocket is node-local: the port returned by vncproxy only exists on
    // the node that hosts the VM. Connect to that node, not to whichever API
    // endpoint the gateway was configured with.
    let host = format!("{node}:{}", api_port(&app));
    let (node_ticket, _csrf) = node_auth(&app, &host).await?;
    let url = format!(
        "wss://{host}/api2/json/nodes/{node}/{vm_type}/{vmid}/vncwebsocket?port={port}&vncticket={}",
        urlencoding::encode(&ticket)
    );

    tracing::warn!(
        "console upstream: {} (ticket len {}, port {})",
        url.split("&vncticket=").next().unwrap_or(""),
        ticket.len(),
        port
    );
    let mut req = url.into_client_request().map_err(|e| e.to_string())?;
    req.headers_mut().insert(
        "Cookie",
        format!("PVEAuthCookie={}", node_ticket)
            .parse()
            .map_err(|e| format!("{e}"))?,
    );

    // PVE uses a self-signed cluster certificate; verification is deliberately
    // skipped for this loopback-to-cluster trust relationship.
    let tls = ClientConfig::builder()
        .dangerous()
        .with_custom_certificate_verifier(Arc::new(NoVerify))
        .with_no_client_auth();

    let (upstream, _resp) = tokio_tungstenite::connect_async_tls_with_config(
        req,
        None,
        false,
        Some(tokio_tungstenite::Connector::Rustls(Arc::new(tls))),
    )
    .await
    .map_err(|e| format!("upstream connect: {e}"))?;

    // 3. Pipe both directions until either side closes.
    let (mut up_tx, mut up_rx) = upstream.split();
    let (mut cl_tx, mut cl_rx) = socket.split();

    let to_up = async {
        while let Some(msg) = cl_rx.next().await {
            let msg = msg.map_err(|e| e.to_string())?;
            let len = match &msg {
                axum::extract::ws::Message::Binary(b) => b.len(),
                axum::extract::ws::Message::Text(t) => t.len(),
                _ => 0,
            };
            let out = match msg {
                axum::extract::ws::Message::Text(t) => Message::Text(t.to_string().into()),
                axum::extract::ws::Message::Binary(b) => Message::Binary(b.to_vec().into()),
                axum::extract::ws::Message::Ping(p) => Message::Ping(p.to_vec().into()),
                axum::extract::ws::Message::Pong(p) => Message::Pong(p.to_vec().into()),
                axum::extract::ws::Message::Close(_) => break,
            };
            {
                static N: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
                let n = N.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                if n < 6 {
                    tracing::warn!("console: client->upstream frame {} = {} bytes", n, len);
                }
            }
            up_tx.send(out).await.map_err(|e| format!("client->upstream: {e}"))?;
        }
        Ok::<(), String>(())
    };

    let to_client = async {
        while let Some(msg) = up_rx.next().await {
            let msg = msg.map_err(|e| e.to_string())?;
            let out = match msg {
                Message::Text(t) => axum::extract::ws::Message::Text(t.to_string().into()),
                Message::Binary(b) => axum::extract::ws::Message::Binary(b.to_vec().into()),
                Message::Ping(p) => axum::extract::ws::Message::Ping(p.to_vec().into()),
                Message::Pong(p) => axum::extract::ws::Message::Pong(p.to_vec().into()),
                Message::Close(_) => break,
                Message::Frame(_) => continue,
            };
            cl_tx.send(out).await.map_err(|e| format!("upstream->client: {e}"))?;
        }
        Ok::<(), String>(())
    };

    tokio::select! {
        r = to_up => r?,
        r = to_client => r?,
    }
    Ok(())
}
