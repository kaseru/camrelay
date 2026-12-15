//! Tiny HTTP/1.1 server with WebSocket upgrade. Just enough for the embedded web app.

use std::net::{IpAddr, SocketAddr};
use std::sync::Arc;
use std::time::Duration;

use bytes::Buf;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::time::timeout;

use crate::app::App;
use crate::hub::{Hub, Msg, Viewer};
use crate::log;
use crate::util::b64_encode;

const MAX_HEAD: usize = 16 * 1024;
const MAX_BODY: usize = 64 * 1024;
const KEEPALIVE: Duration = Duration::from_secs(60);
const WRITE_TIMEOUT: Duration = Duration::from_secs(20);

pub struct Request {
    pub method: String,
    pub path: String,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
    /// For tunnel requests: the visitor's address as reported by Cloudflare (0.0.0.0 if missing).
    pub peer: SocketAddr,
    /// Arrived through the built-in Cloudflare Tunnel: always HTTPS, never "local".
    pub tunnel: bool,
}

impl Request {
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers.iter().find(|(k, _)| k == name).map(|(_, v)| v.as_str())
    }

    pub fn cookie(&self, name: &str) -> Option<String> {
        for (k, v) in &self.headers {
            if k != "cookie" {
                continue;
            }
            for c in v.split(';') {
                if let Some((n, val)) = c.trim().split_once('=')
                    && n == name
                {
                    return Some(val.to_string());
                }
            }
        }
        None
    }

    /// Client address: the peer, or the forwarded address if the peer is a trusted proxy.
    pub fn client_ip(&self, trusted: &[IpAddr]) -> IpAddr {
        let peer = canonical(self.peer.ip());
        if self.tunnel || !trusted.contains(&peer) {
            return peer;
        }
        let fwd = self
            .header("cf-connecting-ip")
            .or(self.header("x-real-ip"))
            .map(str::to_string)
            .or_else(|| self.header("x-forwarded-for").and_then(|v| v.rsplit(',').next()).map(str::to_string));
        fwd.and_then(|s| s.trim().parse().ok()).map(canonical).unwrap_or(peer)
    }

    /// True when the browser reached us over HTTPS (via a trusted proxy).
    pub fn is_https(&self, trusted: &[IpAddr]) -> bool {
        self.tunnel
            || trusted.contains(&canonical(self.peer.ip()))
                && self.header("x-forwarded-proto").is_some_and(|p| p.eq_ignore_ascii_case("https"))
    }
}

fn canonical(ip: IpAddr) -> IpAddr {
    match ip {
        IpAddr::V6(v6) => v6.to_ipv4_mapped().map(IpAddr::V4).unwrap_or(ip),
        v4 => v4,
    }
}

pub struct Response {
    pub status: u16,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
}

impl Response {
    pub fn new(status: u16, ctype: &str, body: impl Into<Vec<u8>>) -> Response {
        Response { status, headers: vec![("Content-Type".into(), ctype.into())], body: body.into() }
    }

    pub fn json(status: u16, v: &serde_json::Value) -> Response {
        Response::new(status, "application/json", v.to_string())
    }

    pub fn error(status: u16, code: &str) -> Response {
        Response::json(status, &serde_json::json!({ "error": code }))
    }

    pub fn with(mut self, k: &str, v: impl Into<String>) -> Response {
        self.headers.push((k.into(), v.into()));
        self
    }
}

pub enum Reply {
    Http(Response),
    /// Upgrade to WebSocket and stream a camera to this viewer.
    Stream(Arc<Hub>, Arc<Viewer>),
    /// Upgrade to WebSocket, send one status (e.g. "busy", "forbidden") and close.
    /// Browsers hide HTTP errors on WebSocket handshakes, so the page gets the reason this way.
    StreamStatus(&'static str),
}

fn reason(status: u16) -> &'static str {
    match status {
        101 => "Switching Protocols",
        200 => "OK",
        204 => "No Content",
        304 => "Not Modified",
        400 => "Bad Request",
        401 => "Unauthorized",
        403 => "Forbidden",
        404 => "Not Found",
        405 => "Method Not Allowed",
        409 => "Conflict",
        413 => "Payload Too Large",
        429 => "Too Many Requests",
        500 => "Internal Server Error",
        503 => "Service Unavailable",
        _ => "",
    }
}

pub async fn serve(listener: TcpListener, app: Arc<App>) {
    loop {
        let (sock, peer) = match listener.accept().await {
            Ok(x) => x,
            Err(e) => {
                log!("accept: {e}");
                tokio::time::sleep(Duration::from_millis(200)).await;
                continue;
            }
        };
        let app = app.clone();
        tokio::spawn(async move {
            let _ = sock.set_nodelay(true);
            conn(sock, peer, app).await;
        });
    }
}

fn find_head_end(b: &[u8]) -> Option<usize> {
    b.windows(4).position(|w| w == b"\r\n\r\n").map(|i| i + 4)
}

async fn conn(mut sock: TcpStream, peer: SocketAddr, app: Arc<App>) {
    let mut buf: Vec<u8> = Vec::with_capacity(4096);
    loop {
        // Read request head.
        let head_end = loop {
            if let Some(e) = find_head_end(&buf) {
                break e;
            }
            if buf.len() > MAX_HEAD {
                return;
            }
            let mut tmp = [0u8; 4096];
            let n = match timeout(KEEPALIVE, sock.read(&mut tmp)).await {
                Ok(Ok(n)) if n > 0 => n,
                _ => return,
            };
            buf.extend_from_slice(&tmp[..n]);
        };
        let head = String::from_utf8_lossy(&buf[..head_end]).into_owned();
        let mut lines = head.split("\r\n");
        let mut first = lines.next().unwrap_or("").split(' ');
        let method = first.next().unwrap_or("").to_string();
        let target = first.next().unwrap_or("/").to_string();
        let version = first.next().unwrap_or("HTTP/1.0").to_string();
        let headers: Vec<(String, String)> = lines
            .filter_map(|l| l.split_once(':'))
            .map(|(k, v)| (k.trim().to_ascii_lowercase(), v.trim().to_string()))
            .collect();
        let len: usize =
            headers.iter().find(|(k, _)| k == "content-length").and_then(|(_, v)| v.parse().ok()).unwrap_or(0);
        if len > MAX_BODY {
            let _ = write_response(&mut sock, Response::error(413, "too_large"), false).await;
            return;
        }
        buf.drain(..head_end);
        while buf.len() < len {
            let mut tmp = [0u8; 4096];
            let n = match timeout(Duration::from_secs(15), sock.read(&mut tmp)).await {
                Ok(Ok(n)) if n > 0 => n,
                _ => return,
            };
            buf.extend_from_slice(&tmp[..n]);
        }
        let body: Vec<u8> = buf.drain(..len).collect();
        let path = target.split('?').next().unwrap_or("/").to_string();
        let req = Request { method, path, headers, body, peer, tunnel: false };
        let keep_alive = match req.header("connection") {
            Some(c) if c.eq_ignore_ascii_case("close") => false,
            Some(c) if c.eq_ignore_ascii_case("keep-alive") => true,
            _ => version == "HTTP/1.1",
        };
        let ws_key = req.header("sec-websocket-key").map(str::to_string);
        match crate::api::route(&app, &req).await {
            Reply::Http(resp) => {
                if write_response(&mut sock, resp, keep_alive).await.is_err() || !keep_alive {
                    return;
                }
            }
            Reply::StreamStatus(status) => {
                let Some(key) = ws_key else {
                    let _ = write_response(&mut sock, Response::error(400, status), false).await;
                    return;
                };
                let (_rd, mut wr) = sock.into_split();
                if wr.write_all(handshake(&key).as_bytes()).await.is_err() {
                    return;
                }
                ws_status_only(&mut wr, status).await;
                return;
            }
            Reply::Stream(hub, viewer) => {
                let Some(key) = ws_key else {
                    hub.remove_viewer(&viewer);
                    let _ = write_response(&mut sock, Response::error(400, "websocket_required"), false).await;
                    return;
                };
                websocket(sock, &key, &viewer).await;
                hub.remove_viewer(&viewer);
                viewer.close();
                return;
            }
        }
    }
}

async fn write_response(sock: &mut TcpStream, r: Response, keep_alive: bool) -> std::io::Result<()> {
    let mut out = format!("HTTP/1.1 {} {}\r\n", r.status, reason(r.status));
    for (k, v) in &r.headers {
        out.push_str(&format!("{k}: {v}\r\n"));
    }
    out.push_str(&format!(
        "Content-Length: {}\r\nConnection: {}\r\nX-Content-Type-Options: nosniff\r\nReferrer-Policy: same-origin\r\n\r\n",
        r.body.len(),
        if keep_alive { "keep-alive" } else { "close" }
    ));
    let mut data = out.into_bytes();
    data.extend_from_slice(&r.body);
    match timeout(WRITE_TIMEOUT, sock.write_all(&data)).await {
        Ok(r) => r,
        Err(_) => Err(std::io::ErrorKind::TimedOut.into()),
    }
}

fn handshake(key: &str) -> String {
    let mut sha = sha1_smol::Sha1::new();
    sha.update(key.as_bytes());
    sha.update(b"258EAFA5-E914-47DA-95CA-C5AB0DC85B11");
    let accept = b64_encode(&sha.digest().bytes());
    format!(
        "HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Accept: {accept}\r\n\r\n"
    )
}

fn ws_frame(out: &mut Vec<u8>, opcode: u8, payload: &[u8]) {
    out.clear();
    ws_frame_append(out, opcode, payload);
}

fn ws_frame_append(out: &mut Vec<u8>, opcode: u8, payload: &[u8]) {
    ws_frame_header(out, opcode, payload.len());
    out.extend_from_slice(payload);
}

fn ws_frame_header(out: &mut Vec<u8>, opcode: u8, n: usize) {
    out.push(0x80 | opcode);
    if n < 126 {
        out.push(n as u8);
    } else if n <= 0xffff {
        out.push(126);
        out.extend_from_slice(&(n as u16).to_be_bytes());
    } else {
        out.push(127);
        out.extend_from_slice(&(n as u64).to_be_bytes());
    }
}

async fn websocket(sock: TcpStream, key: &str, viewer: &Arc<Viewer>) {
    let (rd, mut wr) = sock.into_split();
    if wr.write_all(handshake(key).as_bytes()).await.is_err() {
        return;
    }
    ws_session(rd, wr, viewer).await;
}

/// After the handshake: send one status message and close (used for refusals like "busy").
pub async fn ws_status_only<W: AsyncWrite + Unpin>(wr: &mut W, status: &str) {
    let mut frame = Vec::new();
    ws_frame(&mut frame, 1, format!("{{\"t\":\"status\",\"s\":\"{status}\"}}").as_bytes());
    ws_frame_append(&mut frame, 8, &1000u16.to_be_bytes());
    let _ = timeout(WRITE_TIMEOUT, wr.write_all(&frame)).await;
}

/// After the handshake: stream a camera to the viewer until either side closes.
/// Works on any byte stream (a TCP socket, or a Cloudflare Tunnel stream).
pub async fn ws_session<R, W>(mut rd: R, mut wr: W, viewer: &Arc<Viewer>)
where
    R: AsyncRead + Unpin + Send + 'static,
    W: AsyncWrite + Unpin,
{
    // Reader: we only care about the client closing (or disappearing).
    let v2 = viewer.clone();
    let reader = tokio::spawn(async move {
        let mut buf = [0u8; 1024];
        let mut acc: Vec<u8> = Vec::new();
        loop {
            match rd.read(&mut buf).await {
                Ok(0) | Err(_) => break,
                Ok(n) => {
                    acc.extend_from_slice(&buf[..n]);
                    // Look for a close frame header; ignore everything else (no client data needed).
                    while acc.len() >= 2 {
                        let opcode = acc[0] & 0x0f;
                        let masked = acc[1] & 0x80 != 0;
                        let mut len = usize::from(acc[1] & 0x7f);
                        let mut off = 2;
                        if len == 126 {
                            if acc.len() < 4 {
                                break;
                            }
                            len = usize::from(u16::from_be_bytes([acc[2], acc[3]]));
                            off = 4;
                        } else if len == 127 {
                            v2.close();
                            return; // clients never need to send big frames
                        }
                        if masked {
                            off += 4;
                        }
                        if len > 4096 {
                            v2.close();
                            return;
                        }
                        if acc.len() < off + len {
                            break;
                        }
                        acc.drain(..off + len);
                        if opcode == 8 {
                            v2.close();
                            return;
                        }
                    }
                }
            }
        }
        v2.close();
    });

    // A socket takes the frame header and the video data in one vectored write, so the data is
    // not copied once more per viewer. Other streams (the tunnel) get one contiguous buffer.
    let vectored = wr.is_write_vectored();
    let mut frame = Vec::with_capacity(64 * 1024);
    loop {
        let msg = match timeout(Duration::from_secs(20), viewer.recv()).await {
            Ok(Some(m)) => Some(m),
            Ok(None) => break,
            Err(_) => None, // idle: send a ping so proxies keep the connection open
        };
        let sent = match msg {
            Some(Msg::Data(d)) if vectored => {
                frame.clear();
                ws_frame_header(&mut frame, 2, d.len());
                let mut buf = Buf::chain(&frame[..], &d[..]);
                timeout(WRITE_TIMEOUT, wr.write_all_buf(&mut buf)).await
            }
            msg => {
                match msg {
                    Some(Msg::Text(t)) => ws_frame(&mut frame, 1, t.as_bytes()),
                    Some(Msg::Data(d)) => ws_frame(&mut frame, 2, &d),
                    None => ws_frame(&mut frame, 9, b""),
                }
                timeout(WRITE_TIMEOUT, wr.write_all(&frame)).await
            }
        };
        if !matches!(sent, Ok(Ok(()))) {
            viewer.close();
            break;
        }
        if frame.capacity() > 256 * 1024 {
            frame = Vec::with_capacity(64 * 1024); // give back memory after a big keyframe
        }
    }
    ws_frame(&mut frame, 8, &1000u16.to_be_bytes());
    let _ = timeout(Duration::from_secs(1), wr.write_all(&frame)).await;
    reader.abort();
}

#[cfg(test)]
mod tests {
    use super::*;

    fn req(peer: &str, headers: &[(&str, &str)]) -> Request {
        Request {
            method: "GET".into(),
            path: "/".into(),
            headers: headers.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect(),
            body: vec![],
            peer: peer.parse().unwrap(),
            tunnel: false,
        }
    }

    #[test]
    fn forwarded_ip_only_from_trusted_proxy() {
        let trusted: Vec<IpAddr> = vec!["127.0.0.1".parse().unwrap()];
        let cf = [("cf-connecting-ip", "203.0.113.9"), ("x-forwarded-proto", "https")];
        // cloudflared on this machine
        let r = req("127.0.0.1:5000", &cf);
        assert_eq!(r.client_ip(&trusted), "203.0.113.9".parse::<IpAddr>().unwrap());
        assert!(r.is_https(&trusted));
        // someone on the LAN forging the header
        let r = req("192.168.1.50:5000", &cf);
        assert_eq!(r.client_ip(&trusted), "192.168.1.50".parse::<IpAddr>().unwrap());
        assert!(!r.is_https(&trusted));
        // X-Forwarded-For: last hop wins
        let r = req("127.0.0.1:5000", &[("x-forwarded-for", "1.1.1.1, 198.51.100.7")]);
        assert_eq!(r.client_ip(&trusted), "198.51.100.7".parse::<IpAddr>().unwrap());
    }
}
