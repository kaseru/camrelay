mod api;
mod app;
mod auth;
mod fmp4;
mod h265;
mod http;
mod hub;
mod live;
mod record;
mod rtsp;
#[cfg(any(target_arch = "mips", test))]
mod softaes;
mod store;
mod tunnel;
mod update;
mod util;
mod video;
mod web;

use std::net::{IpAddr, SocketAddr};
use std::path::{Path, PathBuf};

const VERSION: &str = env!("CARGO_PKG_VERSION");

const HELP: &str = "camrelay - relay Dahua NVR cameras to phone browsers

USAGE:
  camrelay [serve] [OPTIONS]
  camrelay record <URL> [--secs N] [--out FILE] [--user U] [--pass P]
  camrelay bench        measure encryption speed (how much a Cloudflare Tunnel can carry here)
  camrelay self-update [--config FILE]
                        install the latest release and restart the service (run as root;
                        install.sh sets this up so the admin page can trigger it)
  camrelay --version

SERVE OPTIONS:
  --listen ADDR         address to listen on (default 127.0.0.1:8080)
  --config FILE         config file (default /etc/camrelay/config.json)
  --trust-proxy IPS     comma-separated reverse proxy IPs whose X-Forwarded-* headers are trusted
                        (127.0.0.1 and ::1 are always trusted: a proxy or tunnel on this machine)
  --max-streams N       cameras streaming at once (overrides the admin setting)

RECORD:
  URL is rtsp://host[:554]/path (direct RTSP) or http://host[:80]/path (RTSP over HTTP),
  e.g. http://192.168.1.10/cam/realmonitor?channel=1&subtype=1
  Writes N seconds (default 30) of fragmented MP4 to FILE (default out.mp4).
";

fn arch() -> &'static str {
    std::env::consts::ARCH
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let result = match args.first().map(String::as_str) {
        Some("--version" | "-V" | "version") => {
            println!("camrelay {VERSION} ({}-{})", arch(), std::env::consts::OS);
            Ok(())
        }
        Some("--help" | "-h" | "help") => {
            print!("{HELP}");
            Ok(())
        }
        Some("record") => cmd_record(&args[1..]),
        Some("bench") => {
            bench();
            Ok(())
        }
        Some("serve") => cmd_serve(&args[1..]),
        Some("self-update") => cmd_self_update(&args[1..]),
        _ => cmd_serve(&args),
    };
    if let Err(e) = result {
        eprintln!("error: {e}");
        std::process::exit(1);
    }
}

fn runtime() -> Result<tokio::runtime::Runtime, String> {
    // One thread: plenty for this workload and the smallest footprint on routers.
    // Argon2 runs on the blocking pool, capped to one thread.
    tokio::runtime::Builder::new_current_thread()
        .enable_io()
        .enable_time()
        .max_blocking_threads(1)
        .thread_stack_size(256 * 1024)
        .build()
        .map_err(|e| e.to_string())
}

/// Parse `--name value` pairs; returns positional arguments.
fn parse_flags(args: &[String], known: &[&str], mut set: impl FnMut(&str, String)) -> Result<Vec<String>, String> {
    let mut pos = Vec::new();
    let mut it = args.iter();
    while let Some(a) = it.next() {
        if let Some(name) = a.strip_prefix("--") {
            let (name, val) = match name.split_once('=') {
                Some((n, v)) => (n.to_string(), v.to_string()),
                None => (name.to_string(), it.next().ok_or(format!("--{name} needs a value"))?.clone()),
            };
            if !known.contains(&name.as_str()) {
                return Err(format!("unknown option --{name}\n\n{HELP}"));
            }
            set(&name, val);
        } else {
            pos.push(a.clone());
        }
    }
    Ok(pos)
}

fn cmd_record(args: &[String]) -> Result<(), String> {
    let (mut secs, mut out, mut user, mut pass) = (30u64, "out.mp4".to_string(), None, None);
    let mut bad = None;
    let pos = parse_flags(args, &["secs", "out", "user", "pass"], |k, v| match k {
        "secs" => match v.parse() {
            Ok(n) => secs = n,
            Err(_) => bad = Some(format!("bad --secs {v}")),
        },
        "out" => out = v,
        "user" => user = Some(v),
        _ => pass = Some(v),
    })?;
    if let Some(b) = bad {
        return Err(b);
    }
    let url = pos.first().ok_or("record needs a URL")?;
    let mut src = rtsp::Source::parse(url).ok_or("URL must start with rtsp:// or http://")?;
    if let Some(u) = user {
        src.user = u;
    }
    if let Some(p) = pass {
        src.pass = p;
    }
    runtime()?.block_on(record::run(src, secs, &out))
}

fn cmd_serve(args: &[String]) -> Result<(), String> {
    let mut listen = "127.0.0.1:8080".to_string();
    let mut config = PathBuf::from("/etc/camrelay/config.json");
    // A proxy or tunnel (cloudflared, Caddy, nginx) on this machine connects from loopback. Only local
    // programs can use that address, so its X-Forwarded-For / CF-Connecting-IP headers are trusted.
    let mut trusted: Vec<IpAddr> = vec![IpAddr::from([127, 0, 0, 1]), IpAddr::from(std::net::Ipv6Addr::LOCALHOST)];
    let mut max_streams = None;
    let mut bad = None;
    let pos = parse_flags(args, &["listen", "config", "trust-proxy", "max-streams"], |k, v| match k {
        "listen" => listen = v,
        "config" => config = PathBuf::from(v),
        "trust-proxy" => {
            for ip in v.split(',').map(str::trim).filter(|s| !s.is_empty()) {
                match ip.parse() {
                    Ok(ip) => trusted.push(ip),
                    Err(_) => bad = Some(format!("bad proxy IP {ip}")),
                }
            }
        }
        _ => match v.parse::<u32>() {
            Ok(n) if n > 0 => max_streams = Some(n),
            _ => bad = Some(format!("bad --max-streams {v}")),
        },
    })?;
    if let Some(b) = bad {
        return Err(b);
    }
    if let Some(p) = pos.first() {
        return Err(format!("unexpected argument {p}\n\n{HELP}"));
    }
    let addr: SocketAddr = listen.parse().map_err(|_| format!("bad --listen address {listen}"))?;
    let store = store::Store::open(&config)?;
    let config_dir = config.parent().map(Path::to_path_buf).unwrap_or_default();
    let config_dir = config_dir.canonicalize().unwrap_or(config_dir);
    let app = app::App::new(
        store,
        app::Opts { trusted_proxies: trusted, max_streams_override: max_streams, config_dir },
    );

    tunnel::install_crypto();
    runtime()?.block_on(async move {
        let listener = tokio::net::TcpListener::bind(addr).await.map_err(|e| format!("listen {addr}: {e}"))?;
        log!("camrelay {VERSION} ({}) listening on http://{addr}, config {}", arch(), config.display());
        if app.store.get().users.is_empty() {
            log!("no accounts yet: open the page from the local network to create the first admin");
        }
        tokio::spawn(app::monitor(app.clone()));
        tokio::spawn(tunnel::run(app.clone()));
        tokio::spawn(update::run(app.clone()));
        let exit = app.clone();
        tokio::select! {
            _ = http::serve(listener, app) => {}
            _ = exit.exit.notified() => log!("exiting to start the new version"),
            _ = shutdown_signal() => log!("shutting down"),
        }
        Ok(())
    })
}

fn cmd_self_update(args: &[String]) -> Result<(), String> {
    let mut config = PathBuf::from("/etc/camrelay/config.json");
    let pos = parse_flags(args, &["config"], |_, v| config = PathBuf::from(v))?;
    if let Some(p) = pos.first() {
        return Err(format!("unexpected argument {p}\n\n{HELP}"));
    }
    update::self_update(config.parent().unwrap_or(Path::new(".")))
}

async fn shutdown_signal() {
    #[cfg(unix)]
    {
        use tokio::signal::unix::{SignalKind, signal};
        let mut term = signal(SignalKind::terminate()).expect("signal handler");
        let mut int = signal(SignalKind::interrupt()).expect("signal handler");
        tokio::select! {
            _ = term.recv() => {}
            _ = int.recv() => {}
        }
    }
    #[cfg(not(unix))]
    std::future::pending::<()>().await;
}

/// Encryption throughput of this CPU. Everything sent through a Cloudflare Tunnel is encrypted once
/// per viewer, so this is the ceiling for video leaving this machine that way.
fn bench() {
    use ring::aead::{AES_128_GCM, Aad, LessSafeKey, Nonce, UnboundKey};
    println!("camrelay {VERSION} ({}): AES-128-GCM speed, 16 KB records", arch());
    println!("  the Cloudflare edge only accepts AES-GCM; the tunnel uses {}", tunnel::tunnel_cipher());
    let ring_key = LessSafeKey::new(UnboundKey::new(&AES_128_GCM, &[7; 16]).expect("key"));
    #[cfg_attr(not(target_arch = "mips"), allow(unused_mut))]
    let mut impls: Vec<(&str, Box<dyn Fn(&mut [u8], [u8; 12])>)> = vec![(
        "ring",
        Box::new(move |b, n| {
            let _ = ring_key.seal_in_place_separate_tag(Nonce::assume_unique_for_key(n), Aad::empty(), b);
        }),
    )];
    #[cfg(target_arch = "mips")]
    {
        let gcm = softaes::Gcm::new(&[7; 16]);
        impls.push((
            "OpenSSL (MIPS)",
            Box::new(move |b, n| {
                let _ = gcm.seal(&n, &[], b);
            }),
        ));
    }
    let mut buf = vec![0u8; 16 * 1024];
    for (name, seal) in impls {
        let start = std::time::Instant::now();
        let mut n: u64 = 0;
        while start.elapsed() < std::time::Duration::from_secs(2) {
            let mut nonce = [0u8; 12];
            nonce[4..].copy_from_slice(&n.to_be_bytes());
            n += 1;
            seal(&mut buf, nonce);
        }
        let mbps = (n * buf.len() as u64) as f64 * 8.0 / start.elapsed().as_secs_f64() / 1e6;
        println!("  {name:<16} {mbps:8.1} Mbit/s  (~{:.0} sub streams at 0.5 Mbit/s)", mbps / 0.5);
    }
}
