//! Fake Dahua NVR for local testing. Loops an Annex-B H.264 file as a live stream over
//! direct RTSP and RTSP-over-HTTP (QuickTime tunnel), with digest auth.
//!
//!   ffmpeg -f lavfi -i testsrc=size=320x240:rate=15 -t 10 -pix_fmt yuv420p \
//!          -c:v libx264 -profile:v baseline -g 30 -bsf:v h264_mp4toannexb -f h264 test.h264
//!   cargo run --example fakenvr -- test.h264 [--rtsp 8554] [--http 8080] [--user admin] [--pass admin]
//!          [--http-auth] [--fps 15] [--hevc test.h265]
//!
//! Channels 1 and 2 serve the H.264 file; channel 3 serves the H.265 file (if given).

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use tokio::io::{AsyncRead, AsyncReadExt, AsyncWriteExt};
use tokio::net::tcp::OwnedWriteHalf;
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::Mutex as AMutex;

type Writer = Arc<AMutex<OwnedWriteHalf>>;

/// A looped Annex-B file.
struct Clip {
    hevc: bool,
    aus: Vec<Vec<Vec<u8>>>, // access units -> NALs
    /// H.264: [sps, pps]; H.265: [vps, sps, pps]
    params: Vec<Vec<u8>>,
}

struct Cfg {
    h264: Clip,
    h265: Option<Clip>,
    user: String,
    pass: String,
    fps: u32,
    http_auth: bool,
    tunnels: Mutex<HashMap<String, Writer>>,
    nonce: String,
}

fn b64(data: &[u8]) -> String {
    const T: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut o = String::new();
    for c in data.chunks(3) {
        let n =
            (u32::from(c[0]) << 16) | (u32::from(*c.get(1).unwrap_or(&0)) << 8) | u32::from(*c.get(2).unwrap_or(&0));
        o.push(T[(n >> 18) as usize & 63] as char);
        o.push(T[(n >> 12) as usize & 63] as char);
        o.push(if c.len() > 1 { T[(n >> 6) as usize & 63] as char } else { '=' });
        o.push(if c.len() > 2 { T[n as usize & 63] as char } else { '=' });
    }
    o
}

fn unb64(s: &str) -> Vec<u8> {
    let mut out = Vec::new();
    let (mut acc, mut bits) = (0u32, 0);
    for c in s.bytes() {
        let v = match c {
            b'A'..=b'Z' => c - b'A',
            b'a'..=b'z' => c - b'a' + 26,
            b'0'..=b'9' => c - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            _ => continue,
        };
        acc = (acc << 6) | u32::from(v);
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((acc >> bits) as u8);
        }
    }
    out
}

fn split_annexb(d: &[u8]) -> Vec<Vec<u8>> {
    let mut starts = Vec::new();
    let mut i = 0;
    while i + 3 <= d.len() {
        if d[i] == 0 && d[i + 1] == 0 && d[i + 2] == 1 {
            starts.push(i + 3);
            i += 3;
        } else {
            i += 1;
        }
    }
    let mut nals = Vec::new();
    for (k, &s) in starts.iter().enumerate() {
        let mut e = if k + 1 < starts.len() { starts[k + 1] - 3 } else { d.len() };
        while e > s && d[e - 1] == 0 {
            e -= 1;
        }
        nals.push(d[s..e].to_vec());
    }
    nals
}

fn md5h(s: &str) -> String {
    format!("{:x}", md5::compute(s.as_bytes()))
}

fn check_auth(cfg: &Cfg, headers: &HashMap<String, String>, method: &str) -> bool {
    let Some(a) = headers.get("authorization") else { return false };
    let get = |k: &str| {
        let pat = format!("{k}=\"");
        a.find(&pat).map(|i| {
            let r = &a[i + pat.len()..];
            r[..r.find('"').unwrap_or(r.len())].to_string()
        })
    };
    let (Some(user), Some(uri), Some(resp)) = (get("username"), get("uri"), get("response")) else { return false };
    let ha1 = md5h(&format!("{user}:Login to fake:{}", cfg.pass));
    let ha2 = md5h(&format!("{method}:{uri}"));
    let ok = user == cfg.user && resp == md5h(&format!("{ha1}:{}:{ha2}", cfg.nonce));
    if !ok {
        eprintln!("fakenvr: FAILED LOGIN for {user}");
    }
    ok
}

async fn read_head<R: AsyncRead + Unpin>(r: &mut R, buf: &mut Vec<u8>) -> Option<(String, HashMap<String, String>)> {
    loop {
        if let Some(i) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
            let head = String::from_utf8_lossy(&buf[..i]).to_string();
            buf.drain(..i + 4);
            let mut lines = head.lines();
            let first = lines.next()?.to_string();
            let h = lines
                .filter_map(|l| l.split_once(':'))
                .map(|(k, v)| (k.trim().to_ascii_lowercase(), v.trim().to_string()))
                .collect();
            return Some((first, h));
        }
        let mut t = [0u8; 4096];
        let n = r.read(&mut t).await.ok()?;
        if n == 0 {
            return None;
        }
        buf.extend_from_slice(&t[..n]);
    }
}

/// Handle one RTSP request; returns the reply text and whether to start streaming.
/// Returns the reply and, for PLAY, whether to stream the H.265 clip.
fn rtsp_reply(cfg: &Cfg, first: &str, h: &HashMap<String, String>) -> (String, Option<bool>) {
    let mut it = first.split_whitespace();
    let method = it.next().unwrap_or("");
    let uri = it.next().unwrap_or("");
    let cseq = h.get("cseq").cloned().unwrap_or_default();
    if !cfg.http_auth && method != "OPTIONS" && !check_auth(cfg, h, method) {
        return (
            format!(
                "RTSP/1.0 401 Unauthorized\r\nCSeq: {cseq}\r\nWWW-Authenticate: Digest realm=\"Login to fake\", nonce=\"{}\"\r\n\r\n",
                cfg.nonce
            ),
            None,
        );
    }
    let base = uri.trim_end_matches('/').to_string();
    match method {
        "DESCRIBE" => {
            let hevc = uri.contains("channel=3") && cfg.h265.is_some();
            if !uri.contains("channel=1") && !uri.contains("channel=2") && !hevc {
                return (format!("RTSP/1.0 404 Not Found\r\nCSeq: {cseq}\r\n\r\n"), None);
            }
            let head = "v=0\r\no=- 1 1 IN IP4 0.0.0.0\r\ns=Media Server\r\nt=0 0\r\na=control:*\r\n";
            let audio = "m=audio 0 RTP/AVP 8\r\na=control:trackID=1\r\na=rtpmap:8 PCMA/8000\r\n";
            let video = match &cfg.h265 {
                Some(c) if hevc => format!(
                    "m=video 0 RTP/AVP 98\r\na=control:trackID=0\r\na=rtpmap:98 H265/90000\r\na=fmtp:98 sprop-vps={};sprop-sps={};sprop-pps={}\r\n",
                    b64(&c.params[0]),
                    b64(&c.params[1]),
                    b64(&c.params[2])
                ),
                _ => format!(
                    "m=video 0 RTP/AVP 96\r\na=control:trackID=0\r\na=rtpmap:96 H264/90000\r\na=fmtp:96 packetization-mode=1;sprop-parameter-sets={},{}\r\n",
                    b64(&cfg.h264.params[0]),
                    b64(&cfg.h264.params[1])
                ),
            };
            let sdp = format!("{head}{video}{audio}");
            (
                format!(
                    "RTSP/1.0 200 OK\r\nCSeq: {cseq}\r\nContent-Base: {base}/\r\nContent-Type: application/sdp\r\nContent-Length: {}\r\n\r\n{sdp}",
                    sdp.len()
                ),
                None,
            )
        }
        "SETUP" => (
            format!(
                "RTSP/1.0 200 OK\r\nCSeq: {cseq}\r\nSession: 4242;timeout=60\r\nTransport: RTP/AVP/TCP;unicast;interleaved=0-1\r\n\r\n"
            ),
            None,
        ),
        "PLAY" => (
            format!("RTSP/1.0 200 OK\r\nCSeq: {cseq}\r\nSession: 4242\r\n\r\n"),
            Some(uri.contains("channel=3") && cfg.h265.is_some()),
        ),
        _ => (
            format!(
                "RTSP/1.0 200 OK\r\nCSeq: {cseq}\r\nPublic: OPTIONS, DESCRIBE, SETUP, PLAY, TEARDOWN, GET_PARAMETER\r\n\r\n"
            ),
            None,
        ),
    }
}

async fn stream(cfg: Arc<Cfg>, w: Writer, hevc: bool) {
    let clip = if hevc { cfg.h265.as_ref().expect("h265 clip") } else { &cfg.h264 };
    let mut seq: u16 = 0;
    let mut ts: u32 = 0x1234_5678;
    let step = 90_000 / cfg.fps;
    let mut tick = tokio::time::interval(Duration::from_millis(1000 / u64::from(cfg.fps)));
    loop {
        for au in &clip.aus {
            tick.tick().await;
            let mut out = Vec::new();
            for (ni, nal) in au.iter().enumerate() {
                let last_nal = ni + 1 == au.len();
                let mut pkts: Vec<Vec<u8>> = Vec::new();
                if nal.len() <= 1400 {
                    pkts.push(nal.clone());
                } else {
                    // FU-A (H.264, 1-byte NAL header) or FU (H.265, 2-byte header)
                    let hlen = if clip.hevc { 2 } else { 1 };
                    let chunks: Vec<&[u8]> = nal[hlen..].chunks(1400).collect();
                    for (ci, c) in chunks.iter().enumerate() {
                        let mut flags = 0;
                        if ci == 0 {
                            flags |= 0x80;
                        }
                        if ci + 1 == chunks.len() {
                            flags |= 0x40;
                        }
                        let mut p = if clip.hevc {
                            let t = (nal[0] >> 1) & 0x3f;
                            vec![(nal[0] & 0x81) | (49 << 1), nal[1], flags | t]
                        } else {
                            vec![(nal[0] & 0xe0) | 28, flags | (nal[0] & 0x1f)]
                        };
                        p.extend_from_slice(c);
                        pkts.push(p);
                    }
                }
                let np = pkts.len();
                for (pi, p) in pkts.into_iter().enumerate() {
                    let marker = last_nal && pi + 1 == np;
                    let mut rtp = vec![0x80, 96 | if marker { 0x80 } else { 0 }];
                    rtp.extend_from_slice(&seq.to_be_bytes());
                    rtp.extend_from_slice(&ts.to_be_bytes());
                    rtp.extend_from_slice(&[0xde, 0xad, 0xbe, 0xef]);
                    rtp.extend_from_slice(&p);
                    seq = seq.wrapping_add(1);
                    out.push(b'$');
                    out.push(0);
                    out.extend_from_slice(&(rtp.len() as u16).to_be_bytes());
                    out.extend_from_slice(&rtp);
                }
            }
            ts = ts.wrapping_add(step);
            if w.lock().await.write_all(&out).await.is_err() {
                return;
            }
        }
    }
}

async fn rtsp_conn(cfg: Arc<Cfg>, sock: TcpStream) {
    let (mut r, w) = sock.into_split();
    let w: Writer = Arc::new(AMutex::new(w));
    let mut buf = Vec::new();
    let mut streaming: Option<tokio::task::JoinHandle<()>> = None;
    while let Some((first, h)) = read_head(&mut r, &mut buf).await {
        let (reply, play) = rtsp_reply(&cfg, &first, &h);
        if w.lock().await.write_all(reply.as_bytes()).await.is_err() {
            break;
        }
        if let (Some(hevc), None) = (play, &streaming) {
            streaming = Some(tokio::spawn(stream(cfg.clone(), w.clone(), hevc)));
        }
        if first.starts_with("TEARDOWN") {
            break;
        }
    }
    if let Some(s) = streaming {
        s.abort();
    }
    eprintln!("fakenvr: rtsp client gone");
}

async fn http_conn(cfg: Arc<Cfg>, sock: TcpStream) {
    let (mut r, w) = sock.into_split();
    let mut buf = Vec::new();
    let Some((first, h)) = read_head(&mut r, &mut buf).await else { return };
    let method = first.split_whitespace().next().unwrap_or("").to_string();
    let cookie = h.get("x-sessioncookie").cloned().unwrap_or_default();
    let w: Writer = Arc::new(AMutex::new(w));
    if cfg.http_auth && !check_auth(&cfg, &h, &method) {
        let reply = format!(
            "HTTP/1.1 401 Unauthorized\r\nWWW-Authenticate: Digest realm=\"Login to fake\", nonce=\"{}\"\r\nContent-Length: 0\r\n\r\n",
            cfg.nonce
        );
        let _ = w.lock().await.write_all(reply.as_bytes()).await;
        return;
    }
    if method == "GET" {
        let _ = w
            .lock()
            .await
            .write_all(
                b"HTTP/1.0 200 OK\r\nContent-Type: application/x-rtsp-tunnelled\r\nCache-Control: no-store\r\n\r\n",
            )
            .await;
        cfg.tunnels.lock().unwrap().insert(cookie.clone(), w);
        // Keep the GET connection open until the client closes it.
        let mut t = [0u8; 64];
        while matches!(r.read(&mut t).await, Ok(n) if n > 0) {}
        cfg.tunnels.lock().unwrap().remove(&cookie);
        eprintln!("fakenvr: tunnel closed");
        return;
    }
    // POST: base64 RTSP requests
    let Some(out) = cfg.tunnels.lock().unwrap().get(&cookie).cloned() else {
        eprintln!("fakenvr: POST for unknown tunnel");
        return;
    };
    let mut text = String::new();
    let mut streaming: Option<tokio::task::JoinHandle<()>> = None;
    let mut decoded: Vec<u8> = unb64(&String::from_utf8_lossy(&buf));
    let mut pending_b64 = String::new();
    loop {
        text.push_str(&String::from_utf8_lossy(&std::mem::take(&mut decoded)));
        while let Some(i) = text.find("\r\n\r\n") {
            let head = text[..i].to_string();
            text.drain(..i + 4);
            let mut lines = head.lines();
            let first = lines.next().unwrap_or("").to_string();
            let h: HashMap<String, String> = lines
                .filter_map(|l| l.split_once(':'))
                .map(|(k, v)| (k.trim().to_ascii_lowercase(), v.trim().to_string()))
                .collect();
            let (reply, play) = rtsp_reply(&cfg, &first, &h);
            if out.lock().await.write_all(reply.as_bytes()).await.is_err() {
                return;
            }
            if let (Some(hevc), None) = (play, &streaming) {
                streaming = Some(tokio::spawn(stream(cfg.clone(), out.clone(), hevc)));
            }
        }
        let mut t = [0u8; 4096];
        let n = match r.read(&mut t).await {
            Ok(n) if n > 0 => n,
            _ => break,
        };
        pending_b64.push_str(&String::from_utf8_lossy(&t[..n]));
        // decode whole quads only
        let whole = pending_b64.len() / 4 * 4;
        let chunk: String = pending_b64.drain(..whole).collect();
        decoded = unb64(&chunk);
    }
    if let Some(s) = streaming {
        s.abort();
    }
}

fn load_clip(path: &str, hevc: bool) -> Clip {
    let data = std::fs::read(path).unwrap_or_else(|e| panic!("read {path}: {e}"));
    let nal_type = |n: &[u8]| if hevc { (n[0] >> 1) & 0x3f } else { n[0] & 0x1f };
    let param_types: &[u8] = if hevc { &[32, 33, 34] } else { &[7, 8] };
    let mut params = vec![Vec::new(); param_types.len()];
    let mut aus = Vec::new();
    let mut cur = Vec::new();
    for n in split_annexb(&data) {
        let t = nal_type(&n);
        if let Some(i) = param_types.iter().position(|&p| p == t) {
            params[i] = n.clone();
        }
        let vcl = if hevc { t < 32 } else { t == 1 || t == 5 };
        cur.push(n);
        if vcl {
            aus.push(std::mem::take(&mut cur));
        }
    }
    Clip { hevc, aus, params }
}

#[tokio::main(flavor = "current_thread")]
async fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let file = args.first().expect("usage: fakenvr FILE.h264 [options]");
    let opt = |name: &str, def: &str| -> String {
        args.iter().position(|a| a == name).and_then(|i| args.get(i + 1)).cloned().unwrap_or(def.to_string())
    };
    let h264 = load_clip(file, false);
    let h265 = args.iter().position(|a| a == "--hevc").and_then(|i| args.get(i + 1)).map(|f| load_clip(f, true));
    let cfg = Arc::new(Cfg {
        h264,
        h265,
        user: opt("--user", "admin"),
        pass: opt("--pass", "admin"),
        fps: opt("--fps", "15").parse().unwrap(),
        http_auth: args.iter().any(|a| a == "--http-auth"),
        tunnels: Mutex::new(HashMap::new()),
        nonce: format!("{:x}", md5::compute(format!("{:?}", std::time::SystemTime::now()))),
    });
    eprintln!(
        "fakenvr: {} H.264 access units, {} H.265",
        cfg.h264.aus.len(),
        cfg.h265.as_ref().map_or(0, |c| c.aus.len())
    );
    let rtsp = TcpListener::bind(("127.0.0.1", opt("--rtsp", "8554").parse::<u16>().unwrap())).await.unwrap();
    let http = TcpListener::bind(("127.0.0.1", opt("--http", "8081").parse::<u16>().unwrap())).await.unwrap();
    let c2 = cfg.clone();
    tokio::spawn(async move {
        loop {
            let (s, _) = http.accept().await.unwrap();
            tokio::spawn(http_conn(c2.clone(), s));
        }
    });
    loop {
        let (s, _) = rtsp.accept().await.unwrap();
        tokio::spawn(rtsp_conn(cfg.clone(), s));
    }
}
