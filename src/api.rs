//! Routes: static web app, JSON API, camera WebSocket.

use std::net::IpAddr;
use std::sync::Arc;
use std::time::Duration;

use serde::Deserialize;
use serde_json::{Value, json};

use crate::app::{App, default_max_streams};
use crate::auth::{SESSION_SECS, Token, hash_password, verify_password};
use crate::http::{Reply, Request, Response};
use crate::hub::SubError;
use crate::rtsp::{Error as RtspError, Session};
use crate::store::{Camera, Config, Nvr, Role, Transport, User};
use crate::web;

const COOKIE: &str = "cr_sid";
const LANGS: [&str; 2] = ["en", "vi"];

fn http(r: Response) -> Reply {
    Reply::Http(r)
}

fn err(status: u16, code: &str) -> Reply {
    http(Response::error(status, code))
}

fn ok(v: Value) -> Reply {
    http(Response::json(200, &v))
}

pub async fn route(app: &Arc<App>, req: &Request) -> Reply {
    let path = req.path.as_str();
    if req.method == "GET"
        && let Some(r) = web::asset(path, web::accepts_gzip(req.header("accept-encoding")))
    {
        return http(r);
    }
    if let Some(id) = path.strip_prefix("/ws/cam/") {
        return stream(app, req, id);
    }
    if !path.starts_with("/api/") {
        return err(404, "not_found");
    }
    if req.method == "POST" && req.header("x-requested-with") != Some("camrelay") {
        // Cross-site forms cannot set custom headers: cheap CSRF guard on top of SameSite.
        return err(403, "csrf");
    }
    match (req.method.as_str(), path) {
        ("GET", "/api/me") => me(app, req),
        ("POST", "/api/setup") => setup(app, req).await,
        ("POST", "/api/login") => login(app, req).await,
        ("POST", "/api/login/remember") => login_remembered(app, req),
        ("POST", "/api/logout") => logout(app, req),
        _ => {
            let Some((user, _, tok)) = session(app, req) else { return err(401, "unauthorized") };
            match (req.method.as_str(), path) {
                ("POST", "/api/me/lang") => set_lang(app, &user, req),
                ("GET", "/api/me/sessions") => ok(json!({ "sessions": app.auth.devices(user.id, &tok) })),
                ("POST", "/api/me/sessions/others") => sign_out_others(app, &user, req),
                ("POST", _) if device_id(path).is_some() => {
                    sign_out_device(app, &user, &tok, device_id(path).unwrap_or_default())
                }
                ("POST", "/api/me/password") => change_password(app, &user, req).await,
                ("POST", "/api/me/remember") => renew_remember(app, &user, &tok, req),
                ("GET", "/api/cameras") => cameras(app, &user),
                _ if path.starts_with("/api/admin/") => {
                    if user.role != Role::Admin {
                        return err(403, "forbidden");
                    }
                    admin(app, &user, req).await
                }
                _ => err(404, "not_found"),
            }
        }
    }
}

fn token(req: &Request) -> Option<String> {
    req.cookie(COOKIE).filter(|t| t.len() <= 80 && t.bytes().all(|b| b.is_ascii_hexdigit() || b == b'.'))
}

fn session(app: &App, req: &Request) -> Option<(User, Token, String)> {
    let t = token(req)?;
    let s = app.auth.session_user(&t)?;
    let user = app.store.get().user(s.user_id).filter(|u| u.session_ver == s.ver).cloned()?;
    app.auth.mark_seen(&t, user.id, client_ip(app, req), req.header("user-agent").unwrap_or(""));
    Some((user, s, t))
}

fn current_user(app: &App, req: &Request) -> Option<User> {
    session(app, req).map(|s| s.0)
}

fn session_ver(app: &App, user_id: u32) -> u32 {
    app.store.get().user(user_id).map_or(0, |u| u.session_ver)
}

/// New cookie for this browser after its old one was invalidated or is due for renewal.
fn fresh_cookie(app: &App, req: &Request, user_id: u32) -> String {
    session_cookie(app, req, &app.auth.create_session(user_id, session_ver(app, user_id)), SESSION_SECS as u32)
}

/// A new remember token for the browser holding `cookie` (its previous one is signed out).
fn new_remember(app: &App, user_id: u32, cookie: &str) -> String {
    let r = app.auth.create_remember(user_id, session_ver(app, user_id));
    app.auth.link_remember(cookie, &r);
    r
}

/// Cookie header and remember token for a browser that just signed in.
fn sign_in(app: &App, req: &Request, user_id: u32, remember: bool) -> (String, Option<String>) {
    let cookie = app.auth.create_session(user_id, session_ver(app, user_id));
    let r = remember.then(|| new_remember(app, user_id, &cookie));
    (session_cookie(app, req, &cookie, SESSION_SECS as u32), r)
}

fn remember_token(t: &str) -> bool {
    t.len() <= 80 && t.bytes().all(|b| b.is_ascii_hexdigit() || b == b'.' || b == b'r')
}

/// Sign the user out on every device by bumping `session_ver` (saved to the config file).
fn bump_session_ver(cfg: &mut Config, user_id: u32) {
    if let Some(u) = cfg.users.iter_mut().find(|u| u.id == user_id) {
        u.session_ver = u.session_ver.wrapping_add(1);
    }
}

fn client_ip(app: &App, req: &Request) -> IpAddr {
    req.client_ip(&app.opts.trusted_proxies)
}

fn is_local(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v) => v.is_private() || v.is_loopback() || v.is_link_local(),
        IpAddr::V6(v) => {
            v.is_loopback() || (v.segments()[0] & 0xfe00) == 0xfc00 || (v.segments()[0] & 0xffc0) == 0xfe80
        }
    }
}

/// First supported language in Accept-Language order, else English.
pub fn detect_lang(accept: Option<&str>) -> &'static str {
    let mut best: Option<(f32, usize, &'static str)> = None;
    for (i, part) in accept.unwrap_or("").split(',').enumerate() {
        let mut it = part.trim().split(';');
        let tag = it.next().unwrap_or("").trim().to_ascii_lowercase();
        let q = it.find_map(|p| p.trim().strip_prefix("q=").and_then(|v| v.parse::<f32>().ok())).unwrap_or(1.0);
        let primary = tag.split('-').next().unwrap_or("");
        if let Some(l) = LANGS.iter().find(|l| **l == primary)
            && q > 0.0
            && best.is_none_or(|(bq, bi, _)| q > bq || (q == bq && i < bi))
        {
            best = Some((q, i, l));
        }
    }
    best.map(|b| b.2).unwrap_or("en")
}

fn session_cookie(app: &App, req: &Request, token: &str, max_age: u32) -> String {
    let secure = if req.is_https(&app.opts.trusted_proxies) { "; Secure" } else { "" };
    format!("{COOKIE}={token}; Path=/; HttpOnly; SameSite=Strict; Max-Age={max_age}{secure}")
}

fn body<T: for<'de> Deserialize<'de>>(req: &Request) -> Result<T, Reply> {
    serde_json::from_slice(&req.body).map_err(|_| err(400, "bad_request"))
}

fn user_json(u: &User) -> Value {
    json!({ "id": u.id, "username": u.username, "role": u.role, "lang": u.lang })
}

fn me(app: &App, req: &Request) -> Reply {
    let sess = session(app, req);
    let no_users = app.store.get().users.is_empty();
    let user = sess.as_ref().map(|s| &s.0);
    let res = Response::json(200, &json!({
        "user": user.map(user_json),
        "lang": detect_lang(req.header("accept-language")),
        "setup": no_users,
        "setup_allowed": no_users && is_local(client_ip(app, req)),
        "version": env!("CARGO_PKG_VERSION"),
    }));
    // Sliding expiry: the app calls /api/me on every load, so an active browser stays signed in.
    match sess {
        Some((u, s, old)) if s.needs_renew() => {
            let new = app.auth.create_session(u.id, u.session_ver);
            app.auth.renew_session(&old, &new);
            http(res.with("Set-Cookie", session_cookie(app, req, &new, SESSION_SECS as u32)))
        }
        _ => http(res),
    }
}

fn valid_username(s: &str) -> bool {
    (1..=32).contains(&s.chars().count())
        && s.chars().all(|c| c.is_alphanumeric() || matches!(c, '.' | '_' | '-' | '@'))
}

fn valid_password(s: &str) -> bool {
    (6..=128).contains(&s.chars().count())
}

async fn hash_async(app: &App, pw: String) -> String {
    let _permit = app.auth.hash_gate.acquire().await;
    tokio::task::spawn_blocking(move || hash_password(&pw)).await.unwrap_or_default()
}

async fn verify_async(app: &App, pw: String, hash: String) -> bool {
    let _permit = app.auth.hash_gate.acquire().await;
    tokio::task::spawn_blocking(move || verify_password(&pw, &hash)).await.unwrap_or(false)
}

#[derive(Deserialize)]
struct Creds {
    username: String,
    password: String,
    #[serde(default)]
    lang: Option<String>,
    /// "Remember account": also return a remember token.
    #[serde(default)]
    remember: bool,
}

async fn setup(app: &App, req: &Request) -> Reply {
    if !is_local(client_ip(app, req)) {
        return err(403, "setup_local_only");
    }
    let c: Creds = match body(req) {
        Ok(c) => c,
        Err(r) => return r,
    };
    if !valid_username(&c.username) {
        return err(400, "bad_username");
    }
    if !valid_password(&c.password) {
        return err(400, "weak_password");
    }
    let hash = hash_async(app, c.password).await;
    let lang = c.lang.filter(|l| LANGS.contains(&l.as_str()));
    let res = app.store.update(|cfg| {
        if !cfg.users.is_empty() {
            return Err("setup_done".into());
        }
        let id = cfg.alloc_id();
        cfg.users.push(User {
            id,
            username: c.username.clone(),
            role: Role::Admin,
            hash,
            lang,
            grant_nvrs: vec![],
            grant_cams: vec![],
            session_ver: 0,
        });
        Ok(id)
    });
    match res {
        Ok(id) => {
            app.auth.log(client_ip(app, req), &c.username, "ok");
            http(Response::json(200, &json!({ "ok": true })).with("Set-Cookie", fresh_cookie(app, req, id)))
        }
        Err(e) if e == "setup_done" => err(409, "setup_done"),
        Err(e) => {
            crate::log!("config write failed: {e}");
            err(500, "save_failed")
        }
    }
}

// Valid hash of a random password: used for unknown user names so timing does not reveal them.
fn dummy_hash() -> &'static str {
    static H: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    H.get_or_init(|| hash_password(&crate::util::random_hex(8)))
}

async fn login(app: &App, req: &Request) -> Reply {
    let ip = client_ip(app, req);
    let c: Creds = match body(req) {
        Ok(c) => c,
        Err(r) => return r,
    };
    if app.auth.is_locked(ip) {
        app.auth.log(ip, &c.username, "locked");
        return err(429, "locked");
    }
    let user = app.store.get().users.iter().find(|u| u.username == c.username).cloned();
    let hash = user.as_ref().map(|u| u.hash.clone()).unwrap_or_else(|| dummy_hash().to_string());
    let good = verify_async(app, c.password, hash).await && user.is_some();
    match user {
        Some(u) if good => {
            app.auth.record_success(ip);
            app.auth.log(ip, &u.username, "ok");
            let (cookie, remember) = sign_in(app, req, u.id, c.remember);
            let res = Response::json(200, &json!({ "user": user_json(&u), "remember": remember }));
            http(res.with("Set-Cookie", cookie))
        }
        _ => {
            app.auth.record_fail(ip);
            app.auth.log(ip, &c.username, "fail");
            err(401, "bad_login")
        }
    }
}

#[derive(Deserialize)]
struct RememberBody {
    #[serde(default)]
    token: String,
}

/// Sign in with a remember token instead of a password; it is swapped for a new one.
fn login_remembered(app: &App, req: &Request) -> Reply {
    let ip = client_ip(app, req);
    let b: RememberBody = match body(req) {
        Ok(b) => b,
        Err(r) => return r,
    };
    if app.auth.is_locked(ip) {
        return err(429, "locked");
    }
    let t = Some(b.token.as_str()).filter(|t| remember_token(t)).and_then(|t| app.auth.remember_user(t));
    let user = t.and_then(|t| app.store.get().user(t.user_id).filter(|u| u.session_ver == t.ver).cloned());
    let Some(u) = user else { return err(401, "remember_expired") };
    app.auth.drop_remember(&b.token);
    app.auth.record_success(ip);
    app.auth.log(ip, &u.username, "auto");
    let (cookie, remember) = sign_in(app, req, u.id, true);
    http(Response::json(200, &json!({ "user": user_json(&u), "remember": remember })).with("Set-Cookie", cookie))
}

/// A new remember token for this signed-in browser: after a password change or "sign out
/// other devices" (which invalidate the old one), or to keep it from expiring while in use.
fn renew_remember(app: &App, user: &User, cookie: &str, req: &Request) -> Reply {
    let b: RememberBody = match body(req) {
        Ok(b) => b,
        Err(r) => return r,
    };
    if remember_token(&b.token) && app.auth.remember_user(&b.token).is_some_and(|t| t.user_id == user.id) {
        app.auth.drop_remember(&b.token);
    }
    ok(json!({ "remember": new_remember(app, user.id, cookie) }))
}

fn logout(app: &App, req: &Request) -> Reply {
    // Only remember valid cookies as signed out, so junk cannot fill the list.
    if let Some(t) = token(req)
        && app.auth.session_user(&t).is_some()
    {
        app.auth.drop_session(&t);
    }
    http(Response::json(200, &json!({ "ok": true })).with("Set-Cookie", session_cookie(app, req, "", 0)))
}

fn set_lang(app: &App, user: &User, req: &Request) -> Reply {
    #[derive(Deserialize)]
    struct B {
        lang: String,
    }
    let b: B = match body(req) {
        Ok(b) => b,
        Err(r) => return r,
    };
    if !LANGS.contains(&b.lang.as_str()) {
        return err(400, "bad_lang");
    }
    if user.lang.as_deref() == Some(b.lang.as_str()) {
        return ok(json!({ "ok": true })); // no flash write
    }
    save(app.store.update(|cfg| {
        if let Some(u) = cfg.users.iter_mut().find(|u| u.id == user.id) {
            u.lang = Some(b.lang.clone());
        }
        Ok(())
    }))
}

fn save(r: Result<(), String>) -> Reply {
    match r {
        Ok(()) => ok(json!({ "ok": true })),
        Err(e) if !e.contains(' ') && !e.contains('/') => err(400, &e), // validation code
        Err(e) => {
            crate::log!("config write failed: {e}");
            err(500, "save_failed")
        }
    }
}

async fn change_password(app: &App, user: &User, req: &Request) -> Reply {
    #[derive(Deserialize)]
    struct B {
        old: String,
        new: String,
    }
    let b: B = match body(req) {
        Ok(b) => b,
        Err(r) => return r,
    };
    if !valid_password(&b.new) {
        return err(400, "weak_password");
    }
    if !verify_async(app, b.old, user.hash.clone()).await {
        return err(400, "wrong_old_password");
    }
    let hash = hash_async(app, b.new).await;
    let r = app.store.update(|cfg| {
        if let Some(u) = cfg.users.iter_mut().find(|u| u.id == user.id) {
            u.hash = hash;
        }
        bump_session_ver(cfg, user.id);
        Ok(())
    });
    if r.is_err() {
        return save(r);
    }
    // Other devices are signed out; this browser gets a new cookie.
    app.auth.drop_user_sessions(user.id);
    http(Response::json(200, &json!({ "ok": true })).with("Set-Cookie", fresh_cookie(app, req, user.id)))
}

/// `/api/me/sessions/<id>/delete` → `<id>`.
fn device_id(path: &str) -> Option<&str> {
    path.strip_prefix("/api/me/sessions/")?.strip_suffix("/delete").filter(|id| !id.is_empty())
}

/// Sign out one other browser of this user (it is listed under "Signed-in devices").
fn sign_out_device(app: &App, user: &User, current: &str, id: &str) -> Reply {
    match app.auth.device_token(user.id, id) {
        Some(t) if t == current => err(400, "current_device"),
        Some(t) => {
            app.auth.drop_session(&t);
            ok(json!({ "ok": true }))
        }
        None => err(404, "not_found"),
    }
}

/// Sign out every other browser, including ones not seen since the last restart.
fn sign_out_others(app: &App, user: &User, req: &Request) -> Reply {
    if let Err(e) = app.store.update(|cfg| {
        bump_session_ver(cfg, user.id);
        Ok(())
    }) {
        return save(Err(e));
    }
    app.auth.drop_user_sessions(user.id);
    http(Response::json(200, &json!({ "ok": true })).with("Set-Cookie", fresh_cookie(app, req, user.id)))
}

fn sorted_cameras(cfg: &Config) -> Vec<&Camera> {
    let mut cams: Vec<&Camera> = cfg.cameras.iter().collect();
    cams.sort_by_key(|c| (c.order, c.id));
    cams
}

fn cam_codec(app: &App, c: &Camera) -> String {
    app.camera_codec(c.id).unwrap_or_else(|| c.codec.clone())
}

fn cameras(app: &App, user: &User) -> Reply {
    let cfg = app.store.get();
    let mut groups = Vec::new();
    for n in cfg.nvrs.iter().filter(|n| n.enabled) {
        let cams: Vec<Value> = sorted_cameras(&cfg)
            .into_iter()
            .filter(|c| c.nvr_id == n.id && cfg.can_view(user, c))
            .map(|c| json!({ "id": c.id, "name": c.name, "codec": cam_codec(app, c) }))
            .collect();
        if !cams.is_empty() {
            groups.push(json!({ "id": n.id, "name": n.name, "state": app.nvr_state(n.id).state, "cameras": cams }));
        }
    }
    ok(json!({ "groups": groups }))
}

fn stream(app: &Arc<App>, req: &Request, id: &str) -> Reply {
    let Some(user) = current_user(app, req) else { return Reply::StreamStatus("unauthorized") };
    let Ok(cam_id) = id.parse::<u32>() else { return Reply::StreamStatus("notfound") };
    {
        let cfg = app.store.get();
        let Some(cam) = cfg.camera(cam_id) else { return Reply::StreamStatus("notfound") };
        if !cfg.can_view(&user, cam) {
            return Reply::StreamStatus("forbidden");
        }
    }
    match app.streams.subscribe(app, cam_id, user.id) {
        Ok((hub, viewer)) => Reply::Stream(hub, viewer),
        Err(SubError::Busy) => Reply::StreamStatus("busy"),
        Err(SubError::Auth) => Reply::StreamStatus("auth"),
        Err(SubError::Disabled) => Reply::StreamStatus("disabled"),
        Err(SubError::NotFound) => Reply::StreamStatus("notfound"),
    }
}

// ---------------------------------------------------------------- admin

async fn admin(app: &Arc<App>, me: &User, req: &Request) -> Reply {
    let path = &req.path["/api/admin/".len()..];
    let parts: Vec<&str> = path.split('/').collect();
    match (req.method.as_str(), parts.as_slice()) {
        ("GET", ["state"]) => admin_state(app),
        ("POST", ["nvrs"]) => save_nvr(app, req),
        ("POST", ["nvrs", "test"]) => test_nvr(app, req).await,
        ("POST", ["nvrs", id, "delete"]) => match id.parse() {
            Ok(id) => delete_nvr(app, id),
            Err(_) => err(400, "bad_request"),
        },
        ("POST", ["cameras"]) => save_camera(app, req),
        ("POST", ["cameras", "order"]) => order_cameras(app, req),
        ("POST", ["cameras", id, "delete"]) => match id.parse::<u32>() {
            Ok(id) => {
                let r = app.store.update(|cfg| {
                    cfg.delete_camera(id);
                    Ok(())
                });
                app.streams.stop_where("gone", |h| h.cam_id == id);
                save(r)
            }
            Err(_) => err(400, "bad_request"),
        },
        ("POST", ["users"]) => save_user(app, me, req).await,
        ("POST", ["users", id, "delete"]) => match id.parse() {
            Ok(id) => delete_user(app, me, id),
            Err(_) => err(400, "bad_request"),
        },
        ("POST", ["users", id, "kick"]) => match id.parse::<u32>() {
            Ok(id) => {
                if let Err(e) = app.store.update(|cfg| {
                    bump_session_ver(cfg, id);
                    Ok(())
                }) {
                    return save(Err(e));
                }
                app.auth.drop_user_sessions(id);
                app.streams.kick_user(id);
                let res = Response::json(200, &json!({ "ok": true }));
                http(if id == me.id { res.with("Set-Cookie", fresh_cookie(app, req, id)) } else { res })
            }
            Err(_) => err(400, "bad_request"),
        },
        ("POST", ["settings"]) => save_settings(app, req),
        ("POST", ["tunnel"]) => save_tunnel(app, req),
        ("POST", ["update", "check"]) => {
            crate::update::check(app).await;
            ok(json!({ "update": update_json(app) }))
        }
        ("POST", ["update", "install"]) => match crate::update::start(app) {
            Ok(()) => ok(json!({ "update": update_json(app) })),
            Err(code) => err(409, code),
        },
        _ => err(404, "not_found"),
    }
}

fn admin_state(app: &App) -> Reply {
    let cfg = app.store.get();
    let nvrs: Vec<Value> = cfg
        .nvrs
        .iter()
        .map(|n| {
            let st = app.nvr_state(n.id);
            json!({
                "id": n.id, "name": n.name, "host": n.host, "port": n.port, "transport": n.transport,
                "username": n.username, "has_password": !n.password.is_empty(), "enabled": n.enabled,
                "channels": n.channels,
                "state": if n.enabled { st.state } else { "disabled" }, "detail": st.detail,
            })
        })
        .collect();
    let cameras: Vec<Value> = sorted_cameras(&cfg)
        .into_iter()
        .map(|c| {
            json!({ "id": c.id, "nvr_id": c.nvr_id, "channel": c.channel, "subtype": c.subtype,
                    "name": c.name, "order": c.order, "codec": cam_codec(app, c) })
        })
        .collect();
    let users: Vec<Value> = cfg
        .users
        .iter()
        .map(|u| {
            json!({ "id": u.id, "username": u.username, "role": u.role, "lang": u.lang,
                    "grant_nvrs": u.grant_nvrs, "grant_cams": u.grant_cams,
                    "sessions": app.auth.session_count(u.id) })
        })
        .collect();
    let streams: Vec<Value> = app
        .streams
        .snapshot()
        .iter()
        .map(|h| json!({ "cam_id": h.cam_id, "nvr_id": h.nvr_id, "viewers": h.viewer_count(), "status": h.status() }))
        .collect();
    let max_setting = cfg.settings.max_streams;
    drop(cfg);
    ok(json!({
        "nvrs": nvrs,
        "cameras": cameras,
        "users": users,
        "settings": {
            "max_streams": max_setting,
            "default_max_streams": default_max_streams(),
            "max_streams_locked": app.opts.max_streams_override.is_some(),
        },
        "status": {
            "streams": streams,
            "active": app.streams.count(),
            "max": app.max_streams(),
            "rss_kb": crate::util::rss_kb(),
            "uptime": app.started.elapsed().as_secs(),
            "version": env!("CARGO_PKG_VERSION"),
            "update": update_json(app),
        },
        "log": app.auth.log_lines(),
        "tunnel": tunnel_json(app),
    }))
}

fn update_json(app: &App) -> Value {
    let st = crate::update::state(app);
    let available = st.latest.as_deref().is_some_and(crate::update::is_newer);
    json!({
        "current": env!("CARGO_PKG_VERSION"),
        "latest": st.latest,
        "available": available,
        "checked_at": st.checked_at,
        "check_error": st.check_error,
        "state": st.state,
        "error": st.error,
        "mode": crate::update::mode(&app.opts.config_dir),
        "command": crate::update::MANUAL_COMMAND,
    })
}

#[derive(Deserialize)]
struct NvrBody {
    #[serde(default)]
    id: Option<u32>,
    #[serde(default)]
    name: String,
    host: String,
    port: u16,
    transport: Transport,
    #[serde(default)]
    username: String,
    #[serde(default)]
    password: String,
    #[serde(default = "yes")]
    enabled: bool,
    #[serde(default = "eight")]
    channels: u32,
}

fn yes() -> bool {
    true
}
fn eight() -> u32 {
    8
}

fn valid_host(h: &str) -> bool {
    !h.is_empty()
        && h.len() <= 253
        && h.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | ':' | '[' | ']'))
}

fn save_nvr(app: &App, req: &Request) -> Reply {
    let b: NvrBody = match body(req) {
        Ok(b) => b,
        Err(r) => return r,
    };
    let name = b.name.trim().to_string();
    if name.is_empty() || name.chars().count() > 64 {
        return err(400, "bad_name");
    }
    if !valid_host(b.host.trim()) || b.port == 0 {
        return err(400, "bad_address");
    }
    if !(1..=128).contains(&b.channels) {
        return err(400, "bad_channels");
    }
    let r = app.store.update(|cfg| {
        let id = match b.id {
            Some(id) => {
                let n = cfg.nvrs.iter_mut().find(|n| n.id == id).ok_or("not_found")?;
                n.name = name.clone();
                n.host = b.host.trim().to_string();
                n.port = b.port;
                n.transport = b.transport;
                n.username = b.username.clone();
                if !b.password.is_empty() {
                    n.password = b.password.clone(); // empty = keep the old one
                }
                n.enabled = b.enabled;
                n.channels = b.channels;
                id
            }
            None => {
                let id = cfg.alloc_id();
                cfg.nvrs.push(Nvr {
                    id,
                    name: name.clone(),
                    host: b.host.trim().to_string(),
                    port: b.port,
                    transport: b.transport,
                    username: b.username.clone(),
                    password: b.password.clone(),
                    enabled: b.enabled,
                    channels: b.channels,
                });
                id
            }
        };
        Ok(id)
    });
    match r {
        Ok(id) => {
            // New settings: forget a previous "wrong password" block and reconnect streams.
            app.clear_nvr_state(id);
            app.streams.stop_where("reconfig", |h| h.nvr_id == id);
            ok(json!({ "ok": true, "id": id }))
        }
        Err(e) => save(Err(e)),
    }
}

fn delete_nvr(app: &App, id: u32) -> Reply {
    let r = app.store.update(|cfg| {
        cfg.delete_nvr(id);
        Ok(())
    });
    app.streams.stop_where("gone", |h| h.nvr_id == id);
    app.clear_nvr_state(id);
    save(r)
}

async fn describe_one(nvr: &Nvr, channel: u32, subtype: u32) -> Result<Value, RtspError> {
    let mut s = Session::connect(&nvr.source(channel, subtype)).await?;
    let d = s.describe().await?;
    let (w, h) = d.dimensions();
    Ok(json!({ "codec": d.codec.name(), "width": w, "height": h }))
}

/// Log in once and list channels (DESCRIBE only: nothing on the NVR is changed).
async fn probe(nvr: &Nvr) -> Value {
    let mut channels = Vec::new();
    for ch in 1..=nvr.channels {
        match describe_one(nvr, ch, 1).await {
            Ok(sub) => {
                let main = describe_one(nvr, ch, 0).await.ok();
                channels.push(json!({ "channel": ch, "sub": sub, "main": main }));
            }
            Err(RtspError::Auth) => return json!({ "ok": false, "error": "auth" }),
            Err(RtspError::Connect(_)) if ch == 1 => return json!({ "ok": false, "error": "unreachable" }),
            Err(RtspError::Connect(_)) => break,
            Err(_) => {} // channel missing or not streaming
        }
    }
    json!({ "ok": true, "channels": channels })
}

async fn test_nvr(app: &App, req: &Request) -> Reply {
    let b: NvrBody = match body(req) {
        Ok(b) => b,
        Err(r) => return r,
    };
    if !valid_host(b.host.trim()) || b.port == 0 {
        return err(400, "bad_address");
    }
    let mut password = b.password.clone();
    if password.is_empty()
        && let Some(id) = b.id
    {
        password = app.store.get().nvr(id).map(|n| n.password.clone()).unwrap_or_default();
    }
    let nvr = Nvr {
        id: b.id.unwrap_or(0),
        name: b.name,
        host: b.host.trim().to_string(),
        port: b.port,
        transport: b.transport,
        username: b.username,
        password,
        enabled: true,
        channels: b.channels.clamp(1, 128),
    };
    let result = match tokio::time::timeout(Duration::from_secs(90), probe(&nvr)).await {
        Ok(v) => v,
        Err(_) => json!({ "ok": false, "error": "timeout" }),
    };
    if let Some(id) = b.id {
        match result["error"].as_str() {
            None => app.set_nvr_state(id, "online", ""),
            Some("auth") => {
                // Only block saved credentials if they were the ones tested.
                if b.password.is_empty() {
                    app.set_nvr_state(id, "auth", "");
                }
            }
            Some("unreachable") => app.set_nvr_state(id, "unreachable", ""),
            _ => {}
        }
    }
    ok(result)
}

#[derive(Deserialize)]
struct CameraBody {
    #[serde(default)]
    id: Option<u32>,
    nvr_id: u32,
    channel: u32,
    subtype: u32,
    name: String,
    #[serde(default)]
    codec: Option<String>,
}

fn save_camera(app: &App, req: &Request) -> Reply {
    let b: CameraBody = match body(req) {
        Ok(b) => b,
        Err(r) => return r,
    };
    let name = b.name.trim().to_string();
    if name.is_empty() || name.chars().count() > 64 {
        return err(400, "bad_name");
    }
    if !(1..=256).contains(&b.channel) || b.subtype > 2 {
        return err(400, "bad_channel");
    }
    let codec = b.codec.filter(|c| c.len() <= 16).unwrap_or_default();
    let r = app.store.update(|cfg| {
        if cfg.nvr(b.nvr_id).is_none() {
            return Err("not_found".into());
        }
        match b.id {
            Some(id) => {
                let c = cfg.cameras.iter_mut().find(|c| c.id == id).ok_or("not_found")?;
                c.name = name.clone();
                c.channel = b.channel;
                c.subtype = b.subtype;
                if !codec.is_empty() {
                    c.codec = codec.clone();
                }
                Ok(id)
            }
            None => {
                let id = cfg.alloc_id();
                let order = cfg.cameras.iter().map(|c| c.order).max().unwrap_or(0) + 1;
                cfg.cameras.push(Camera {
                    id,
                    nvr_id: b.nvr_id,
                    channel: b.channel,
                    subtype: b.subtype,
                    name: name.clone(),
                    order,
                    codec: codec.clone(),
                });
                Ok(id)
            }
        }
    });
    match r {
        Ok(id) => {
            app.streams.stop_where("reconfig", |h| h.cam_id == id);
            ok(json!({ "ok": true, "id": id }))
        }
        Err(e) => save(Err(e)),
    }
}

fn order_cameras(app: &App, req: &Request) -> Reply {
    #[derive(Deserialize)]
    struct B {
        ids: Vec<u32>,
    }
    let b: B = match body(req) {
        Ok(b) => b,
        Err(r) => return r,
    };
    save(app.store.update(|cfg| {
        for (i, id) in b.ids.iter().enumerate() {
            if let Some(c) = cfg.cameras.iter_mut().find(|c| c.id == *id) {
                c.order = i as i32;
            }
        }
        Ok(())
    }))
}

#[derive(Deserialize)]
struct UserBody {
    #[serde(default)]
    id: Option<u32>,
    username: String,
    role: Role,
    #[serde(default)]
    password: String,
    #[serde(default)]
    grant_nvrs: Vec<u32>,
    #[serde(default)]
    grant_cams: Vec<u32>,
}

async fn save_user(app: &App, me: &User, req: &Request) -> Reply {
    let b: UserBody = match body(req) {
        Ok(b) => b,
        Err(r) => return r,
    };
    let username = b.username.trim().to_string();
    if !valid_username(&username) {
        return err(400, "bad_username");
    }
    if (b.id.is_none() || !b.password.is_empty()) && !valid_password(&b.password) {
        return err(400, "weak_password");
    }
    let hash = if b.password.is_empty() { None } else { Some(hash_async(app, b.password.clone()).await) };
    let r = app.store.update(|cfg| {
        if cfg.users.iter().any(|u| u.username == username && Some(u.id) != b.id) {
            return Err("username_taken".into());
        }
        let grant_nvrs: Vec<u32> = b.grant_nvrs.iter().copied().filter(|id| cfg.nvr(*id).is_some()).collect();
        let grant_cams: Vec<u32> = b.grant_cams.iter().copied().filter(|id| cfg.camera(*id).is_some()).collect();
        let id = match b.id {
            Some(id) => {
                let admins = cfg.users.iter().filter(|u| u.role == Role::Admin && u.id != id).count();
                if b.role != Role::Admin && admins == 0 {
                    return Err("last_admin".into());
                }
                let u = cfg.users.iter_mut().find(|u| u.id == id).ok_or("not_found")?;
                u.username = username.clone();
                u.role = b.role;
                if let Some(h) = &hash {
                    u.hash = h.clone();
                    u.session_ver = u.session_ver.wrapping_add(1);
                }
                u.grant_nvrs = grant_nvrs;
                u.grant_cams = grant_cams;
                id
            }
            None => {
                let id = cfg.alloc_id();
                cfg.users.push(User {
                    id,
                    username: username.clone(),
                    role: b.role,
                    hash: hash.clone().unwrap_or_default(),
                    lang: None,
                    grant_nvrs,
                    grant_cams,
                    session_ver: 0,
                });
                id
            }
        };
        Ok(id)
    });
    match r {
        Ok(id) => {
            if b.id.is_some() {
                // Permissions may have shrunk: drop live views so they are re-checked.
                app.streams.kick_user(id);
                if hash.is_some() {
                    app.auth.drop_user_sessions(id);
                    if id == me.id {
                        let res = Response::json(200, &json!({ "ok": true, "id": id }));
                        return http(res.with("Set-Cookie", fresh_cookie(app, req, id)));
                    }
                }
            }
            ok(json!({ "ok": true, "id": id }))
        }
        Err(e) => save(Err(e)),
    }
}

fn delete_user(app: &App, me: &User, id: u32) -> Reply {
    if id == me.id {
        return err(400, "cannot_delete_self");
    }
    let r = app.store.update(|cfg| {
        cfg.users.retain(|u| u.id != id);
        Ok(())
    });
    app.auth.drop_user_sessions(id);
    app.streams.kick_user(id);
    save(r)
}

fn save_settings(app: &App, req: &Request) -> Reply {
    #[derive(Deserialize)]
    struct B {
        max_streams: Option<u32>,
    }
    let b: B = match body(req) {
        Ok(b) => b,
        Err(r) => return r,
    };
    if b.max_streams.is_some_and(|m| !(1..=64).contains(&m)) {
        return err(400, "bad_max_streams");
    }
    save(app.store.update(|cfg| {
        cfg.settings.max_streams = b.max_streams;
        Ok(())
    }))
}

fn tunnel_json(app: &App) -> Value {
    let st = app.tunnel_state();
    let configured = app.store.get().settings.tunnel_token.is_some();
    json!({ "configured": configured, "status": st.status, "error": st.error, "hostnames": st.hostnames })
}

/// Set or remove the Cloudflare Tunnel token. The token is a secret: it is never sent back.
fn save_tunnel(app: &App, req: &Request) -> Reply {
    #[derive(Deserialize)]
    struct B {
        token: Option<String>,
    }
    let b: B = match body(req) {
        Ok(b) => b,
        Err(r) => return r,
    };
    // Accept the whole "cloudflared service install <token>" line pasted from the dashboard.
    let token = b.token.map(|t| t.split_whitespace().last().unwrap_or("").to_string()).filter(|t| !t.is_empty());
    if let Some(t) = &token {
        // The dashboard shows the token masked with '*'; only its copy button gives the real one.
        if t.contains('*') {
            return err(400, "token_masked");
        }
        if !crate::tunnel::token_valid(t) {
            return err(400, "bad_token");
        }
    }
    let r = app.store.update(|cfg| {
        cfg.settings.tunnel_token = token.clone();
        Ok(())
    });
    if r.is_ok() {
        app.tunnel_changed.notify_one();
    }
    match r {
        Ok(()) => ok(json!({ "ok": true, "tunnel": tunnel_json(app) })),
        Err(e) => save(Err(e)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lang_detection() {
        assert_eq!(detect_lang(Some("vi-VN,vi;q=0.9,en-US;q=0.8,en;q=0.7")), "vi");
        assert_eq!(detect_lang(Some("fr-FR,fr;q=0.9")), "en");
        assert_eq!(detect_lang(Some("fr-FR,en;q=0.5,vi;q=0.8")), "vi");
        assert_eq!(detect_lang(None), "en");
    }

    #[test]
    fn local_ips() {
        assert!(is_local("192.168.1.5".parse().unwrap()));
        assert!(is_local("::1".parse().unwrap()));
        assert!(!is_local("8.8.8.8".parse().unwrap()));
    }
}
