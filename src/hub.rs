//! Per-camera "station": one device connection shared by every viewer of that camera.
//! Keeps the latest GOP so a new viewer starts at a keyframe immediately. Each viewer has a
//! bounded queue; a slow viewer skips frames (until the next keyframe) instead of growing RAM.

use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use tokio::sync::Notify;

use crate::app::App;
use crate::fmp4::{Timeline, init_segment};
use crate::live::{Live, Out};
use crate::log;
use crate::rtsp::Error;

pub const VIEWER_BUF: usize = 512 * 1024;
const GOP_CACHE_MAX: usize = 1024 * 1024;
const IDLE_STOP: Duration = Duration::from_secs(30);

pub enum Msg {
    /// JSON text message for the page.
    Text(String),
    /// Shared as built (no copy per viewer or into a new allocation).
    Data(Arc<Vec<u8>>),
}

struct ViewerQ {
    items: VecDeque<Msg>,
    bytes: usize,
    waiting_key: bool,
    closed: bool,
}

pub struct Viewer {
    pub user_id: u32,
    q: Mutex<ViewerQ>,
    notify: Notify,
}

impl Viewer {
    fn new(user_id: u32) -> Arc<Viewer> {
        Arc::new(Viewer {
            user_id,
            q: Mutex::new(ViewerQ { items: VecDeque::new(), bytes: 0, waiting_key: true, closed: false }),
            notify: Notify::new(),
        })
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, ViewerQ> {
        self.q.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn push_text(&self, s: String) {
        self.lock().items.push_back(Msg::Text(s));
        self.notify.notify_one();
    }

    fn push_data(&self, d: Arc<Vec<u8>>) {
        let mut q = self.lock();
        q.bytes += d.len();
        q.items.push_back(Msg::Data(d));
        drop(q);
        self.notify.notify_one();
    }

    fn push_frag(&self, d: &Arc<Vec<u8>>, key: bool) {
        let mut q = self.lock();
        if q.waiting_key {
            if !key {
                return;
            }
            q.waiting_key = false;
        }
        if q.bytes + d.len() > VIEWER_BUF {
            q.waiting_key = true; // dropping a frame breaks the GOP: resume at next keyframe
            return;
        }
        q.bytes += d.len();
        q.items.push_back(Msg::Data(d.clone()));
        drop(q);
        self.notify.notify_one();
    }

    pub fn close(&self) {
        self.lock().closed = true;
        self.notify.notify_one();
    }

    /// Next message; `None` once closed and drained.
    pub async fn recv(&self) -> Option<Msg> {
        loop {
            {
                let mut q = self.lock();
                if let Some(m) = q.items.pop_front() {
                    if let Msg::Data(d) = &m {
                        q.bytes -= d.len();
                    }
                    return Some(m);
                }
                if q.closed {
                    return None;
                }
            }
            self.notify.notified().await;
        }
    }
}

fn status_json(s: &str) -> String {
    format!("{{\"t\":\"status\",\"s\":\"{s}\"}}")
}

struct HubInner {
    codec: Option<String>,
    init: Option<Arc<Vec<u8>>>,
    gop: Vec<Arc<Vec<u8>>>,
    gop_bytes: usize,
    viewers: Vec<Arc<Viewer>>,
    status: &'static str,
    idle_since: Option<Instant>,
    stopped: bool,
}

pub struct Hub {
    pub cam_id: u32,
    pub nvr_id: u32,
    inner: Mutex<HubInner>,
}

impl Hub {
    fn lock(&self) -> std::sync::MutexGuard<'_, HubInner> {
        self.inner.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn add_viewer(&self, v: Arc<Viewer>) {
        let mut h = self.lock();
        v.push_text(status_json(h.status));
        if let (Some(codec), Some(init)) = (&h.codec, &h.init) {
            v.push_text(format!("{{\"t\":\"codec\",\"codec\":\"{codec}\"}}"));
            v.push_data(init.clone());
            for (i, f) in h.gop.iter().enumerate() {
                v.push_frag(f, i == 0);
            }
        }
        h.viewers.push(v);
        h.idle_since = None;
    }

    pub fn remove_viewer(&self, v: &Arc<Viewer>) {
        let mut h = self.lock();
        h.viewers.retain(|x| !Arc::ptr_eq(x, v));
        if h.viewers.is_empty() {
            h.idle_since = Some(Instant::now());
        }
    }

    pub fn viewer_count(&self) -> usize {
        self.lock().viewers.len()
    }

    pub fn status(&self) -> &'static str {
        self.lock().status
    }

    fn set_status(&self, s: &'static str) {
        let mut h = self.lock();
        if h.status == s {
            return;
        }
        h.status = s;
        for v in &h.viewers {
            v.push_text(status_json(s));
        }
    }

    fn set_init(&self, codec: String, init: Vec<u8>) {
        let init = Arc::new(init);
        let mut h = self.lock();
        h.gop.clear();
        h.gop_bytes = 0;
        for v in &h.viewers {
            v.push_text(format!("{{\"t\":\"codec\",\"codec\":\"{codec}\"}}"));
            v.push_data(init.clone());
            v.lock().waiting_key = true;
        }
        h.codec = Some(codec);
        h.init = Some(init);
    }

    fn push_frame(&self, frag: Vec<u8>, key: bool) {
        let frag = Arc::new(frag);
        let mut h = self.lock();
        if key {
            h.gop.clear();
            h.gop_bytes = 0;
        }
        if h.gop_bytes + frag.len() <= GOP_CACHE_MAX && (key || !h.gop.is_empty()) {
            h.gop_bytes += frag.len();
            h.gop.push(frag.clone());
        } else if !key {
            // GOP too long to cache: new viewers wait for the next keyframe.
            h.gop.clear();
            h.gop_bytes = 0;
        }
        for v in &h.viewers {
            v.push_frag(&frag, key);
        }
    }

    /// Close all viewers with a final status.
    fn shutdown(&self, s: &'static str) {
        let mut h = self.lock();
        h.stopped = true;
        h.status = s;
        for v in h.viewers.drain(..) {
            v.push_text(status_json(s));
            v.close();
        }
    }
}

pub enum SubError {
    NotFound,
    Busy,
    /// The NVR rejected our credentials; no retry until an admin fixes them.
    Auth,
    Disabled,
}

#[derive(Default)]
pub struct Streams {
    hubs: Mutex<HashMap<u32, (Arc<Hub>, tokio::task::AbortHandle)>>,
}

impl Streams {
    fn lock(&self) -> std::sync::MutexGuard<'_, HashMap<u32, (Arc<Hub>, tokio::task::AbortHandle)>> {
        self.hubs.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn subscribe(&self, app: &Arc<App>, cam_id: u32, user_id: u32) -> Result<(Arc<Hub>, Arc<Viewer>), SubError> {
        let mut hubs = self.lock();
        let v = Viewer::new(user_id);
        if let Some((hub, _)) = hubs.get(&cam_id) {
            hub.add_viewer(v.clone());
            return Ok((hub.clone(), v));
        }
        let nvr_id = {
            let cfg = app.store.get();
            let cam = cfg.camera(cam_id).ok_or(SubError::NotFound)?;
            let nvr = cfg.nvr(cam.nvr_id).ok_or(SubError::NotFound)?;
            if !nvr.enabled {
                return Err(SubError::Disabled);
            }
            nvr.id
        };
        if app.nvr_auth_failed(nvr_id) {
            return Err(SubError::Auth);
        }
        if hubs.len() >= app.max_streams() {
            return Err(SubError::Busy);
        }
        let hub = Arc::new(Hub {
            cam_id,
            nvr_id,
            inner: Mutex::new(HubInner {
                codec: None,
                init: None,
                gop: Vec::new(),
                gop_bytes: 0,
                viewers: Vec::new(),
                status: "connecting",
                idle_since: None,
                stopped: false,
            }),
        });
        hub.add_viewer(v.clone());
        let task = tokio::spawn(ingest(app.clone(), hub.clone()));
        hubs.insert(cam_id, (hub.clone(), task.abort_handle()));
        Ok((hub, v))
    }

    /// Stop the stream if nobody watched it for 30 s. Returns true if the ingest should end.
    fn reap_if_idle(&self, hub: &Arc<Hub>) -> bool {
        let mut hubs = self.lock();
        {
            let h = hub.lock();
            if h.stopped {
                return true;
            }
            match h.idle_since {
                Some(t) if t.elapsed() >= IDLE_STOP => {}
                _ => return false,
            }
        }
        if hubs.get(&hub.cam_id).is_some_and(|(x, _)| Arc::ptr_eq(x, hub)) {
            hubs.remove(&hub.cam_id);
        }
        hub.shutdown("stopped");
        true
    }

    fn finish(&self, hub: &Arc<Hub>, status: &'static str) {
        let mut hubs = self.lock();
        if hubs.get(&hub.cam_id).is_some_and(|(x, _)| Arc::ptr_eq(x, hub)) {
            hubs.remove(&hub.cam_id);
        }
        hub.shutdown(status);
    }

    /// Stop streams matching a predicate (config changed). Viewers get `status` and reconnect.
    pub fn stop_where(&self, status: &'static str, pred: impl Fn(&Hub) -> bool) {
        let mut hubs = self.lock();
        let ids: Vec<u32> = hubs.iter().filter(|(_, (h, _))| pred(h)).map(|(k, _)| *k).collect();
        for id in ids {
            if let Some((hub, task)) = hubs.remove(&id) {
                task.abort();
                hub.shutdown(status);
            }
        }
    }

    /// Disconnect every live view of a user (deleted, logged out everywhere, permissions changed).
    pub fn kick_user(&self, user_id: u32) {
        for (hub, _) in self.lock().values() {
            let mut h = hub.lock();
            let mut left = Vec::new();
            for v in h.viewers.drain(..) {
                if v.user_id == user_id {
                    v.push_text(status_json("kicked"));
                    v.close();
                } else {
                    left.push(v);
                }
            }
            h.viewers = left;
            if h.viewers.is_empty() && h.idle_since.is_none() {
                h.idle_since = Some(Instant::now());
            }
        }
    }

    pub fn snapshot(&self) -> Vec<Arc<Hub>> {
        self.lock().values().map(|(h, _)| h.clone()).collect()
    }

    pub fn count(&self) -> usize {
        self.lock().len()
    }
}

async fn sleep_or_idle(app: &App, hub: &Arc<Hub>, secs: u64) -> bool {
    for _ in 0..secs {
        tokio::time::sleep(Duration::from_secs(1)).await;
        if app.streams.reap_if_idle(hub) {
            return true;
        }
    }
    false
}

async fn ingest(app: Arc<App>, hub: Arc<Hub>) {
    let mut backoff = 1u64;
    let mut timeline = Timeline::new();
    let mut have_init = false;
    loop {
        let src = {
            let cfg = app.store.get();
            let Some(cam) = cfg.camera(hub.cam_id) else {
                drop(cfg);
                return app.streams.finish(&hub, "gone");
            };
            match cfg.nvr(cam.nvr_id) {
                Some(n) if n.enabled => n.source(cam.channel, cam.subtype),
                Some(_) => {
                    drop(cfg);
                    return app.streams.finish(&hub, "disabled");
                }
                None => {
                    drop(cfg);
                    return app.streams.finish(&hub, "gone");
                }
            }
        };
        if app.nvr_auth_failed(hub.nvr_id) {
            return app.streams.finish(&hub, "auth");
        }
        let err = match Live::open(&src).await {
            Ok(mut live) => {
                backoff = 1;
                app.set_nvr_state(hub.nvr_id, "online", "");
                timeline.reset_source();
                hub.set_status("live");

                let err = loop {
                    match live.next().await {
                        Ok(Out::Init(p)) => {
                            if let Some((seg, key)) = timeline.flush() {
                                hub.push_frame(seg, key);
                            }
                            hub.set_init(p.codec_string(), init_segment(&p));
                            have_init = true;
                        }
                        Ok(Out::Frame(f)) => {
                            if !have_init {
                                continue;
                            }
                            if let Some((seg, key)) = timeline.push(f.rtp_ts, f.key, f.data) {
                                hub.push_frame(seg, key);
                            }
                        }
                        Err(e) => break e,
                    }
                    // Cheap idle check (a lock per frame). Bind first: reap_if_idle takes the hub lock.
                    let idle = hub.lock().idle_since.is_some_and(|t| t.elapsed() >= IDLE_STOP);
                    if idle && app.streams.reap_if_idle(&hub) {
                        live.close().await;
                        return;
                    }
                };
                if let Some((seg, key)) = timeline.flush() {
                    hub.push_frame(seg, key);
                }
                err
            }
            Err(e) => e,
        };
        match err {
            Error::Auth => {
                log!("camera {}: NVR {} rejected the credentials; not retrying", hub.cam_id, hub.nvr_id);
                app.set_nvr_state(hub.nvr_id, "auth", "");
                return app.streams.finish(&hub, "auth");
            }
            Error::Codec(c) => {
                log!("camera {}: codec {c} cannot be relayed", hub.cam_id);
                app.set_camera_codec(hub.cam_id, &c);
                return app.streams.finish(&hub, "codec");
            }
            Error::Connect(ref m) => {
                log!("camera {}: {err}", hub.cam_id);
                app.set_nvr_state(hub.nvr_id, "unreachable", m);
            }
            ref e => log!("camera {}: {e}", hub.cam_id),
        }
        hub.set_status("retrying");
        if sleep_or_idle(&app, &hub, backoff).await {
            return;
        }
        backoff = (backoff * 2).min(30);
    }
}
