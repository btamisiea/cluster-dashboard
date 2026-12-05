//! Rust replacement for `ldap_auth.py` — the AD/LDAP session gate in front of
//! the dashboard.
//!
//! Compatible by design:
//!   * reads the same `/etc/cluster-ui/ldap-auth.env`
//!   * issues the same cookie (`clusterui_session`, base64url payload + HMAC-SHA256)
//!   * answers the same routes nginx expects: `/auth`, `/login`, `/logout`
//!   * returns `X-Auth-User` on a valid session, which nginx forwards to the
//!     gateway for audit attribution.

use std::time::{SystemTime, UNIX_EPOCH};

use axum::{
    extract::State,
    http::{header, HeaderMap, StatusCode},
    response::{Html, IntoResponse, Redirect, Response},
    routing::{get, post},
    Form, Router,
};
use base64::Engine;
use hmac::{Hmac, Mac};
use ldap3::{LdapConnAsync, Scope, SearchEntry};
use serde::Deserialize;
use sha2::Sha256;

type HmacSha256 = Hmac<Sha256>;

#[derive(Clone)]
struct Cfg {
    ldap_urls: Vec<String>,
    base_dn: String,
    upn_suffix: String,
    admin_group: String,
    secret: Vec<u8>,
    ttl: u64,
    listen: String,
    port: u16,
    title: String,
    netbios: String,
}

impl Cfg {
    fn from_env() -> Self {
        let env = |k: &str, d: &str| std::env::var(k).unwrap_or_else(|_| d.to_string());
        Self {
            ldap_urls: env("LDAP_URLS", "")
                .split(',')
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
                .collect(),
            base_dn: env("LDAP_BASE_DN", ""),
            upn_suffix: env("LDAP_UPN_SUFFIX", ""),
            admin_group: env("LDAP_ADMIN_GROUP", ""),
            secret: env("COOKIE_SECRET", "").into_bytes(),
            ttl: env("COOKIE_TTL", "28800").parse().unwrap_or(28800),
            listen: env("LISTEN", "127.0.0.1"),
            port: env("PORT", "8790").parse().unwrap_or(8790),
            title: env("TITLE", "cluster-ui"),
            netbios: env("AUTH_NETBIOS", ""),
        }
    }
}

// ------------------------------------------------------------------ cookies

fn sign(secret: &[u8], payload: &str) -> String {
    let mut mac = HmacSha256::new_from_slice(secret).expect("hmac key");
    mac.update(payload.as_bytes());
    hex::encode(mac.finalize().into_bytes())
}

fn make_cookie(cfg: &Cfg, user: &str) -> String {
    let exp = SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0) + cfg.ttl;
    let raw = format!(r#"{{"u":"{}","exp":{}}}"#, user.replace('\\', "\\\\").replace('"', "\\\""), exp);
    let payload = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(raw.as_bytes());
    let sig = sign(&cfg.secret, &payload);
    format!("{payload}.{sig}")
}

fn verify_cookie(cfg: &Cfg, value: &str) -> Option<String> {
    let (payload, sig) = value.rsplit_once('.')?;
    if sign(&cfg.secret, payload) != sig {
        return None;
    }
    let raw = base64::engine::general_purpose::URL_SAFE_NO_PAD.decode(payload).ok()?;
    let v: serde_json::Value = serde_json::from_slice(&raw).ok()?;
    let exp = v.get("exp")?.as_u64()?;
    let now = SystemTime::now().duration_since(UNIX_EPOCH).ok()?.as_secs();
    if exp < now {
        return None;
    }
    v.get("u")?.as_str().map(|s| s.to_string())
}

fn cookie_of(cfg: &Cfg, headers: &HeaderMap) -> Option<String> {
    let raw = headers.get(header::COOKIE)?.to_str().ok()?;
    for part in raw.split(';') {
        let (k, v) = part.trim().split_once('=')?;
        if k == "clusterui_session" {
            return verify_cookie(cfg, v);
        }
    }
    None
}

fn set_cookie(cfg: &Cfg, user: &str) -> String {
    format!(
        "clusterui_session={}; Path=/; Max-Age={}; HttpOnly; Secure; SameSite=Lax",
        make_cookie(cfg, user),
        cfg.ttl
    )
}

// --------------------------------------------------------------------- ldap

fn upn(cfg: &Cfg, raw: &str) -> String {
    if raw.contains('@') {
        raw.to_string()
    } else if let Some((_, user)) = raw.split_once('\\') {
        format!("{user}{}", cfg.upn_suffix)
    } else {
        format!("{raw}{}", cfg.upn_suffix)
    }
}

async fn authenticate(cfg: &Cfg, raw_user: &str, password: &str) -> Result<String, String> {
    if raw_user.trim().is_empty() || password.is_empty() {
        return Err("Username and password are required.".into());
    }
    let bind_name = upn(cfg, raw_user.trim());
    let account = bind_name.split('@').next().unwrap_or(&bind_name).to_string();
    let mut last = "Directory authentication failed.".to_string();

    for url in &cfg.ldap_urls {
        let attempt = async {
            let (conn, mut ldap) = LdapConnAsync::new(url).await.map_err(|e| e.to_string())?;
            ldap3::drive!(conn);
            let res = ldap.simple_bind(&bind_name, password).await;
            match res {
                Ok(r) if r.rc == 0 => {
                    if !cfg.admin_group.is_empty() {
                        let filter = format!("(sAMAccountName={})", account.replace(')', ""));
                        let (entries, _) = ldap
                            .search(&cfg.base_dn, Scope::Subtree, &filter, vec!["memberOf"])
                            .await
                            .map_err(|e| e.to_string())?
                            .success()
                            .map_err(|e| e.to_string())?;
                        let mut member = false;
                        for e in entries {
                            let se = SearchEntry::construct(e);
                            if let Some(groups) = se.attrs.get("memberOf") {
                                member = groups.iter().any(|g| {
                                    g.to_lowercase().contains(&cfg.admin_group.to_lowercase())
                                });
                            }
                        }
                        let _ = ldap.unbind().await;
                        if !member {
                            return Err("This account is not a member of the required group.".to_string());
                        }
                    } else {
                        let _ = ldap.unbind().await;
                    }
                    Ok(account.clone())
                }
                Ok(_) => Err("Invalid username or password.".to_string()),
                Err(e) => {
                    let t = e.to_string().to_lowercase();
                    if t.contains("invalid credentials") || t.contains("52e") {
                        Err("Invalid username or password.".to_string())
                    } else if t.contains("timeout") || t.contains("connect") {
                        Err("The directory is unreachable. Try again shortly.".to_string())
                    } else {
                        Err("Directory authentication failed.".to_string())
                    }
                }
            }
        };

        match tokio::time::timeout(std::time::Duration::from_secs(10), attempt).await {
            Ok(Ok(user)) => return Ok(user),
            Ok(Err(e)) => {
                if e.starts_with("Invalid username") {
                    return Err(e); // credential errors are final, not retryable
                }
                last = e;
            }
            Err(_) => last = "The directory is unreachable. Try again shortly.".to_string(),
        }
    }
    Err(last)
}

// ------------------------------------------------------------------- routes

fn safe_next(v: Option<String>) -> String {
    match v {
        Some(n) if n.starts_with('/') && !n.starts_with("//") => n,
        _ => "/".to_string(),
    }
}

fn login_page(title: &str, next: &str, error: &str) -> String {
    let err = if error.is_empty() { String::new() } else { format!("<p class=\"err\">{error}</p>") };
    format!(r#"<!doctype html><html lang="en"><head><meta charset="utf-8">
<meta name="viewport" content="width=device-width,initial-scale=1"><title>{title} · sign in</title>
<style>
:root{{color-scheme:dark}}
body{{margin:0;min-height:100vh;display:grid;place-items:center;background:#0f1115;color:#e6e9ef;
font:14px/1.5 system-ui,-apple-system,Segoe UI,sans-serif}}
form{{background:#171a21;border:1px solid #2a2f3a;border-radius:10px;padding:22px;width:min(340px,90vw);
display:grid;gap:12px}}
h1{{font-size:15px;margin:0 0 4px}}
label{{display:grid;gap:5px;font-size:12px;color:#9aa4b2}}
input{{background:#0f1218;border:1px solid #2a2f3a;border-radius:6px;padding:8px;color:#e6e9ef;font:inherit}}
button{{background:#1f6feb;border:0;border-radius:6px;padding:9px;color:#fff;font:inherit;cursor:pointer}}
.err{{color:#f85149;margin:0;font-size:13px}}
</style></head><body>
<form method="post" action="/login">
<h1>{title}</h1>
{err}
<input type="hidden" name="next" value="{next}">
<label>Username<input name="username" autocomplete="username" autocapitalize="none" required autofocus></label>
<label>Password<input name="password" type="password" autocomplete="current-password" required></label>
<button type="submit">sign in</button>
</form></body></html>"#)
}

async fn healthz() -> impl IntoResponse {
    (StatusCode::OK, "ok")
}

async fn auth_check(State(cfg): State<Cfg>, headers: HeaderMap) -> Response {
    match cookie_of(&cfg, &headers) {
        Some(user) => {
            let actor = format!("{}\\{user}", cfg.netbios);
            (
                StatusCode::OK,
                [(header::HeaderName::from_static("x-auth-user"), actor.as_str())],
                "ok",
            )
                .into_response()
        }
        None => (StatusCode::UNAUTHORIZED, "").into_response(),
    }
}

#[derive(Deserialize)]
struct LoginQs {
    next: Option<String>,
}

async fn login_get(State(cfg): State<Cfg>, axum::extract::Query(q): axum::extract::Query<LoginQs>) -> Response {
    let next = safe_next(q.next);
    Html(login_page(&cfg.title, &next, "")).into_response()
}

#[derive(Deserialize)]
struct LoginForm {
    username: Option<String>,
    password: Option<String>,
    next: Option<String>,
}

async fn login_post(State(cfg): State<Cfg>, Form(f): Form<LoginForm>) -> Response {
    let next = safe_next(f.next.clone());
    let user = f.username.unwrap_or_default();
    let pass = f.password.unwrap_or_default();
    match authenticate(&cfg, &user, &pass).await {
        Ok(account) => (
            StatusCode::FOUND,
            [
                (header::LOCATION, next.as_str()),
                (header::SET_COOKIE, set_cookie(&cfg, &account).as_str()),
            ],
            "",
        )
            .into_response(),
        Err(msg) => Html(login_page(&cfg.title, &next, &msg)).into_response(),
    }
}

async fn logout() -> Response {
    (
        StatusCode::FOUND,
        [
            (header::LOCATION, "/login"),
            (
                header::SET_COOKIE,
                "clusterui_session=; Path=/; Max-Age=0; HttpOnly; Secure; SameSite=Lax",
            ),
        ],
        "",
    )
        .into_response()
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let cfg = Cfg::from_env();
    if cfg.secret.is_empty() {
        anyhow::bail!("COOKIE_SECRET must be set (same value the previous gate used)");
    }
    let app = Router::new()
        .route("/auth", get(auth_check))
        .route("/login", get(login_get).post(login_post))
        .route("/logout", get(logout))
        .route("/healthz", get(healthz))
        .with_state(cfg.clone());

    let addr = format!("{}:{}", cfg.listen, cfg.port);
    let listener = tokio::net::TcpListener::bind(&addr).await?;
    tracing_subscriber::fmt().with_env_filter("info").init();
    tracing::info!("rust-auth on {addr} ({} ldap url(s))", cfg.ldap_urls.len());
    axum::serve(listener, app).await?;
    Ok(())
}

// silence: Redirect import kept for clarity of intent if routes change
#[allow(dead_code)]
fn _r() -> Redirect {
    Redirect::to("/")
}
