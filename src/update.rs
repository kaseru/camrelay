//! Updates from GitHub Releases: find the latest version, download the prebuilt binary for this CPU,
//! check it against the release's SHA256SUMS and that it runs, then swap it in and restart.
//!
//! Who can swap the binary depends on how camrelay was installed (see install.sh):
//! - OpenWrt (procd): the service runs as root, so it updates itself and exits; procd restarts it.
//! - systemd: the service is sandboxed (its own user, read-only system), so it only drops a request
//!   file in its config directory. A root helper unit (camrelay-update.path/.service) sees it and
//!   runs `camrelay self-update`, which downloads and checks everything again itself (it never trusts
//!   a file from the sandboxed service) and restarts the service.
//! - Anything else: the page shows the install command to run once by hand.

use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use serde::Serialize;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

use crate::app::App;
use crate::log;

const REPO: &str = "kaseru/camrelay";
const MAX_BINARY: usize = 16 * 1024 * 1024;
const CHECK_EVERY: Duration = Duration::from_secs(12 * 3600);
/// systemd helper: the service creates this file in its config directory to ask for an update.
pub const REQUEST_FILE: &str = "update-request";
/// systemd helper: result of the last `camrelay self-update`, read back by the service.
pub const RESULT_FILE: &str = "update-result.json";
/// Shown on the page when the update cannot be started from there. Running it once also sets up
/// the helper, so later updates work from the page.
pub const MANUAL_COMMAND: &str =
    "curl -fsSL https://github.com/kaseru/camrelay/releases/latest/download/install.sh | sudo sh";
const SYSTEMD_HELPER: &str = "/etc/systemd/system/camrelay-update.path";

#[derive(Serialize, Clone, Default)]
pub struct UpdateState {
    /// Newest release, e.g. "0.2.15" (None until the first successful check).
    pub latest: Option<String>,
    pub checked_at: u64,
    /// Why the last check failed (empty if it worked).
    pub check_error: String,
    /// "idle", "checking", "downloading", "installing", "restarting", "requested", "error"
    pub state: &'static str,
    /// Why the last update failed.
    pub error: String,
}

/// How this installation can be updated from the page.
pub fn mode(config_dir: &Path) -> &'static str {
    if is_openwrt_service() {
        "self"
    } else if Path::new(SYSTEMD_HELPER).exists() && config_dir == Path::new("/etc/camrelay") {
        "helper"
    } else {
        "manual"
    }
}

fn is_openwrt_service() -> bool {
    Path::new("/etc/openwrt_release").exists()
        && Path::new("/etc/init.d/camrelay").exists()
        && std::fs::read_to_string("/proc/self/status")
            .is_ok_and(|s| s.lines().any(|l| l.starts_with("Uid:") && l.split_whitespace().nth(1) == Some("0")))
}

/// Release asset name for this build.
fn asset() -> &'static str {
    match std::env::consts::ARCH {
        "x86_64" => "camrelay-x86_64",
        "aarch64" => "camrelay-aarch64",
        "arm" => "camrelay-armv7",
        "mips" => "camrelay-mipsel",
        _ => "camrelay-unknown",
    }
}

/// "v0.2.15" / "0.2.15" -> (0, 2, 15)
pub fn parse_version(v: &str) -> Option<(u32, u32, u32)> {
    let mut it = v.trim().trim_start_matches('v').split('.').map(|p| p.parse::<u32>().ok());
    let r = (it.next()??, it.next()??, it.next()??);
    if it.next().is_some() { None } else { Some(r) }
}

pub fn is_newer(latest: &str) -> bool {
    match (parse_version(latest), parse_version(env!("CARGO_PKG_VERSION"))) {
        (Some(l), Some(c)) => l > c,
        _ => false,
    }
}

// ---------------------------------------------------------------- minimal HTTPS client

struct Resp {
    status: u16,
    location: Option<String>,
    body: Vec<u8>,
}

fn tls() -> Arc<rustls::ClientConfig> {
    let roots = rustls::RootCertStore { roots: webpki_roots::TLS_SERVER_ROOTS.to_vec() };
    Arc::new(rustls::ClientConfig::builder().with_root_certificates(roots).with_no_client_auth())
}

/// One GET over HTTPS (HTTP/1.1, Connection: close). Redirects are returned, not followed.
async fn get_once(url: &str, limit: usize) -> Result<Resp, String> {
    let rest = url.strip_prefix("https://").ok_or("only https URLs")?;
    let (host, path) = match rest.find('/') {
        Some(i) => (&rest[..i], &rest[i..]),
        None => (rest, "/"),
    };
    let name = rustls::pki_types::ServerName::try_from(host.to_string()).map_err(|_| format!("bad host {host}"))?;
    let tcp = tokio::time::timeout(Duration::from_secs(15), tokio::net::TcpStream::connect((host, 443)))
        .await
        .map_err(|_| format!("{host}: connection timed out"))?
        .map_err(|e| format!("{host}: {e}"))?;
    let mut s = tokio_rustls::TlsConnector::from(tls()).connect(name, tcp).await.map_err(|e| format!("{host}: {e}"))?;
    let req = format!(
        "GET {path} HTTP/1.1\r\nHost: {host}\r\nUser-Agent: camrelay/{}\r\nAccept: */*\r\nConnection: close\r\n\r\n",
        env!("CARGO_PKG_VERSION")
    );
    s.write_all(req.as_bytes()).await.map_err(|e| e.to_string())?;

    let mut raw = Vec::new();
    let mut buf = vec![0u8; 16 * 1024];
    loop {
        match s.read(&mut buf).await {
            Ok(0) => break,
            Ok(n) => {
                raw.extend_from_slice(&buf[..n]);
                if raw.len() > limit + 64 * 1024 {
                    return Err("download too large".into());
                }
            }
            // Many servers close without TLS close_notify; the length checks below catch truncation.
            Err(e) if e.kind() == std::io::ErrorKind::UnexpectedEof => break,
            Err(e) => return Err(e.to_string()),
        }
    }
    let end = raw.windows(4).position(|w| w == b"\r\n\r\n").ok_or("bad HTTP reply")?;
    let head = String::from_utf8_lossy(&raw[..end]).to_string();
    let mut body = raw.split_off(end + 4);
    let mut lines = head.lines();
    let status: u16 = lines.next().and_then(|l| l.split_whitespace().nth(1)).and_then(|s| s.parse().ok()).ok_or("bad HTTP status")?;
    let mut location = None;
    let mut length = None;
    let mut chunked = false;
    for l in lines {
        if let Some((k, v)) = l.split_once(':') {
            let v = v.trim();
            match k.trim().to_ascii_lowercase().as_str() {
                "location" => location = Some(v.to_string()),
                "content-length" => length = v.parse::<usize>().ok(),
                "transfer-encoding" => chunked = v.eq_ignore_ascii_case("chunked"),
                _ => {}
            }
        }
    }
    if chunked {
        body = dechunk(&body).ok_or("bad chunked reply")?;
    } else if let Some(n) = length {
        if body.len() < n {
            return Err("download cut short".into());
        }
        body.truncate(n);
    }
    Ok(Resp { status, location, body })
}

fn dechunk(mut b: &[u8]) -> Option<Vec<u8>> {
    let mut out = Vec::new();
    loop {
        let i = b.windows(2).position(|w| w == b"\r\n")?;
        let size = usize::from_str_radix(std::str::from_utf8(&b[..i]).ok()?.split(';').next()?.trim(), 16).ok()?;
        b = &b[i + 2..];
        if size == 0 {
            return Some(out);
        }
        out.extend_from_slice(b.get(..size)?);
        b = b.get(size + 2..)?;
    }
}

/// GET following up to 5 redirects; the final reply must be 200.
async fn get(url: &str, limit: usize) -> Result<Vec<u8>, String> {
    let mut url = url.to_string();
    for _ in 0..5 {
        let r = get_once(&url, limit).await?;
        match r.status {
            200 => return Ok(r.body),
            301 | 302 | 303 | 307 | 308 => {
                let loc = r.location.ok_or("redirect without location")?;
                url = if loc.starts_with("https://") {
                    loc
                } else {
                    let host = url["https://".len()..].split('/').next().unwrap_or_default().to_string();
                    format!("https://{host}{loc}")
                };
            }
            s => return Err(format!("{url}: HTTP {s}")),
        }
    }
    Err("too many redirects".into())
}

/// Newest release version ("0.2.15"), from where github.com/<repo>/releases/latest redirects to.
pub async fn latest_version() -> Result<String, String> {
    let r = get_once(&format!("https://github.com/{REPO}/releases/latest"), 256 * 1024).await?;
    let loc = r.location.filter(|_| (300..400).contains(&r.status)).ok_or("no release found")?;
    let tag = loc.rsplit("/tag/").next().filter(|t| *t != loc).ok_or("no release found")?;
    let v = tag.trim_start_matches('v');
    parse_version(v).ok_or_else(|| format!("unexpected release tag {tag}"))?;
    Ok(v.to_string())
}

/// Download `version` for this CPU and check it: SHA256 from the release's SHA256SUMS, and the file
/// runs and reports that version. Returns the binary.
async fn fetch_release(version: &str) -> Result<Vec<u8>, String> {
    let base = format!("https://github.com/{REPO}/releases/download/v{version}");
    let sums = get(&format!("{base}/SHA256SUMS"), 64 * 1024).await?;
    let sums = String::from_utf8_lossy(&sums);
    let want = sums
        .lines()
        .find_map(|l| l.strip_suffix(asset()).and_then(|h| h.trim().strip_suffix(" *").or(Some(h.trim()))))
        .map(|h| h.trim().to_ascii_lowercase())
        .filter(|h| h.len() == 64)
        .ok_or_else(|| format!("{} is not in this release", asset()))?;
    let bin = get(&format!("{base}/{}", asset()), MAX_BINARY).await?;
    let got = crate::util::hex(ring::digest::digest(&ring::digest::SHA256, &bin).as_ref());
    if got != want {
        return Err("checksum mismatch, download corrupted".into());
    }
    Ok(bin)
}

/// Write the new binary next to the running one, check that it runs, then replace atomically.
fn install_binary(bin: &[u8], version: &str) -> Result<PathBuf, String> {
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let exe = exe.canonicalize().unwrap_or(exe);
    let new = exe.with_extension("new");
    let write = || -> std::io::Result<()> {
        use std::os::unix::fs::OpenOptionsExt;
        let mut f = std::fs::OpenOptions::new().write(true).create(true).truncate(true).mode(0o755).open(&new)?;
        f.write_all(bin)?;
        f.sync_all()
    };
    write().map_err(|e| format!("cannot write {}: {e}", new.display()))?;
    let out = std::process::Command::new(&new).arg("--version").output();
    let ok = out.as_ref().is_ok_and(|o| String::from_utf8_lossy(&o.stdout).contains(&format!("camrelay {version} ")));
    if !ok {
        let _ = std::fs::remove_file(&new);
        return Err("the downloaded program does not run on this machine".into());
    }
    std::fs::rename(&new, &exe).map_err(|e| {
        let _ = std::fs::remove_file(&new);
        format!("cannot replace {}: {e}", exe.display())
    })?;
    Ok(exe)
}

// ---------------------------------------------------------------- in the service

fn set(app: &App, f: impl FnOnce(&mut UpdateState)) {
    f(&mut app.update.lock().unwrap_or_else(|e| e.into_inner()));
}

pub fn state(app: &App) -> UpdateState {
    let mut s = app.update.lock().unwrap_or_else(|e| e.into_inner()).clone();
    if s.state == "requested" || s.state == "idle" {
        // systemd helper: a failed run leaves its result here (a successful one restarts us).
        if let Some(r) = read_result(&app.opts.config_dir) {
            if r.0 == "error" && r.2 >= app.started_unix {
                s.state = "error";
                s.error = r.1;
            }
        }
    }
    s
}

/// (state, message, at) from the helper's result file.
fn read_result(dir: &Path) -> Option<(String, String, u64)> {
    let v: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(dir.join(RESULT_FILE)).ok()?).ok()?;
    Some((v["state"].as_str()?.to_string(), v["message"].as_str().unwrap_or("").to_string(), v["at"].as_u64()?))
}

pub async fn check(app: &App) {
    set(app, |s| {
        if s.state == "idle" || s.state == "error" {
            s.state = "checking";
        }
    });
    let r = latest_version().await;
    set(app, |s| {
        s.checked_at = crate::util::unix_now();
        match r {
            Ok(v) => {
                s.latest = Some(v);
                s.check_error.clear();
            }
            Err(e) => s.check_error = e,
        }
        if s.state == "checking" {
            s.state = "idle";
        }
    });
}

/// Background: check shortly after start, then twice a day.
pub async fn run(app: Arc<App>) {
    tokio::time::sleep(Duration::from_secs(30)).await;
    loop {
        check(&app).await;
        tokio::time::sleep(CHECK_EVERY).await;
    }
}

/// Start an update to the latest release. Returns an error code for the page.
pub fn start(app: &Arc<App>) -> Result<(), &'static str> {
    let st = state(app);
    if matches!(st.state, "downloading" | "installing" | "restarting" | "requested") {
        return Err("update_running");
    }
    let Some(latest) = st.latest.filter(|v| is_newer(v)) else {
        return Err("no_update");
    };
    match mode(&app.opts.config_dir) {
        "self" => {
            set(app, |s| {
                s.state = "downloading";
                s.error.clear();
            });
            let app = app.clone();
            tokio::spawn(async move {
                let r = async {
                    let bin = fetch_release(&latest).await?;
                    set(&app, |s| s.state = "installing");
                    let v = latest.clone();
                    tokio::task::spawn_blocking(move || install_binary(&bin, &v)).await.map_err(|e| e.to_string())?
                }
                .await;
                match r {
                    Ok(exe) => {
                        log!("updated {} to {latest}; restarting", exe.display());
                        set(&app, |s| s.state = "restarting");
                        // Let the page see "restarting", then exit; the service manager starts the new binary.
                        tokio::time::sleep(Duration::from_secs(1)).await;
                        app.exit.notify_one();
                    }
                    Err(e) => {
                        log!("update to {latest} failed: {e}");
                        set(&app, |s| {
                            s.state = "error";
                            s.error = e;
                        });
                    }
                }
            });
            Ok(())
        }
        "helper" => {
            let _ = std::fs::remove_file(app.opts.config_dir.join(RESULT_FILE));
            std::fs::write(app.opts.config_dir.join(REQUEST_FILE), format!("{latest}\n")).map_err(|e| {
                log!("cannot request an update: {e}");
                "update_failed"
            })?;
            log!("update to {latest} requested");
            set(app, |s| {
                s.state = "requested";
                s.error.clear();
            });
            Ok(())
        }
        _ => Err("update_manual"),
    }
}

// ---------------------------------------------------------------- `camrelay self-update` (root helper)

/// Run by camrelay-update.service as root when the service asks (systemd installs).
pub fn self_update(dir: &Path) -> Result<(), String> {
    let _ = std::fs::remove_file(dir.join(REQUEST_FILE));
    crate::tunnel::install_crypto();
    let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().map_err(|e| e.to_string())?;
    let r = rt.block_on(async {
        let latest = latest_version().await?;
        if !is_newer(&latest) {
            return Ok((format!("already up to date ({})", env!("CARGO_PKG_VERSION")), None));
        }
        let bin = fetch_release(&latest).await?;
        let exe = install_binary(&bin, &latest)?;
        Ok::<_, String>((format!("updated to {latest}"), Some(exe)))
    });
    let (state, msg) = match &r {
        Ok((m, _)) => ("ok", m.clone()),
        Err(e) => ("error", e.clone()),
    };
    println!("camrelay self-update: {msg}");
    let result = serde_json::json!({ "state": state, "message": msg, "at": crate::util::unix_now() });
    let _ = std::fs::write(dir.join(RESULT_FILE), result.to_string());
    // Restart only the service that runs this very file (as install.sh set it up); a copy run by
    // hand elsewhere (testing, another directory) is just replaced.
    if let Ok((_, Some(exe))) = &r {
        if is_service_binary(exe) {
            let s = std::process::Command::new("systemctl").args(["restart", "camrelay"]).status();
            if !s.is_ok_and(|s| s.success()) {
                return Err("systemctl restart camrelay failed".into());
            }
        } else {
            println!("camrelay self-update: {} is not the camrelay service's program, not restarting anything", exe.display());
        }
    }
    r.map(|_| ())
}

/// The systemd unit written by install.sh starts exactly this file.
fn is_service_binary(exe: &Path) -> bool {
    let unit = std::fs::read_to_string("/etc/systemd/system/camrelay.service").unwrap_or_default();
    unit.lines().any(|l| {
        l.strip_prefix("ExecStart=")
            .and_then(|c| c.split_whitespace().next())
            .is_some_and(|bin| Path::new(bin).canonicalize().is_ok_and(|b| b == exe))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn versions() {
        assert_eq!(parse_version("v0.2.15"), Some((0, 2, 15)));
        assert_eq!(parse_version("1.10.0"), Some((1, 10, 0)));
        assert_eq!(parse_version("0.2"), None);
        assert_eq!(parse_version("0.2.1.4"), None);
        assert!(parse_version("0.10.0") > parse_version("0.9.9"));
        assert!(is_newer("99.0.0"));
        assert!(!is_newer(env!("CARGO_PKG_VERSION")));
        assert!(!is_newer("0.0.1"));
        assert!(!is_newer("junk"));
    }

    #[test]
    fn chunked() {
        assert_eq!(dechunk(b"4\r\nWiki\r\n5;x=1\r\npedia\r\n0\r\n\r\n").unwrap(), b"Wikipedia");
        assert!(dechunk(b"9\r\nshort\r\n").is_none());
    }
}
