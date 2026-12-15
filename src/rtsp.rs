//! Minimal RTSP client: direct RTSP over TCP (interleaved) or RTSP tunnelled over HTTP
//! (QuickTime style: a GET connection carries server->client data, a POST connection carries
//! base64-encoded requests). Digest and Basic authentication.

use std::fmt;
use std::time::{Duration, Instant};

use tokio::io::{AsyncRead, AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::net::tcp::{OwnedReadHalf, OwnedWriteHalf};
use tokio::time::timeout;

use crate::util::{b64_decode, b64_encode, random_hex};

const CONNECT_TIMEOUT: Duration = Duration::from_secs(5);
const READ_TIMEOUT: Duration = Duration::from_secs(10);
const READ_CHUNK: usize = 16 * 1024;
const USER_AGENT: &str = concat!("camrelay/", env!("CARGO_PKG_VERSION"));

#[derive(Debug)]
pub enum Error {
    /// Wrong user name or password (the device rejected our credentials).
    Auth,
    /// TCP connect failed or timed out.
    Connect(String),
    /// Connection dropped or stalled.
    Io(String),
    /// Unexpected reply.
    Protocol(String),
    /// Non-success status from the device (e.g. 404 for a missing channel).
    Status(u16),
    /// Stream codec we cannot relay without transcoding (e.g. H.265).
    Codec(String),
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        match self {
            Error::Auth => write!(f, "wrong user name or password"),
            Error::Connect(e) => write!(f, "cannot connect: {e}"),
            Error::Io(e) => write!(f, "connection lost: {e}"),
            Error::Protocol(e) => write!(f, "protocol error: {e}"),
            Error::Status(s) => write!(f, "device replied status {s}"),
            Error::Codec(c) => write!(f, "unsupported codec {c}"),
        }
    }
}

impl From<std::io::Error> for Error {
    fn from(e: std::io::Error) -> Self {
        Error::Io(e.to_string())
    }
}

pub type Result<T> = std::result::Result<T, Error>;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    /// RTSP over TCP, usually port 554.
    Rtsp,
    /// RTSP tunnelled over HTTP, usually port 80.
    Http,
}

#[derive(Clone, Debug)]
pub struct Source {
    pub mode: Mode,
    pub host: String,
    pub port: u16,
    /// Path and query, e.g. `/cam/realmonitor?channel=1&subtype=1`.
    pub path: String,
    pub user: String,
    pub pass: String,
}

impl Source {
    /// Parse `rtsp://user:pass@host:port/path` or `http://...` (tunnelled).
    pub fn parse(url: &str) -> Option<Source> {
        let (mode, rest, default_port) = if let Some(r) = url.strip_prefix("rtsp://") {
            (Mode::Rtsp, r, 554)
        } else {
            let r = url.strip_prefix("http://")?;
            (Mode::Http, r, 80)
        };
        let (authority, path) = match rest.find('/') {
            Some(i) => (&rest[..i], rest[i..].to_string()),
            None => (rest, "/".to_string()),
        };
        let (userinfo, hostport) = match authority.rfind('@') {
            Some(i) => (Some(&authority[..i]), &authority[i + 1..]),
            None => (None, authority),
        };
        let (user, pass) = match userinfo {
            Some(u) => match u.split_once(':') {
                Some((a, b)) => (crate::util::url_decode(a), crate::util::url_decode(b)),
                None => (crate::util::url_decode(u), String::new()),
            },
            None => (String::new(), String::new()),
        };
        let (host, port) = match hostport.rsplit_once(':') {
            Some((h, p)) if !h.contains(']') || h.ends_with(']') => (h.to_string(), p.parse().ok()?),
            _ => (hostport.to_string(), default_port),
        };
        Some(Source { mode, host, port, path, user, pass })
    }

    /// Dahua stream path.
    pub fn dahua_path(channel: u32, subtype: u32) -> String {
        format!("/cam/realmonitor?channel={channel}&subtype={subtype}")
    }

    fn rtsp_url(&self) -> String {
        format!("rtsp://{}:{}{}", self.host, self.port, self.path)
    }
}

// ---------------------------------------------------------------- authentication

#[derive(Clone, Debug)]
enum Auth {
    Basic,
    Digest { realm: String, nonce: String, opaque: Option<String>, qop: bool, md5_sess: bool, nc: u32 },
}

fn parse_challenges(headers: &[(String, String)]) -> Option<Auth> {
    let mut basic = None;
    for (k, v) in headers {
        if k != "www-authenticate" {
            continue;
        }
        let v = v.trim();
        if v.len() >= 6 && v[..6].eq_ignore_ascii_case("digest") {
            let params = parse_auth_params(&v[6..]);
            let get = |n: &str| params.iter().find(|(k, _)| k.eq_ignore_ascii_case(n)).map(|(_, v)| v.clone());
            let qop = get("qop").is_some_and(|q| q.split(',').any(|x| x.trim() == "auth"));
            let algo = get("algorithm").unwrap_or_default();
            return Some(Auth::Digest {
                realm: get("realm").unwrap_or_default(),
                nonce: get("nonce")?,
                opaque: get("opaque"),
                qop,
                md5_sess: algo.eq_ignore_ascii_case("MD5-sess"),
                nc: 0,
            });
        }
        if v.len() >= 5 && v[..5].eq_ignore_ascii_case("basic") {
            basic = Some(Auth::Basic);
        }
    }
    basic
}

fn parse_auth_params(s: &str) -> Vec<(String, String)> {
    let mut out = Vec::new();
    let b = s.as_bytes();
    let mut i = 0;
    while i < b.len() {
        while i < b.len() && (b[i] == b' ' || b[i] == b',') {
            i += 1;
        }
        let ks = i;
        while i < b.len() && b[i] != b'=' && b[i] != b',' {
            i += 1;
        }
        let key = s[ks..i].trim().to_string();
        if i >= b.len() || b[i] != b'=' {
            continue;
        }
        i += 1;
        let val;
        if i < b.len() && b[i] == b'"' {
            i += 1;
            let vs = i;
            while i < b.len() && b[i] != b'"' {
                i += 1;
            }
            val = s[vs..i.min(b.len())].to_string();
            i += 1;
        } else {
            let vs = i;
            while i < b.len() && b[i] != b',' {
                i += 1;
            }
            val = s[vs..i].trim().to_string();
        }
        if !key.is_empty() {
            out.push((key, val));
        }
    }
    out
}

fn md5_hex(s: &str) -> String {
    format!("{:x}", md5::compute(s.as_bytes()))
}

impl Auth {
    fn header(&mut self, user: &str, pass: &str, method: &str, uri: &str) -> String {
        match self {
            Auth::Basic => format!("Basic {}", b64_encode(format!("{user}:{pass}").as_bytes())),
            Auth::Digest { realm, nonce, opaque, qop, md5_sess, nc } => {
                *nc += 1;
                let cnonce = random_hex(8);
                let mut ha1 = md5_hex(&format!("{user}:{realm}:{pass}"));
                if *md5_sess {
                    ha1 = md5_hex(&format!("{ha1}:{nonce}:{cnonce}"));
                }
                let ha2 = md5_hex(&format!("{method}:{uri}"));
                let ncs = format!("{:08x}", nc);
                let response = if *qop {
                    md5_hex(&format!("{ha1}:{nonce}:{ncs}:{cnonce}:auth:{ha2}"))
                } else {
                    md5_hex(&format!("{ha1}:{nonce}:{ha2}"))
                };
                let mut h = format!(
                    "Digest username=\"{user}\", realm=\"{realm}\", nonce=\"{nonce}\", uri=\"{uri}\", response=\"{response}\""
                );
                if *md5_sess {
                    h.push_str(", algorithm=MD5-sess");
                }
                if let Some(o) = opaque {
                    h.push_str(&format!(", opaque=\"{o}\""));
                }
                if *qop {
                    h.push_str(&format!(", qop=auth, nc={ncs}, cnonce=\"{cnonce}\""));
                }
                h
            }
        }
    }
}

// ---------------------------------------------------------------- buffered reader

struct Reader<R> {
    r: R,
    buf: Vec<u8>,
    pos: usize,
}

impl<R: AsyncRead + Unpin> Reader<R> {
    fn new(r: R) -> Self {
        Reader { r, buf: Vec::with_capacity(16 * 1024), pos: 0 }
    }

    fn avail(&self) -> &[u8] {
        &self.buf[self.pos..]
    }

    async fn fill(&mut self) -> Result<()> {
        if self.pos > 0 && (self.pos == self.buf.len() || self.pos > 32 * 1024) {
            self.buf.drain(..self.pos);
            self.pos = 0;
        }
        // Read straight into the buffer (no bounce copy), in big chunks: fewer syscalls when a
        // main stream sends several Mbit/s.
        self.buf.reserve(READ_CHUNK);
        let n = match timeout(READ_TIMEOUT, self.r.read_buf(&mut self.buf)).await {
            Ok(r) => r?,
            Err(_) => return Err(Error::Io("no data for 10 s".into())),
        };
        if n == 0 {
            return Err(Error::Io("closed by device".into()));
        }
        Ok(())
    }

    async fn need(&mut self, n: usize) -> Result<()> {
        while self.avail().len() < n {
            self.fill().await?;
        }
        Ok(())
    }

    async fn line(&mut self) -> Result<String> {
        loop {
            if let Some(i) = self.avail().iter().position(|&b| b == b'\n') {
                let l = String::from_utf8_lossy(&self.avail()[..i]).trim_end_matches('\r').to_string();
                self.pos += i + 1;
                return Ok(l);
            }
            if self.avail().len() > 8192 {
                return Err(Error::Protocol("header line too long".into()));
            }
            self.fill().await?;
        }
    }

    async fn take(&mut self, n: usize) -> Result<Vec<u8>> {
        self.need(n).await?;
        let v = self.avail()[..n].to_vec();
        self.pos += n;
        Ok(v)
    }

    /// Status line + headers (names lower-cased).
    async fn head(&mut self) -> Result<(String, Vec<(String, String)>)> {
        let first = self.line().await?;
        let mut headers = Vec::new();
        loop {
            let l = self.line().await?;
            if l.is_empty() {
                break;
            }
            if let Some((k, v)) = l.split_once(':') {
                headers.push((k.trim().to_ascii_lowercase(), v.trim().to_string()));
            }
            if headers.len() > 100 {
                return Err(Error::Protocol("too many headers".into()));
            }
        }
        Ok((first, headers))
    }
}

pub struct Response {
    pub status: u16,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
}

impl Response {
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers.iter().find(|(k, _)| k == name).map(|(_, v)| v.as_str())
    }
}

enum Msg {
    /// Interleaved packet: channel, and where it sits in the reader buffer (valid until the
    /// next read, so it is used in place instead of copied).
    Data(u8, std::ops::Range<usize>),
    Response(Response),
    Ignored,
}

async fn read_msg<R: AsyncRead + Unpin>(rd: &mut Reader<R>) -> Result<Msg> {
    loop {
        rd.need(1).await?;
        let b = rd.avail()[0];
        if b == b'$' {
            rd.need(4).await?;
            let a = rd.avail();
            let ch = a[1];
            let len = usize::from(u16::from_be_bytes([a[2], a[3]]));
            rd.need(4 + len).await?;
            let start = rd.pos + 4;
            rd.pos += 4 + len;
            return Ok(Msg::Data(ch, start..start + len));
        }
        if !b.is_ascii_alphabetic() {
            rd.pos += 1; // resync on garbage
            continue;
        }
        let (first, headers) = rd.head().await?;
        let len: usize =
            headers.iter().find(|(k, _)| k == "content-length").and_then(|(_, v)| v.parse().ok()).unwrap_or(0);
        if len > 64 * 1024 {
            return Err(Error::Protocol("body too large".into()));
        }
        let body = rd.take(len).await?;
        if let Some(rest) = first.strip_prefix("RTSP/1.0 ") {
            let status = rest.get(..3).and_then(|s| s.parse().ok()).unwrap_or(0);
            return Ok(Msg::Response(Response { status, headers, body }));
        }
        return Ok(Msg::Ignored); // request from the server (ANNOUNCE etc.) — not needed
    }
}

// ---------------------------------------------------------------- SDP

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Codec {
    H264,
    H265,
    Other(String),
}

impl Codec {
    pub fn name(&self) -> String {
        match self {
            Codec::H264 => "h264".into(),
            Codec::H265 => "h265".into(),
            Codec::Other(s) => s.to_ascii_lowercase(),
        }
    }
}

#[derive(Clone, Debug)]
pub struct Describe {
    pub codec: Codec,
    pub control: String,
    pub play_url: String,
    /// H.265 only.
    pub vps: Option<Vec<u8>>,
    pub sps: Option<Vec<u8>>,
    pub pps: Option<Vec<u8>>,
}

impl Describe {
    /// The codecs we can pass through to a browser.
    pub fn kind(&self) -> Option<crate::video::Kind> {
        match self.codec {
            Codec::H264 => Some(crate::video::Kind::H264),
            Codec::H265 => Some(crate::video::Kind::H265),
            Codec::Other(_) => None,
        }
    }

    pub fn dimensions(&self) -> (u32, u32) {
        match (self.kind(), self.sps.as_deref()) {
            (Some(k), Some(sps)) => crate::video::dimensions(k, sps),
            _ => (0, 0),
        }
    }
}

fn resolve(base: &str, control: &str) -> String {
    if control.starts_with("rtsp://") || control.starts_with("rtsps://") {
        control.to_string()
    } else if control == "*" || control.is_empty() {
        base.to_string()
    } else if base.ends_with('/') {
        format!("{base}{control}")
    } else {
        format!("{base}/{control}")
    }
}

pub fn parse_sdp(sdp: &str, base: &str) -> Result<Describe> {
    let mut session_control = None;
    let mut in_video = false;
    let mut seen_media = false;
    let mut video_pt = None;
    let mut codec = None;
    let mut control = None;
    let mut vps = None;
    let mut sps = None;
    let mut pps = None;
    for line in sdp.lines() {
        let line = line.trim();
        if let Some(m) = line.strip_prefix("m=") {
            if in_video {
                break; // only the first video section
            }
            seen_media = true;
            in_video = m.starts_with("video");
            video_pt = m.split_whitespace().nth(3).map(str::to_string);
            continue;
        }
        let Some(attr) = line.strip_prefix("a=") else { continue };
        if !seen_media {
            if let Some(c) = attr.strip_prefix("control:") {
                session_control = Some(c.trim().to_string());
            }
            continue;
        }
        if !in_video {
            continue;
        }
        if let Some(c) = attr.strip_prefix("control:") {
            control = Some(c.trim().to_string());
        } else if let Some(r) = attr.strip_prefix("rtpmap:") {
            let mut it = r.split_whitespace();
            let pt = it.next();
            if pt.is_some() && pt == video_pt.as_deref() {
                let enc = it.next().unwrap_or("").split('/').next().unwrap_or("").to_ascii_uppercase();
                codec = Some(match enc.as_str() {
                    "H264" => Codec::H264,
                    "H265" | "HEVC" => Codec::H265,
                    o => Codec::Other(o.to_string()),
                });
            }
        } else if let Some(f) = attr.strip_prefix("fmtp:") {
            // "96 key=value;key=value"
            let params = f.split_once(' ').map_or(f, |x| x.1);
            for p in params.split(';') {
                let Some((key, v)) = p.trim().split_once('=') else { continue };
                match key.trim() {
                    // H.264: comma-separated SPS and PPS
                    "sprop-parameter-sets" => {
                        for set in v.split(',') {
                            if let Some(nal) = b64_decode(set.trim()) {
                                match nal.first().map(|b| b & 0x1f) {
                                    Some(7) => sps = Some(nal),
                                    Some(8) => pps = Some(nal),
                                    _ => {}
                                }
                            }
                        }
                    }
                    // H.265: one parameter set each
                    "sprop-vps" => vps = b64_decode(v.trim()),
                    "sprop-sps" => sps = b64_decode(v.trim()),
                    "sprop-pps" => pps = b64_decode(v.trim()),
                    _ => {}
                }
            }
        }
    }
    if !seen_media || codec.is_none() && video_pt.is_none() {
        return Err(Error::Protocol("no video track in SDP".into()));
    }
    let codec = codec.unwrap_or(Codec::Other("unknown".into()));
    let play_url = resolve(base, session_control.as_deref().unwrap_or("*"));
    Ok(Describe { codec, control: resolve(base, control.as_deref().unwrap_or("*")), play_url, vps, sps, pps })
}

// ---------------------------------------------------------------- session

enum Writer {
    Direct(OwnedWriteHalf),
    Tunnel(TcpStream),
}

pub struct Session {
    rd: Reader<OwnedReadHalf>,
    wr: Writer,
    /// Write half of the tunnel GET connection; dropping it would half-close the tunnel.
    _get_wr: Option<OwnedWriteHalf>,
    src: Source,
    auth: Option<Auth>,
    cseq: u32,
    session_id: Option<String>,
    keepalive_every: Duration,
    last_keepalive: Instant,
    keepalive_cseq: u32,
    keepalive_method: &'static str,
    play_url: String,
}

async fn connect_tcp(host: &str, port: u16) -> Result<TcpStream> {
    match timeout(CONNECT_TIMEOUT, TcpStream::connect((host, port))).await {
        Ok(Ok(s)) => {
            let _ = s.set_nodelay(true);
            Ok(s)
        }
        Ok(Err(e)) => Err(Error::Connect(e.to_string())),
        Err(_) => Err(Error::Connect("timed out".into())),
    }
}

/// Only checks that the device's port answers (no login, so it never counts as a failed login).
pub async fn reachable(host: &str, port: u16) -> bool {
    connect_tcp(host, port).await.is_ok()
}

impl Session {
    pub async fn connect(src: &Source) -> Result<Session> {
        let mut auth = None;
        let (rd, wr, get_wr) = match src.mode {
            Mode::Rtsp => {
                let s = connect_tcp(&src.host, src.port).await?;
                let (r, w) = s.into_split();
                (Reader::new(r), Writer::Direct(w), None)
            }
            Mode::Http => {
                let (rd, get_wr, post) = open_tunnel(src, &mut auth).await?;
                (rd, Writer::Tunnel(post), Some(get_wr))
            }
        };
        Ok(Session {
            rd,
            wr,
            _get_wr: get_wr,
            src: src.clone(),
            auth,
            cseq: 0,
            session_id: None,
            keepalive_every: Duration::from_secs(25),
            last_keepalive: Instant::now(),
            keepalive_cseq: 0,
            keepalive_method: "GET_PARAMETER",
            play_url: src.rtsp_url(),
        })
    }

    async fn send(&mut self, method: &str, uri: &str, extra: &str) -> Result<u32> {
        self.cseq += 1;
        let mut req = format!("{method} {uri} RTSP/1.0\r\nCSeq: {}\r\nUser-Agent: {USER_AGENT}\r\n", self.cseq);
        if let Some(a) = self.auth.as_mut() {
            req.push_str(&format!("Authorization: {}\r\n", a.header(&self.src.user, &self.src.pass, method, uri)));
        }
        if let Some(s) = &self.session_id {
            req.push_str(&format!("Session: {s}\r\n"));
        }
        req.push_str(extra);
        req.push_str("\r\n");
        let res = match &mut self.wr {
            Writer::Direct(w) => w.write_all(req.as_bytes()).await,
            Writer::Tunnel(w) => w.write_all(b64_encode(req.as_bytes()).as_bytes()).await,
        };
        res.map_err(|e| Error::Io(e.to_string()))?;
        Ok(self.cseq)
    }

    /// Send a request and wait for its reply. A 401 is answered once with credentials;
    /// a second 401 means the credentials are wrong (we never retry, to avoid locking the account).
    async fn request(&mut self, method: &str, uri: &str, extra: &str) -> Result<Response> {
        let mut tried_auth = false;
        loop {
            let cseq = self.send(method, uri, extra).await?;
            let resp = loop {
                match read_msg(&mut self.rd).await? {
                    Msg::Response(r) => {
                        let rc: u32 = r.header("cseq").and_then(|v| v.parse().ok()).unwrap_or(cseq);
                        if rc == cseq {
                            break r;
                        }
                    }
                    Msg::Data(..) | Msg::Ignored => {}
                }
            };
            if resp.status == 401 {
                // First 401 is the normal challenge (or an expired nonce): answer it once.
                if tried_auth || self.src.user.is_empty() {
                    return Err(Error::Auth);
                }
                self.auth = Some(parse_challenges(&resp.headers).ok_or(Error::Auth)?);
                tried_auth = true;
                continue;
            }
            return Ok(resp);
        }
    }

    pub async fn describe(&mut self) -> Result<Describe> {
        let url = self.src.rtsp_url();
        let r = self.request("DESCRIBE", &url, "Accept: application/sdp\r\n").await?;
        if r.status != 200 {
            return Err(Error::Status(r.status));
        }
        let base = r.header("content-base").or(r.header("content-location")).unwrap_or(&url).to_string();
        parse_sdp(&String::from_utf8_lossy(&r.body), &base)
    }

    /// SETUP the video track (interleaved channels 0-1) and PLAY.
    pub async fn play(&mut self, d: &Describe) -> Result<()> {
        let r = self.request("SETUP", &d.control, "Transport: RTP/AVP/TCP;unicast;interleaved=0-1\r\n").await?;
        if r.status != 200 {
            return Err(Error::Status(r.status));
        }
        let sess = r.header("session").ok_or_else(|| Error::Protocol("SETUP reply without Session".into()))?;
        let mut parts = sess.split(';');
        self.session_id = Some(parts.next().unwrap_or("").trim().to_string());
        let timeout_s =
            parts.find_map(|p| p.trim().strip_prefix("timeout=").and_then(|v| v.parse::<u64>().ok())).unwrap_or(60);
        self.keepalive_every = Duration::from_secs((timeout_s / 2).clamp(5, 60));
        self.play_url = d.play_url.clone();
        let url = self.play_url.clone();
        let r = self.request("PLAY", &url, "Range: npt=0.000-\r\n").await?;
        if r.status != 200 {
            return Err(Error::Status(r.status));
        }
        self.last_keepalive = Instant::now();
        Ok(())
    }

    /// Next RTP packet of the video track. Sends keep-alives as needed.
    pub async fn next_rtp(&mut self) -> Result<&[u8]> {
        loop {
            if self.last_keepalive.elapsed() >= self.keepalive_every {
                self.last_keepalive = Instant::now();
                let url = self.play_url.clone();
                let method = self.keepalive_method;
                self.keepalive_cseq = self.send(method, &url, "").await?;
            }
            match read_msg(&mut self.rd).await? {
                Msg::Data(0, r) => return Ok(&self.rd.buf[r]),
                Msg::Data(..) | Msg::Ignored => {}
                Msg::Response(r) => {
                    let rc: u32 = r.header("cseq").and_then(|v| v.parse().ok()).unwrap_or(0);
                    if rc == self.keepalive_cseq && r.status >= 400 && self.keepalive_method == "GET_PARAMETER" {
                        self.keepalive_method = "OPTIONS";
                    }
                }
            }
        }
    }

    pub async fn teardown(mut self) {
        if self.session_id.is_some() {
            let url = self.play_url.clone();
            let _ = timeout(Duration::from_secs(1), self.send("TEARDOWN", &url, "")).await;
        }
    }
}

/// Open both tunnel connections. The GET reply may demand HTTP auth: answer it once.
async fn open_tunnel(
    src: &Source,
    auth: &mut Option<Auth>,
) -> Result<(Reader<OwnedReadHalf>, OwnedWriteHalf, TcpStream)> {
    let cookie = random_hex(11);
    let mut http_auth: Option<Auth> = None;
    let mut tried = false;
    let (rd, get_wr) = loop {
        let s = connect_tcp(&src.host, src.port).await?;
        let (r, mut w) = s.into_split();
        let mut req = format!(
            "GET {} HTTP/1.0\r\nHost: {}:{}\r\nUser-Agent: {USER_AGENT}\r\nx-sessioncookie: {cookie}\r\nAccept: application/x-rtsp-tunnelled\r\nPragma: no-cache\r\nCache-Control: no-cache\r\n",
            src.path, src.host, src.port
        );
        if let Some(a) = http_auth.as_mut() {
            req.push_str(&format!("Authorization: {}\r\n", a.header(&src.user, &src.pass, "GET", &src.path)));
        }
        req.push_str("\r\n");
        w.write_all(req.as_bytes()).await?;
        let mut rd = Reader::new(r);
        let (status_line, headers) = rd.head().await?;
        let status: u16 = status_line.split_whitespace().nth(1).and_then(|s| s.parse().ok()).unwrap_or(0);
        match status {
            200 => break (rd, w),
            401 if !tried && !src.user.is_empty() => {
                http_auth = parse_challenges(&headers);
                if http_auth.is_none() {
                    return Err(Error::Auth);
                }
                tried = true;
            }
            401 => return Err(Error::Auth),
            0 => return Err(Error::Protocol(format!("not an HTTP reply: {status_line}"))),
            s => return Err(Error::Status(s)),
        }
    };
    let mut post = connect_tcp(&src.host, src.port).await?;
    let mut req = format!(
        "POST {} HTTP/1.0\r\nHost: {}:{}\r\nUser-Agent: {USER_AGENT}\r\nx-sessioncookie: {cookie}\r\nContent-Type: application/x-rtsp-tunnelled\r\nPragma: no-cache\r\nCache-Control: no-cache\r\nContent-Length: 32767\r\nExpires: Sun, 9 Jan 1972 00:00:00 GMT\r\n",
        src.path, src.host, src.port
    );
    if let Some(a) = http_auth.as_mut() {
        req.push_str(&format!("Authorization: {}\r\n", a.header(&src.user, &src.pass, "POST", &src.path)));
    }
    req.push_str("\r\n");
    post.write_all(req.as_bytes()).await?;
    // The same credentials usually work for RTSP inside the tunnel.
    *auth = None;
    Ok((rd, get_wr, post))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_url() {
        let s = Source::parse("http://admin:p%40ss@192.168.1.10/cam/realmonitor?channel=1&subtype=1").unwrap();
        assert_eq!(s.mode, Mode::Http);
        assert_eq!(s.port, 80);
        assert_eq!(s.pass, "p@ss");
        assert_eq!(s.path, "/cam/realmonitor?channel=1&subtype=1");
        let s = Source::parse("rtsp://10.0.0.2:8554/live").unwrap();
        assert_eq!((s.host.as_str(), s.port), ("10.0.0.2", 8554));
    }

    #[test]
    fn digest_rfc2617_example() {
        let mut a = Auth::Digest {
            realm: "testrealm@host.com".into(),
            nonce: "dcd98b7102dd2f0e8b11d0f600bfb0c093".into(),
            opaque: None,
            qop: false,
            md5_sess: false,
            nc: 0,
        };
        let h = a.header("Mufasa", "Circle Of Life", "GET", "/dir/index.html");
        // Without qop: response = MD5(HA1:nonce:HA2)
        assert!(h.contains("response=\"670fd8c2df070c60b045671b8b24ff02\""), "{h}");
    }

    #[test]
    fn dahua_sdp() {
        let sdp = "v=0\r\no=- 2251938202 2251938202 IN IP4 0.0.0.0\r\ns=Media Server\r\nc=IN IP4 0.0.0.0\r\nt=0 0\r\na=control:*\r\na=range:npt=now-\r\nm=video 0 RTP/AVP 96\r\na=control:trackID=0\r\na=framerate:15.000000\r\na=rtpmap:96 H264/90000\r\na=fmtp:96 packetization-mode=1;profile-level-id=4D001E;sprop-parameter-sets=Z00AHpWoKA9k,aO48gA==\r\nm=audio 0 RTP/AVP 8\r\na=control:trackID=1\r\na=rtpmap:8 PCMA/8000\r\n";
        let base = "rtsp://10.0.0.5:554/cam/realmonitor?channel=1&subtype=1/";
        let d = parse_sdp(sdp, base).unwrap();
        assert_eq!(d.codec, Codec::H264);
        assert_eq!(d.control, format!("{base}trackID=0"));
        assert_eq!(d.play_url, base);
        assert_eq!(d.sps.as_ref().unwrap()[0] & 0x1f, 7);
        assert_eq!(d.pps.as_ref().unwrap()[0] & 0x1f, 8);
    }

    #[test]
    fn h265_sdp() {
        let sdp = "v=0\r\nm=video 0 RTP/AVP 98\r\na=control:trackID=0\r\na=rtpmap:98 H265/90000\r\na=fmtp:98 profile-id=1;sprop-vps=QAEMAf//AWAAAAMAkAAAAwAAAwBdlZgJ;sprop-sps=QgEBAWAAAAMAkAAAAwAAAwBdoAUCAWllmaSTK8BaggIA;sprop-pps=RAHBcrRiQA==\r\n";
        let d = parse_sdp(sdp, "rtsp://x/").unwrap();
        assert_eq!(d.codec, Codec::H265);
        assert_eq!((d.vps.unwrap()[0] >> 1) & 0x3f, 32);
        assert_eq!((d.sps.unwrap()[0] >> 1) & 0x3f, 33);
        assert_eq!((d.pps.unwrap()[0] >> 1) & 0x3f, 34);
    }

    #[test]
    fn auth_params() {
        let p = parse_auth_params(r#" realm="Login to 4L0", nonce="abc,def", stale=FALSE"#);
        assert_eq!(p[0], ("realm".into(), "Login to 4L0".into()));
        assert_eq!(p[1], ("nonce".into(), "abc,def".into()));
        assert_eq!(p[2], ("stale".into(), "FALSE".into()));
    }
}
