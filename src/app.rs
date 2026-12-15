//! Shared server state.

use std::collections::HashMap;
use std::net::IpAddr;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde::Serialize;

use crate::auth::Auth;
use crate::hub::Streams;
use crate::store::Store;
use crate::util::unix_now;

pub struct Opts {
    pub trusted_proxies: Vec<IpAddr>,
    pub max_streams_override: Option<u32>,
    /// Directory of the config file (the update helper's request/result files live there).
    pub config_dir: std::path::PathBuf,
}

#[derive(Serialize, Clone)]
pub struct NvrState {
    /// "unknown", "online", "auth", "unreachable"
    pub state: &'static str,
    pub detail: String,
    pub at: u64,
}

pub struct App {
    pub store: Store,
    pub streams: Streams,
    pub auth: Auth,
    pub opts: Opts,
    pub started: Instant,
    nvr_states: Mutex<HashMap<u32, NvrState>>,
    /// Codecs found at runtime (e.g. an H.265 channel), not written to flash.
    cam_codecs: Mutex<HashMap<u32, String>>,
    pub tunnel: Mutex<TunnelState>,
    /// Wakes the tunnel task when the token changes.
    pub tunnel_changed: tokio::sync::Notify,
    pub update: Mutex<crate::update::UpdateState>,
    pub started_unix: u64,
    /// Ends `serve` (after an update replaced the binary; the service manager restarts it).
    pub exit: tokio::sync::Notify,
}

#[derive(Serialize, Clone, Default)]
pub struct TunnelState {
    /// "off", "connecting", "connected", "error"
    pub status: &'static str,
    /// Error code for the page ("bad_token", ...) or a message from the edge.
    pub error: String,
    /// Public hostnames routed to this tunnel (from the Cloudflare dashboard).
    pub hostnames: Vec<String>,
}

/// Key that signs session cookies: created once and kept in the config file so a restart
/// does not sign everyone out. If it cannot be saved, a key for this run only is used.
fn session_key(store: &Store) -> Vec<u8> {
    if let Some(k) = crate::util::b64_decode(&store.get().session_key).filter(|k| k.len() >= 32) {
        return k;
    }
    let k: [u8; 32] = crate::util::random_bytes();
    if let Err(e) = store.update(|cfg| {
        cfg.session_key = crate::util::b64_encode(&k);
        Ok(())
    }) {
        crate::log!("session key not saved, sign-ins end at restart: {e}");
    }
    k.to_vec()
}

pub fn default_max_streams() -> u32 {
    if cfg!(any(target_arch = "mips", target_arch = "mips64")) { 4 } else { 16 }
}

impl App {
    pub fn new(store: Store, opts: Opts) -> Arc<App> {
        let auth = Auth::new(&session_key(&store));
        Arc::new(App {
            store,
            streams: Streams::default(),
            auth,
            opts,
            started: Instant::now(),
            nvr_states: Mutex::new(HashMap::new()),
            cam_codecs: Mutex::new(HashMap::new()),
            tunnel: Mutex::new(TunnelState { status: "off", ..Default::default() }),
            tunnel_changed: tokio::sync::Notify::new(),
            update: Mutex::new(crate::update::UpdateState { state: "idle", ..Default::default() }),
            started_unix: unix_now(),
            exit: tokio::sync::Notify::new(),
        })
    }

    pub fn max_streams(&self) -> usize {
        self.opts
            .max_streams_override
            .or(self.store.get().settings.max_streams)
            .unwrap_or_else(default_max_streams)
            .max(1) as usize
    }

    pub fn nvr_state(&self, id: u32) -> NvrState {
        self.nvr_states.lock().unwrap_or_else(|e| e.into_inner()).get(&id).cloned().unwrap_or(NvrState {
            state: "unknown",
            detail: String::new(),
            at: 0,
        })
    }

    pub fn set_nvr_state(&self, id: u32, state: &'static str, detail: &str) {
        self.nvr_states
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(id, NvrState { state, detail: detail.to_string(), at: unix_now() });
    }

    pub fn clear_nvr_state(&self, id: u32) {
        self.nvr_states.lock().unwrap_or_else(|e| e.into_inner()).remove(&id);
    }

    pub fn nvr_auth_failed(&self, id: u32) -> bool {
        self.nvr_state(id).state == "auth"
    }

    pub fn set_camera_codec(&self, cam: u32, codec: &str) {
        self.cam_codecs.lock().unwrap_or_else(|e| e.into_inner()).insert(cam, codec.to_string());
    }

    pub fn tunnel_state(&self) -> TunnelState {
        self.tunnel.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }

    pub fn update_tunnel(&self, f: impl FnOnce(&mut TunnelState)) {
        f(&mut self.tunnel.lock().unwrap_or_else(|e| e.into_inner()));
    }

    pub fn camera_codec(&self, cam: u32) -> Option<String> {
        self.cam_codecs.lock().unwrap_or_else(|e| e.into_inner()).get(&cam).cloned()
    }
}

/// Background chores: TCP reachability check per NVR (never logs in, so it cannot lock the
/// NVR account) and expiry of sessions / lockouts.
pub async fn monitor(app: Arc<App>) {
    loop {
        let nvrs: Vec<(u32, String, u16)> = {
            let cfg = app.store.get();
            cfg.nvrs.iter().filter(|n| n.enabled).map(|n| (n.id, n.host.clone(), n.port)).collect()
        };
        for (id, host, port) in nvrs {
            let app = app.clone();
            // One task per NVR: a hanging NVR never delays another.
            tokio::spawn(async move {
                let ok = crate::rtsp::reachable(&host, port).await;
                let cur = app.nvr_state(id).state;
                if cur == "auth" {
                    return; // keep until an admin changes the credentials
                }
                let streaming = app.streams.snapshot().iter().any(|h| h.nvr_id == id && h.status() == "live");
                if !ok {
                    app.set_nvr_state(id, "unreachable", "");
                } else if cur != "online" || streaming {
                    app.set_nvr_state(id, "online", "");
                }
            });
        }
        app.auth.purge();
        tokio::time::sleep(Duration::from_secs(30)).await;
    }
}
