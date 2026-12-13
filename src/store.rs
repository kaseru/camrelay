//! Configuration file: settings, NVRs, cameras and users in one JSON file.
//! Written atomically (temp file + rename), mode 600, only when an admin changes something.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard};

use serde::{Deserialize, Serialize};

use crate::rtsp::{Mode, Source};

#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Eq, Debug)]
#[serde(rename_all = "lowercase")]
pub enum Role {
    Admin,
    Viewer,
}

#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Eq, Debug)]
#[serde(rename_all = "lowercase")]
pub enum Transport {
    /// RTSP tunnelled over HTTP (port 80).
    Http,
    /// Direct RTSP (port 554).
    Rtsp,
}

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct Nvr {
    pub id: u32,
    pub name: String,
    pub host: String,
    pub port: u16,
    pub transport: Transport,
    pub username: String,
    pub password: String,
    pub enabled: bool,
    /// How many channels "Test connection" probes.
    #[serde(default = "default_channels")]
    pub channels: u32,
}

fn default_channels() -> u32 {
    8
}

impl Nvr {
    pub fn source(&self, channel: u32, subtype: u32) -> Source {
        Source {
            mode: match self.transport {
                Transport::Http => Mode::Http,
                Transport::Rtsp => Mode::Rtsp,
            },
            host: self.host.clone(),
            port: self.port,
            path: Source::dahua_path(channel, subtype),
            user: self.username.clone(),
            pass: self.password.clone(),
        }
    }
}

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct Camera {
    pub id: u32,
    pub nvr_id: u32,
    pub channel: u32,
    /// 0 = main stream, 1 = sub stream.
    pub subtype: u32,
    pub name: String,
    #[serde(default)]
    pub order: i32,
    /// Last codec seen ("h264", "h265", "" if unknown).
    #[serde(default)]
    pub codec: String,
}

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct User {
    pub id: u32,
    pub username: String,
    pub role: Role,
    pub hash: String,
    #[serde(default)]
    pub lang: Option<String>,
    /// Whole NVRs this viewer may watch (includes cameras added later).
    #[serde(default)]
    pub grant_nvrs: Vec<u32>,
    #[serde(default)]
    pub grant_cams: Vec<u32>,
    /// Part of every session cookie; bumping it signs the user out everywhere.
    #[serde(default)]
    pub session_ver: u32,
}

#[derive(Serialize, Deserialize, Clone, Debug, Default)]
pub struct Settings {
    #[serde(default)]
    pub max_streams: Option<u32>,
    /// Cloudflare Tunnel connector token (secret, never sent back to the browser).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tunnel_token: Option<String>,
}

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct Config {
    #[serde(default = "one")]
    pub version: u32,
    /// Ids are never reused, so camera ids (permissions, saved links) stay stable.
    #[serde(default = "one")]
    pub next_id: u32,
    #[serde(default)]
    pub settings: Settings,
    #[serde(default)]
    pub nvrs: Vec<Nvr>,
    #[serde(default)]
    pub cameras: Vec<Camera>,
    #[serde(default)]
    pub users: Vec<User>,
    /// HMAC key for session cookies (base64), created on first start. Never sent to the browser.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub session_key: String,
}

fn one() -> u32 {
    1
}

impl Default for Config {
    fn default() -> Self {
        Config {
            version: 1,
            next_id: 1,
            settings: Settings::default(),
            nvrs: vec![],
            cameras: vec![],
            users: vec![],
            session_key: String::new(),
        }
    }
}

impl Config {
    pub fn alloc_id(&mut self) -> u32 {
        let id = self.next_id;
        self.next_id += 1;
        id
    }

    pub fn user(&self, id: u32) -> Option<&User> {
        self.users.iter().find(|u| u.id == id)
    }

    pub fn nvr(&self, id: u32) -> Option<&Nvr> {
        self.nvrs.iter().find(|n| n.id == id)
    }

    pub fn camera(&self, id: u32) -> Option<&Camera> {
        self.cameras.iter().find(|c| c.id == id)
    }

    pub fn can_view(&self, user: &User, cam: &Camera) -> bool {
        user.role == Role::Admin || user.grant_cams.contains(&cam.id) || user.grant_nvrs.contains(&cam.nvr_id)
    }

    /// Remove an NVR together with its cameras and every permission pointing at them.
    pub fn delete_nvr(&mut self, id: u32) -> Vec<u32> {
        let cams: Vec<u32> = self.cameras.iter().filter(|c| c.nvr_id == id).map(|c| c.id).collect();
        self.nvrs.retain(|n| n.id != id);
        self.cameras.retain(|c| c.nvr_id != id);
        for u in &mut self.users {
            u.grant_nvrs.retain(|&n| n != id);
            u.grant_cams.retain(|c| !cams.contains(c));
        }
        cams
    }

    pub fn delete_camera(&mut self, id: u32) {
        self.cameras.retain(|c| c.id != id);
        for u in &mut self.users {
            u.grant_cams.retain(|&c| c != id);
        }
    }
}

pub struct Store {
    path: PathBuf,
    cfg: Mutex<Config>,
}

impl Store {
    pub fn open(path: &Path) -> Result<Store, String> {
        let cfg = match std::fs::read_to_string(path) {
            Ok(s) => serde_json::from_str(&s).map_err(|e| format!("{}: {e}", path.display()))?,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Config::default(),
            Err(e) => return Err(format!("{}: {e}", path.display())),
        };
        Ok(Store { path: path.to_path_buf(), cfg: Mutex::new(cfg) })
    }

    pub fn get(&self) -> MutexGuard<'_, Config> {
        self.cfg.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Apply a change and persist it. The change is rolled back if the file cannot be written.
    pub fn update<T>(&self, f: impl FnOnce(&mut Config) -> Result<T, String>) -> Result<T, String> {
        let mut cfg = self.get();
        let mut next = cfg.clone();
        let out = f(&mut next)?;
        write_atomic(&self.path, &next)?;
        *cfg = next;
        Ok(out)
    }
}

fn write_atomic(path: &Path, cfg: &Config) -> Result<(), String> {
    let data = serde_json::to_vec_pretty(cfg).map_err(|e| e.to_string())?;
    if let Some(dir) = path.parent()
        && !dir.as_os_str().is_empty()
    {
        std::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    }
    let tmp = path.with_extension("tmp");
    let mut opts = std::fs::OpenOptions::new();
    opts.write(true).create(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    let mut f = opts.open(&tmp).map_err(|e| format!("{}: {e}", tmp.display()))?;
    f.write_all(&data).and_then(|_| f.sync_all()).map_err(|e| format!("{}: {e}", tmp.display()))?;
    drop(f);
    std::fs::rename(&tmp, path).map_err(|e| format!("{}: {e}", path.display()))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn delete_nvr_cleans_grants() {
        let mut c = Config::default();
        c.cameras.push(Camera {
            id: 5,
            nvr_id: 2,
            channel: 1,
            subtype: 1,
            name: "a".into(),
            order: 0,
            codec: String::new(),
        });
        c.cameras.push(Camera {
            id: 6,
            nvr_id: 3,
            channel: 1,
            subtype: 1,
            name: "b".into(),
            order: 0,
            codec: String::new(),
        });
        c.users.push(User {
            id: 1,
            username: "v".into(),
            role: Role::Viewer,
            hash: String::new(),
            lang: None,
            grant_nvrs: vec![2, 3],
            grant_cams: vec![5, 6],
            session_ver: 0,
        });
        assert_eq!(c.delete_nvr(2), vec![5]);
        assert_eq!(c.users[0].grant_nvrs, vec![3]);
        assert_eq!(c.users[0].grant_cams, vec![6]);
        assert_eq!(c.cameras.len(), 1);
    }
}
