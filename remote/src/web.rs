//! HTTP routes. Every request passes, in order: the Host check, the
//! Cloudflare Access check, and for anything that changes something, an
//! Origin check plus a custom header. Everything past sign-in also needs the
//! passkey session cookie, and changes need its CSRF token.

use crate::access::Access;
use crate::auth::{Auth, SessionInfo, Use};
use crate::config::Config;
use crate::panes::{self, Viewers};
use crate::push::Push;
use crate::{audit, term, util};
use axum::extract::{Path, Query, Request, State, WebSocketUpgrade};
use axum::http::{header, HeaderMap, HeaderValue, Method, StatusCode};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Extension, Json, Router};
use serde::Deserialize;
use serde_json::{json, Value};
use std::sync::Arc;
use webauthn_rs::prelude::{PublicKeyCredential, RegisterPublicKeyCredential};

pub struct AppState {
    pub cfg: Config,
    pub access: Access,
    pub auth: Auth,
    pub viewers: Viewers,
    pub push: Option<Push>,
}

#[derive(Clone)]
struct Email(String);

/// Expiry of the request's Cloudflare Access token (Unix seconds).
#[derive(Clone, Copy)]
struct AccessExp(u64);

type St = State<Arc<AppState>>;

fn deny(code: StatusCode, msg: &str) -> Response {
    (code, [(header::CONTENT_TYPE, "text/plain; charset=utf-8")], msg.to_string()).into_response()
}

fn api_err(msg: impl Into<String>) -> Response {
    (StatusCode::BAD_REQUEST, Json(json!({"error": msg.into()}))).into_response()
}

fn cookie(headers: &HeaderMap, name: &str) -> Option<String> {
    headers.get_all(header::COOKIE).iter().filter_map(|v| v.to_str().ok()).flat_map(|v| v.split(';')).find_map(|kv| {
        let (k, v) = kv.trim().split_once('=')?;
        (k == name).then(|| v.to_string())
    })
}

fn client_ip(headers: &HeaderMap) -> String {
    headers.get("cf-connecting-ip").and_then(|v| v.to_str().ok()).unwrap_or("local").chars().take(64).collect()
}

fn session_cookie(cfg: &Config) -> &'static str {
    if cfg.secure {
        "__Host-gt_session"
    } else {
        "gt_session"
    }
}

fn set_session_cookie(cfg: &Config, token: &str, max_age: u64) -> HeaderValue {
    let secure = if cfg.secure { "; Secure" } else { "" };
    HeaderValue::from_str(&format!(
        "{}={token}; Path=/; HttpOnly; SameSite=Strict; Max-Age={max_age}{secure}",
        session_cookie(cfg)
    ))
    .expect("cookie")
}

/// The passkey session; for changes also its CSRF token. Changes count as
/// activity; reads (the page's polling) only as "the page is open".
fn need_session(st: &AppState, headers: &HeaderMap, email: &str, change: bool) -> Result<(String, SessionInfo), Response> {
    let token = cookie(headers, session_cookie(&st.cfg)).unwrap_or_default();
    let how = if change { Use::Active } else { Use::Seen };
    let Some(info) = st.auth.session(&token, email, how) else {
        return Err(deny(StatusCode::UNAUTHORIZED, "sign in with your passkey"));
    };
    if change {
        let sent = headers.get("x-gt-csrf").and_then(|v| v.to_str().ok()).unwrap_or("");
        if !util::ct_eq(sent.as_bytes(), info.csrf.as_bytes()) {
            audit::log(email, &client_ip(headers), "refused: bad request token (CSRF)");
            return Err(deny(StatusCode::FORBIDDEN, "bad request token"));
        }
    }
    Ok((token, info))
}

fn same_origin(st: &AppState, headers: &HeaderMap) -> bool {
    headers.get(header::ORIGIN).and_then(|v| v.to_str().ok()) == Some(st.cfg.public_origin.as_str())
}

async fn security_headers(State(st): St, req: Request, next: Next) -> Response {
    let mut res = next.run(req).await;
    let h = res.headers_mut();
    let ws = if st.cfg.secure { "wss" } else { "ws" };
    let csp = format!(
        "default-src 'none'; script-src 'self'; style-src 'self' 'unsafe-inline'; img-src 'self' data:; font-src 'self'; \
         connect-src 'self' {ws}://{host}; manifest-src 'self'; worker-src 'self'; base-uri 'none'; form-action 'none'; \
         frame-ancestors 'none'; require-trusted-types-for 'script'; trusted-types 'none'",
        host = st.cfg.public_host
    );
    let set = |h: &mut HeaderMap, k: &'static str, v: &str| {
        if let Ok(v) = HeaderValue::from_str(v) {
            h.insert(k, v);
        }
    };
    set(h, "content-security-policy", &csp);
    set(h, "x-content-type-options", "nosniff");
    set(h, "referrer-policy", "no-referrer");
    set(h, "x-frame-options", "DENY");
    set(h, "cross-origin-opener-policy", "same-origin");
    set(h, "cross-origin-resource-policy", "same-origin");
    set(
        h,
        "permissions-policy",
        "camera=(), microphone=(), geolocation=(), usb=(), payment=(), clipboard-read=(), display-capture=(), \
         hid=(), serial=(), bluetooth=(), publickey-credentials-get=(self), publickey-credentials-create=(self)",
    );
    if st.cfg.secure {
        set(h, "strict-transport-security", "max-age=31536000; includeSubDomains");
    }
    if !h.contains_key(header::CACHE_CONTROL) {
        set(h, "cache-control", "no-store");
    }
    res
}

/// Host, Cloudflare Access, and (for changes) Origin + custom header.
async fn gate(State(st): St, mut req: Request, next: Next) -> Response {
    let host = req.headers().get(header::HOST).and_then(|v| v.to_str().ok()).unwrap_or("").to_ascii_lowercase();
    if host != st.cfg.public_host {
        return deny(StatusCode::MISDIRECTED_REQUEST, "wrong host");
    }
    let token = req
        .headers()
        .get("cf-access-jwt-assertion")
        .and_then(|v| v.to_str().ok())
        .map(str::to_string)
        .or_else(|| cookie(req.headers(), "CF_Authorization"))
        .unwrap_or_default();
    let (email, exp) = match st.access.verify(&token).await {
        Ok(e) => e,
        Err(why) => {
            if !token.is_empty() {
                audit::log("-", &client_ip(req.headers()), &format!("refused: {why}"));
            }
            return deny(StatusCode::FORBIDDEN, "Forbidden");
        }
    };
    if req.method() != Method::GET && req.method() != Method::HEAD {
        let custom = req.headers().get("x-gt-request").and_then(|v| v.to_str().ok()) == Some("1");
        if !same_origin(&st, req.headers()) || !custom {
            audit::log(&email, &client_ip(req.headers()), &format!("refused: cross-site request to {}", req.uri().path()));
            return deny(StatusCode::FORBIDDEN, "cross-site request refused");
        }
    }
    req.extensions_mut().insert(Email(email));
    req.extensions_mut().insert(AccessExp(exp));
    next.run(req).await
}

// ---------- static files ----------

macro_rules! asset {
    ($path:literal, $ct:literal) => {
        get(|| async {
            ([(header::CONTENT_TYPE, $ct), (header::CACHE_CONTROL, "no-cache")], include_bytes!(concat!("../web/", $path)).as_slice())
        })
    };
}

// ---------- API ----------

async fn me(State(st): St, Extension(Email(email)): Extension<Email>, headers: HeaderMap) -> Response {
    let token = cookie(&headers, session_cookie(&st.cfg)).unwrap_or_default();
    let s = st.auth.session(&token, &email, Use::Peek);
    Json(json!({
        "email": email,
        "signedIn": s.is_some(),
        "csrf": s.map(|i| i.csrf),
        "hasPasskey": st.auth.has_passkey(&email),
        "enrolOpen": crate::auth::enrol_open(),
        "lockSecs": st.cfg.lock_secs,
        "pushKey": st.push.as_ref().map(|p| p.public_key.clone()),
        "version": env!("CARGO_PKG_VERSION"),
    }))
    .into_response()
}

#[derive(Deserialize)]
struct RegStart {
    code: String,
}

async fn register_start(State(st): St, Extension(Email(email)): Extension<Email>, headers: HeaderMap, Json(b): Json<RegStart>) -> Response {
    match st.auth.register_start(&email, &b.code) {
        Ok((ceremony, options)) => Json(json!({"ceremony": ceremony, "options": options})).into_response(),
        Err(e) => {
            audit::log(&email, &client_ip(&headers), &format!("add device refused: {e}"));
            api_err(e)
        }
    }
}

#[derive(Deserialize)]
struct RegFinish {
    ceremony: String,
    credential: RegisterPublicKeyCredential,
    #[serde(default)]
    label: String,
}

async fn register_finish(State(st): St, Extension(Email(email)): Extension<Email>, headers: HeaderMap, Json(b): Json<RegFinish>) -> Response {
    match st.auth.register_finish(&email, &b.ceremony, &b.credential, &b.label) {
        Ok(token) => {
            audit::log(&email, &client_ip(&headers), &format!("passkey added ({})", b.label.chars().take(60).collect::<String>()));
            panes::notify_desktop("New device added", &format!("{email} added a passkey for gridterm remote access"));
            let mut r = Json(json!({"ok": true})).into_response();
            r.headers_mut().insert(header::SET_COOKIE, set_session_cookie(&st.cfg, &token, st.cfg.session_secs));
            r
        }
        Err(e) => api_err(e),
    }
}

async fn login_start(State(st): St, Extension(Email(email)): Extension<Email>) -> Response {
    match st.auth.login_start(&email) {
        Ok((ceremony, options)) => Json(json!({"ceremony": ceremony, "options": options})).into_response(),
        Err(e) => api_err(e),
    }
}

#[derive(Deserialize)]
struct LoginFinish {
    ceremony: String,
    credential: PublicKeyCredential,
}

async fn login_finish(State(st): St, Extension(Email(email)): Extension<Email>, headers: HeaderMap, Json(b): Json<LoginFinish>) -> Response {
    let ip = client_ip(&headers);
    match st.auth.login_finish(&email, &b.ceremony, &b.credential) {
        Ok(token) => {
            audit::log(&email, &ip, "signed in (passkey)");
            let mut r = Json(json!({"ok": true})).into_response();
            r.headers_mut().insert(header::SET_COOKIE, set_session_cookie(&st.cfg, &token, st.cfg.session_secs));
            r
        }
        Err(e) => {
            audit::log(&email, &ip, &format!("sign-in failed: {e}"));
            api_err(e)
        }
    }
}

#[derive(Deserialize, Default)]
struct LogoutB {
    /// Also stop this device's notifications (locking keeps them: they are
    /// for when the app is closed).
    #[serde(default)]
    forget: bool,
}

async fn logout(State(st): St, Extension(Email(email)): Extension<Email>, headers: HeaderMap, body: Option<Json<LogoutB>>) -> Response {
    let token = cookie(&headers, session_cookie(&st.cfg)).unwrap_or_default();
    let forget = body.is_some_and(|b| b.forget);
    if let (true, Some(info), Some(push)) = (forget, st.auth.session(&token, &email, Use::Peek), st.push.as_ref()) {
        if let Some(cred) = info.cred {
            push.forget_device(&cred);
        }
    }
    st.auth.end_session(&token);
    audit::log(&email, &client_ip(&headers), "signed out");
    let mut r = Json(json!({"ok": true})).into_response();
    r.headers_mut().insert(header::SET_COOKIE, set_session_cookie(&st.cfg, "", 0));
    r
}

async fn list_panes(State(st): St, Extension(Email(email)): Extension<Email>, headers: HeaderMap) -> Response {
    if let Err(r) = need_session(&st, &headers, &email, false) {
        return r;
    }
    Json(json!({"windows": panes::windows(), "viewers": st.viewers.snapshot()})).into_response()
}

#[derive(Deserialize)]
struct HistQ {
    lines: Option<u32>,
}

async fn history(State(st): St, Extension(Email(email)): Extension<Email>, headers: HeaderMap, Path(s): Path<String>, Query(q): Query<HistQ>) -> Response {
    if let Err(r) = need_session(&st, &headers, &email, false) {
        return r;
    }
    if !panes::may_open(&s).await {
        return deny(StatusCode::NOT_FOUND, "no such tab");
    }
    match panes::history(&s, q.lines.unwrap_or(3000)).await {
        Some(t) => ([(header::CONTENT_TYPE, "text/plain; charset=utf-8")], t).into_response(),
        None => deny(StatusCode::NOT_FOUND, "no such tab"),
    }
}

#[derive(Deserialize)]
struct PasteB {
    session: String,
    text: String,
    #[serde(default)]
    enter: bool,
}

async fn paste(State(st): St, Extension(Email(email)): Extension<Email>, headers: HeaderMap, Json(b): Json<PasteB>) -> Response {
    let token = match need_session(&st, &headers, &email, true) {
        Ok((t, _)) => t,
        Err(r) => return r,
    };
    if b.text.len() > 64 * 1024 {
        return api_err("text too long");
    }
    if !panes::may_open(&b.session).await {
        return deny(StatusCode::NOT_FOUND, "no such tab");
    }
    // Typing needs control mode, which the desktop is told about (badge,
    // notification, audit log), so pasting can never happen unseen.
    if !st.viewers.controlling(&b.session, &token) {
        return deny(StatusCode::FORBIDDEN, "take control of this tab first");
    }
    audit::log(&email, &client_ip(&headers), &format!("paste {} ({} bytes{})", b.session, b.text.len(), if b.enter { " + Enter" } else { "" }));
    if panes::paste(&b.session, &b.text, b.enter).await {
        Json(json!({"ok": true})).into_response()
    } else {
        api_err("could not send")
    }
}

#[derive(Deserialize)]
struct SubB {
    subscription: Value,
}

async fn push_subscribe(State(st): St, Extension(Email(email)): Extension<Email>, headers: HeaderMap, Json(b): Json<SubB>) -> Response {
    let info = match need_session(&st, &headers, &email, true) {
        Ok((_, i)) => i,
        Err(r) => return r,
    };
    let Some(push) = st.push.as_ref() else { return api_err("notifications are off") };
    match push.subscribe(&email, info.cred, b.subscription) {
        Ok(()) => {
            audit::log(&email, &client_ip(&headers), "notifications on");
            Json(json!({"ok": true})).into_response()
        }
        Err(e) => api_err(e),
    }
}

#[derive(Deserialize)]
struct UnsubB {
    endpoint: String,
}

async fn push_unsubscribe(State(st): St, Extension(Email(email)): Extension<Email>, headers: HeaderMap, Json(b): Json<UnsubB>) -> Response {
    if let Err(r) = need_session(&st, &headers, &email, true) {
        return r;
    }
    if let Some(p) = st.push.as_ref() {
        p.unsubscribe(&email, &b.endpoint);
    }
    Json(json!({"ok": true})).into_response()
}

#[derive(Deserialize)]
struct WsQ {
    mode: Option<String>,
    fit: Option<u8>,
}

async fn ws_term(
    State(st): St,
    Extension(Email(email)): Extension<Email>,
    Extension(AccessExp(access_exp)): Extension<AccessExp>,
    headers: HeaderMap,
    Path(s): Path<String>,
    Query(q): Query<WsQ>,
    ws: WebSocketUpgrade,
) -> Response {
    if !same_origin(&st, &headers) {
        audit::log(&email, &client_ip(&headers), "refused: cross-site terminal connection");
        return deny(StatusCode::FORBIDDEN, "cross-site connection refused");
    }
    let token = match need_session(&st, &headers, &email, false) {
        Ok((t, _)) => t,
        Err(r) => return r,
    };
    if !panes::may_open(&s).await {
        return deny(StatusCode::NOT_FOUND, "no such tab");
    }
    let control = q.mode.as_deref() == Some("control");
    let open = term::Open { session: s, email, token, control, fit: control && q.fit == Some(1), ip: client_ip(&headers), access_exp };
    let st2 = st.clone();
    ws.max_message_size(256 * 1024).on_upgrade(move |sock| term::run(st2, sock, open))
}

#[cfg(feature = "test-login")]
async fn test_login(State(st): St, Extension(Email(email)): Extension<Email>) -> Response {
    let token = st.auth.test_session(&email);
    let mut r = Json(json!({"ok": true})).into_response();
    r.headers_mut().insert(header::SET_COOKIE, set_session_cookie(&st.cfg, &token, st.cfg.session_secs));
    r
}

/// The page itself: never stored, so Back after signing out cannot show it.
async fn index() -> Response {
    ([(header::CONTENT_TYPE, "text/html; charset=utf-8"), (header::CACHE_CONTROL, "no-store")], include_bytes!("../web/index.html").as_slice())
        .into_response()
}

async fn not_found() -> Response {
    deny(StatusCode::NOT_FOUND, "not found")
}

pub fn router(state: Arc<AppState>) -> Router {
    let r = Router::new()
        .route("/", get(index))
        .route("/app.js", asset!("app.js", "text/javascript; charset=utf-8"))
        .route("/app.css", asset!("app.css", "text/css; charset=utf-8"))
        .route("/sw.js", asset!("sw.js", "text/javascript; charset=utf-8"))
        .route("/manifest.webmanifest", asset!("manifest.webmanifest", "application/manifest+json"))
        .route("/icon.svg", asset!("icon.svg", "image/svg+xml"))
        .route("/icon-192.png", asset!("icon-192.png", "image/png"))
        .route("/icon-512.png", asset!("icon-512.png", "image/png"))
        .route("/icon-maskable-512.png", asset!("icon-maskable-512.png", "image/png"))
        .route("/vendor/xterm.js", asset!("vendor/xterm.js", "text/javascript; charset=utf-8"))
        .route("/vendor/xterm.css", asset!("vendor/xterm.css", "text/css; charset=utf-8"))
        .route("/api/me", get(me))
        .route("/api/register/start", post(register_start))
        .route("/api/register/finish", post(register_finish))
        .route("/api/login/start", post(login_start))
        .route("/api/login/finish", post(login_finish))
        .route("/api/logout", post(logout))
        .route("/api/panes", get(list_panes))
        .route("/api/history/{session}", get(history))
        .route("/api/paste", post(paste))
        .route("/api/push/subscribe", post(push_subscribe))
        .route("/api/push/unsubscribe", post(push_unsubscribe))
        .route("/ws/term/{session}", get(ws_term));
    #[cfg(feature = "test-login")]
    let r = r.route("/api/test-login", post(test_login));
    r.fallback(not_found)
        .layer(middleware::from_fn_with_state(state.clone(), gate))
        .layer(middleware::from_fn_with_state(state.clone(), security_headers))
        .layer(axum::extract::DefaultBodyLimit::max(256 * 1024))
        .with_state(state)
}

