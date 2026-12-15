//! Built-in Cloudflare Tunnel (libcfd): the server dials out to Cloudflare itself, so no port has to
//! be opened and no separate `cloudflared` (30–50 MB of RAM) has to run. Requests are handed straight
//! to the normal router in this process; camera WebSockets are bridged through an in-memory pipe.

use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::sync::Arc;
use std::time::Duration;

use libcfd::{
    Body, EdgeConnector, EdgeOptions, HttpOrigin, HttpResponder, NamedTunnel, Origin, Response, Stream, StreamOrigin,
    Transport, Tunnel, WebSocketConnection, WebSocketResponder, websocket_accept,
};
use tokio_util::compat::TokioAsyncReadCompatExt;

use crate::app::App;
use crate::http::{self, Reply};
use crate::log;

const MAX_BODY: u64 = 64 * 1024;

/// Prefer ChaCha20-Poly1305 on CPUs without AES instructions (MIPS, 32-bit ARM): it is several
/// times faster there. x86_64 and aarch64 keep AES-GCM first.
pub fn install_crypto() {
    // Deprecated only because ring lacks post-quantum key exchange; libcfd is built on ring anyway,
    // and aws-lc (which has it) does not build for MIPS.
    #[allow(deprecated)]
    let mut provider = rustls::crypto::ring::default_provider();
    if !has_aes_instructions() {
        use rustls::CipherSuite::*;
        provider.cipher_suites.sort_by_key(|s| {
            !matches!(
                s.suite(),
                TLS13_CHACHA20_POLY1305_SHA256
                    | TLS_ECDHE_ECDSA_WITH_CHACHA20_POLY1305_SHA256
                    | TLS_ECDHE_RSA_WITH_CHACHA20_POLY1305_SHA256
            )
        });
    }
    let _ = provider.install_default();
}

/// libcfd retries failed connections on its own and only reports why through `tracing`. Forward its
/// warnings to our log (once per distinct message) and show the latest one on the admin page, so a
/// wrong token or a blocked network is visible instead of an endless "connecting".
struct WarnSink;

static SINK_APP: std::sync::OnceLock<Arc<App>> = std::sync::OnceLock::new();

/// Collects the event message plus the edge address, if any (e.g. "... (edge 198.41.192.7:7844)").
#[derive(Default)]
struct MessageVisitor {
    message: String,
    address: String,
}

impl tracing::field::Visit for MessageVisitor {
    fn record_debug(&mut self, field: &tracing::field::Field, value: &dyn std::fmt::Debug) {
        match field.name() {
            "message" => self.message = format!("{value:?}"),
            "address" | "edge" => self.address = format!("{value:?}"),
            _ => {}
        }
    }
}

impl MessageVisitor {
    fn text(&self) -> String {
        if self.address.is_empty() { self.message.clone() } else { format!("{} (edge {})", self.message, self.address) }
    }
}

impl tracing::Subscriber for WarnSink {
    fn enabled(&self, m: &tracing::Metadata<'_>) -> bool {
        *m.level() <= tracing::Level::WARN && m.target().starts_with("libcfd")
    }
    fn new_span(&self, _: &tracing::span::Attributes<'_>) -> tracing::span::Id {
        tracing::span::Id::from_u64(1)
    }
    fn record(&self, _: &tracing::span::Id, _: &tracing::span::Record<'_>) {}
    fn record_follows_from(&self, _: &tracing::span::Id, _: &tracing::span::Id) {}
    fn event(&self, event: &tracing::Event<'_>) {
        let mut v = MessageVisitor::default();
        event.record(&mut v);
        let msg: String = v.text().trim().chars().take(300).collect();
        // Cloudflare does not know this tunnel: wrong token, or the tunnel was deleted.
        let shown = if msg.contains("Failed to get tunnel") || msg.contains("Unauthorized") {
            "rejected".to_string()
        } else {
            msg.clone()
        };
        if should_log(&msg) {
            log!("tunnel: {msg}");
        }
        if let Some(app) = SINK_APP.get() {
            app.update_tunnel(|t| {
                if t.status != "connected" {
                    t.error = shown;
                }
            });
        }
    }
    fn enter(&self, _: &tracing::span::Id) {}
    fn exit(&self, _: &tracing::span::Id) {}
}

/// The same retry error repeats every few seconds: log each distinct message at most every 10 minutes.
fn should_log(msg: &str) -> bool {
    use std::collections::HashMap;
    use std::time::Instant;
    static SEEN: std::sync::Mutex<Option<HashMap<String, Instant>>> = std::sync::Mutex::new(None);
    let mut seen = SEEN.lock().unwrap_or_else(|e| e.into_inner());
    let seen = seen.get_or_insert_with(HashMap::new);
    let now = Instant::now();
    seen.retain(|_, t| now.duration_since(*t) < Duration::from_secs(600));
    // Ignore numbers (retry delays, attempt counts) so the same failure counts as one message.
    let key: String = msg.chars().filter(|c| !c.is_ascii_digit()).collect();
    if seen.contains_key(&key) || seen.len() > 50 {
        return false;
    }
    seen.insert(key, now);
    true
}

/// AES-GCM is only fast with hardware AES. Many low-end x86 CPUs (e.g. Celeron J1800) and all MIPS
/// routers lack it; there ChaCha20 is several times faster (see `camrelay bench`).
fn has_aes_instructions() -> bool {
    #[cfg(target_arch = "x86_64")]
    {
        std::arch::is_x86_feature_detected!("aes") && std::arch::is_x86_feature_detected!("pclmulqdq")
    }
    #[cfg(target_arch = "aarch64")]
    {
        std::arch::is_aarch64_feature_detected!("aes")
    }
    #[cfg(not(any(target_arch = "x86_64", target_arch = "aarch64")))]
    {
        false
    }
}

/// Cipher the tunnel offers first on this machine (shown by `camrelay bench`).
pub fn preferred_cipher() -> &'static str {
    if has_aes_instructions() {
        "AES-128-GCM (CPU has AES instructions)"
    } else {
        "ChaCha20-Poly1305 (no AES instructions)"
    }
}

/// Check a token without connecting.
pub fn token_valid(token: &str) -> bool {
    NamedTunnel::from_token(token.trim()).is_ok()
}

/// Keeps the tunnel up while a token is configured; restarts when the token changes.
pub async fn run(app: Arc<App>) {
    let _ = SINK_APP.set(app.clone());
    let _ = tracing::subscriber::set_global_default(WarnSink);
    #[cfg(feature = "quick-tunnel-test")]
    if std::env::var_os("CAMRELAY_QUICK_TUNNEL").is_some() {
        return run_quick(app).await;
    }
    loop {
        let token = app.store.get().settings.tunnel_token.clone().filter(|t| !t.trim().is_empty());
        let Some(token) = token else {
            app.update_tunnel(|t| *t = crate::app::TunnelState { status: "off", ..Default::default() });
            app.tunnel_changed.notified().await;
            continue;
        };
        let named = match NamedTunnel::from_token(token.trim()) {
            Ok(n) => n,
            Err(e) => {
                log!("tunnel: invalid token: {e}");
                set_error(&app, "bad_token");
                app.tunnel_changed.notified().await;
                continue;
            }
        };
        app.update_tunnel(|t| {
            t.status = "connecting";
            t.error.clear();
        });
        log!("tunnel: connecting to Cloudflare");
        let live = Arc::new(Liveness::default());
        let on_connected = app.clone();
        let on_config = app.clone();
        let (live_connected, live_config) = (live.clone(), live.clone());
        let options = EdgeOptions {
            transport: Transport::H2,
            // IPv4 like cloudflared's default: many home networks and routers have no IPv6 route.
            edge_ip_version: Some("4".into()),
            on_connected: Some(Arc::new(move || {
                live_connected.reset();
                let first = on_connected.tunnel_state().status != "connected";
                on_connected.update_tunnel(|t| {
                    t.status = "connected";
                    t.error.clear();
                });
                if first {
                    log!("tunnel: connected");
                }
            })),
            on_remote_configuration: Some(Arc::new(move |c: libcfd::RemoteConfiguration| {
                live_config.heard();
                // Cloudflare re-sends the configuration every few seconds: log only changes.
                if on_config.tunnel_state().hostnames != c.hostnames {
                    log!("tunnel: public hostnames {:?}", c.hostnames);
                }
                on_config.update_tunnel(|t| t.hostnames = c.hostnames);
            })),
            ..Default::default()
        };
        let origin = Origin::http(CamOrigin { app: app.clone() }).with_websocket(CamOrigin { app: app.clone() });
        let stop = app.clone();
        let shutdown = async move { stop.tunnel_changed.notified().await };
        let connector = EdgeConnector::new(options);
        let result = tokio::select! {
            r = connector.run(Tunnel::named(named), origin, shutdown) => r,
            _ = stuck(&app) => {
                // libcfd doubles its retry delay without a cap: after a long outage (firewall,
                // no Internet) the next attempt can be hours away. Start over with a fresh counter.
                log!("tunnel: not connected for {} s, starting over", STUCK_AFTER.as_secs());
                continue;
            }
            _ = silent(&app, &live) => {
                // The connection died without a FIN/RST (modem or ISP dropped the NAT entry, WAN
                // address changed). Only the edge sends on an idle tunnel, so the socket here stays
                // "established" forever while Cloudflare answers 1033. Drop it and dial again.
                log!("tunnel: nothing from Cloudflare for {} s, reconnecting", SILENT_AFTER.as_secs());
                continue;
            }
        };
        match result {
            Ok(()) => log!("tunnel: restarting with new settings"),
            Err(e) => {
                // Permanent error (e.g. the tunnel was deleted in the dashboard): retry slowly.
                log!("tunnel: stopped: {e}");
                set_error(&app, &e.to_string());
                tokio::select! {
                    _ = app.tunnel_changed.notified() => {}
                    _ = tokio::time::sleep(Duration::from_secs(60)) => {}
                }
            }
        }
    }
}

/// Development: temporary trycloudflare.com tunnel, no account needed.
#[cfg(feature = "quick-tunnel-test")]
async fn run_quick(app: Arc<App>) {
    let tunnel = match libcfd::create_quick_tunnel(&libcfd::QuickTunnelOptions::default()).await {
        Ok(t) => t,
        Err(e) => return log!("quick tunnel: {e}"),
    };
    log!("quick tunnel: https://{}", tunnel.hostname);
    app.update_tunnel(|t| {
        t.status = "connected";
        t.hostnames = vec![tunnel.hostname.clone()];
    });
    let options = EdgeOptions { transport: Transport::H2, edge_ip_version: Some("4".into()), ..Default::default() };
    let origin = Origin::http(CamOrigin { app: app.clone() }).with_websocket(CamOrigin { app: app.clone() });
    if let Err(e) = EdgeConnector::new(options).run(Tunnel::quick(tunnel), origin, std::future::pending()).await {
        log!("quick tunnel stopped: {e}");
    }
}

const STUCK_AFTER: Duration = Duration::from_secs(90);

/// Resolves once the tunnel has been not-connected for `STUCK_AFTER` in a row.
async fn stuck(app: &App) {
    let mut down_since = tokio::time::Instant::now();
    loop {
        tokio::time::sleep(Duration::from_secs(10)).await;
        if app.tunnel_state().status == "connected" {
            down_since = tokio::time::Instant::now();
        } else if down_since.elapsed() >= STUCK_AFTER {
            return;
        }
    }
}

/// How long a connected tunnel may go without a configuration push before it counts as dead.
/// Cloudflare re-sends the configuration every 10 s on a healthy connection.
const SILENT_AFTER: Duration = Duration::from_secs(45);

/// Tracks the edge's periodic configuration pushes on the current connection. libcfd answers the
/// edge's HTTP/2 PINGs itself but never sends its own and sets no TCP keepalive, so these pushes
/// are the only sign of life the server can see.
#[derive(Default)]
struct Liveness {
    inner: std::sync::Mutex<(Option<tokio::time::Instant>, u32)>,
}

impl Liveness {
    /// A new edge connection registered: forget the previous one's pushes.
    fn reset(&self) {
        *self.inner.lock().unwrap_or_else(|e| e.into_inner()) = (Some(tokio::time::Instant::now()), 0);
    }

    fn heard(&self) {
        let mut g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        *g = (Some(tokio::time::Instant::now()), g.1.saturating_add(1));
    }

    /// True once pushes have been arriving on this connection and then stopped for `after`.
    /// Needs two pushes first, so a tunnel whose edge never re-sends is never torn down.
    fn is_silent(&self, after: Duration) -> bool {
        let (last, count) = *self.inner.lock().unwrap_or_else(|e| e.into_inner());
        count >= 2 && last.is_some_and(|t| t.elapsed() >= after)
    }
}

/// Resolves once a connected tunnel has heard nothing from Cloudflare for `SILENT_AFTER`.
async fn silent(app: &App, live: &Liveness) {
    loop {
        tokio::time::sleep(Duration::from_secs(5)).await;
        if app.tunnel_state().status == "connected" && live.is_silent(SILENT_AFTER) {
            return;
        }
    }
}

fn set_error(app: &App, error: &str) {
    let error =
        if error.contains("Failed to get tunnel") || error.contains("Unauthorized") { "rejected" } else { error };
    app.update_tunnel(|t| {
        t.status = "error";
        t.error = error.chars().take(200).collect();
        t.hostnames.clear();
    });
}

#[derive(Clone)]
struct CamOrigin {
    app: Arc<App>,
}

/// Translate a tunnel request into the server's own request type.
fn to_request(r: &libcfd::Request, body: Vec<u8>) -> http::Request {
    let headers: Vec<(String, String)> = r
        .headers
        .iter()
        .map(|(k, v)| (k.as_str().to_ascii_lowercase(), String::from_utf8_lossy(v.as_bytes()).into_owned()))
        .collect();
    // Cloudflare reports the visitor; without it, treat the request as coming from "somewhere on
    // the Internet" (never local, so the first-admin setup page stays closed).
    let ip = headers
        .iter()
        .find(|(k, _)| k == "cf-connecting-ip")
        .and_then(|(_, v)| v.trim().parse::<IpAddr>().ok())
        .unwrap_or(IpAddr::V4(Ipv4Addr::UNSPECIFIED));
    http::Request {
        method: r.method.as_str().to_string(),
        path: r.uri.path().to_string(),
        headers,
        body,
        peer: SocketAddr::new(ip, 0),
        tunnel: true,
    }
}

fn to_response(r: http::Response) -> Response {
    let mut headers = libcfd_headers();
    for (k, v) in &r.headers {
        if let (Ok(k), Ok(v)) = (::http::HeaderName::try_from(k.as_str()), ::http::HeaderValue::try_from(v.as_str())) {
            headers.append(k, v);
        }
    }
    let status = ::http::StatusCode::from_u16(r.status).unwrap_or(::http::StatusCode::INTERNAL_SERVER_ERROR);
    Response::new(status, headers, Body::from_bytes(r.body))
}

fn libcfd_headers() -> ::http::HeaderMap {
    let mut h = ::http::HeaderMap::new();
    h.insert("x-content-type-options", ::http::HeaderValue::from_static("nosniff"));
    h.insert("referrer-policy", ::http::HeaderValue::from_static("same-origin"));
    h
}

impl HttpOrigin for CamOrigin {
    fn handle(&self, mut request: libcfd::Request, respond: HttpResponder) {
        let app = self.app.clone();
        tokio::spawn(async move {
            if request.body.size_hint().is_some_and(|n| n > MAX_BODY) {
                return respond.send(to_response(http::Response::error(413, "too_large")));
            }
            let body = match tokio::time::timeout(Duration::from_secs(15), request.body.collect()).await {
                Ok(Ok(b)) if b.len() as u64 <= MAX_BODY => b,
                Ok(Ok(_)) => return respond.send(to_response(http::Response::error(413, "too_large"))),
                _ => return respond.fail("request body"),
            };
            let req = to_request(&request, body);
            let resp = match crate::api::route(&app, &req).await {
                Reply::Http(r) => r,
                Reply::Stream(hub, viewer) => {
                    hub.remove_viewer(&viewer);
                    viewer.close();
                    http::Response::error(400, "websocket_required")
                }
                Reply::StreamStatus(_) => http::Response::error(400, "websocket_required"),
            };
            respond.send(to_response(resp));
        });
    }
}

impl StreamOrigin<WebSocketResponder> for CamOrigin {
    fn connect(&self, request: libcfd::Request, respond: WebSocketResponder) {
        let app = self.app.clone();
        tokio::spawn(async move {
            let key = request.headers.get("sec-websocket-key").and_then(|v| v.to_str().ok()).unwrap_or("").to_string();
            let req = to_request(&request, Vec::new());
            let reply = crate::api::route(&app, &req).await;
            if let Reply::Http(r) = &reply {
                return respond.fail(format!("status {}", r.status));
            }
            let mut headers = ::http::HeaderMap::new();
            if let Ok(v) = ::http::HeaderValue::try_from(websocket_accept(&key)) {
                headers.insert("sec-websocket-accept", v);
            }
            // The camera stream runs over an in-memory pipe; libcfd carries the other end to Cloudflare.
            let (ours, theirs) = tokio::io::duplex(64 * 1024);
            respond.upgrade(WebSocketConnection {
                response: Response::new(::http::StatusCode::SWITCHING_PROTOCOLS, headers, Body::empty()),
                origin: Stream::from_io(theirs.compat()),
            });
            match reply {
                Reply::Stream(hub, viewer) => {
                    let (rd, wr) = tokio::io::split(ours);
                    http::ws_session(rd, wr, &viewer).await;
                    hub.remove_viewer(&viewer);
                    viewer.close();
                }
                Reply::StreamStatus(status) => {
                    let mut ours = ours;
                    http::ws_status_only(&mut ours, status).await;
                }
                Reply::Http(_) => {}
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn req(headers: &[(&'static str, &str)]) -> libcfd::Request {
        let mut h = ::http::HeaderMap::new();
        for (k, v) in headers {
            h.insert(::http::HeaderName::from_static(k), ::http::HeaderValue::from_str(v).unwrap());
        }
        libcfd::Request::new(::http::Method::GET, "/api/me".parse().unwrap(), h, Body::empty())
    }

    #[test]
    fn tunnel_requests_are_never_local() {
        let none: [IpAddr; 0] = [];
        let r = to_request(&req(&[("cf-connecting-ip", "203.0.113.5")]), vec![]);
        assert_eq!(r.client_ip(&none), "203.0.113.5".parse::<IpAddr>().unwrap());
        assert!(r.is_https(&none));
        // No visitor address: 0.0.0.0, which is not a private/loopback address.
        let r = to_request(&req(&[]), vec![]);
        assert_eq!(r.client_ip(&none), IpAddr::V4(Ipv4Addr::UNSPECIFIED));
        assert_eq!(r.path, "/api/me");
    }

    #[test]
    fn liveness_needs_pushes_before_it_can_go_silent() {
        let live = Liveness::default();
        assert!(!live.is_silent(Duration::ZERO), "nothing heard yet");
        live.reset();
        live.heard();
        assert!(!live.is_silent(Duration::ZERO), "one push is not a rhythm");
        live.heard();
        assert!(live.is_silent(Duration::ZERO));
        assert!(!live.is_silent(Duration::from_secs(3600)));
        live.reset();
        assert!(!live.is_silent(Duration::ZERO), "a new connection starts over");
    }

    #[test]
    fn token_check() {
        assert!(!token_valid("not-a-token"));
    }
}
