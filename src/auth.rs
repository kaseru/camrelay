//! Password hashing (Argon2id, small parameters for weak routers), in-memory sessions,
//! per-IP lockout and a short login log. Nothing here is written to flash.

use std::collections::{HashMap, VecDeque};
use std::net::IpAddr;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use argon2::{Algorithm, Argon2, Params, Version};
use serde::Serialize;

use crate::util::{b64_decode, b64_encode, random_bytes, random_hex, unix_now};

const M_COST_KB: u32 = 8 * 1024;
const T_COST: u32 = 2;
const MAX_FAILS: u32 = 5;
const LOCK_FOR: Duration = Duration::from_secs(15 * 60);
const SESSION_IDLE: Duration = Duration::from_secs(7 * 24 * 3600);
const LOG_LINES: usize = 200;

fn argon(m: u32, t: u32) -> Option<Argon2<'static>> {
    Some(Argon2::new(Algorithm::Argon2id, Version::V0x13, Params::new(m, t, 1, Some(32)).ok()?))
}

/// PHC-style string: `$argon2id$v=19$m=8192,t=2,p=1$<salt>$<hash>`.
pub fn hash_password(pw: &str) -> String {
    let salt: [u8; 16] = random_bytes();
    let mut out = [0u8; 32];
    argon(M_COST_KB, T_COST)
        .expect("valid argon2 params")
        .hash_password_into(pw.as_bytes(), &salt, &mut out)
        .expect("argon2 hash");
    let enc = |b: &[u8]| b64_encode(b).trim_end_matches('=').to_string();
    format!("$argon2id$v=19$m={M_COST_KB},t={T_COST},p=1${}${}", enc(&salt), enc(&out))
}

pub fn verify_password(pw: &str, phc: &str) -> bool {
    let parts: Vec<&str> = phc.split('$').collect();
    if parts.len() != 6 || parts[1] != "argon2id" {
        return false;
    }
    let mut m = M_COST_KB;
    let mut t = T_COST;
    for kv in parts[3].split(',') {
        match kv.split_once('=') {
            Some(("m", v)) => m = v.parse().unwrap_or(0),
            Some(("t", v)) => t = v.parse().unwrap_or(0),
            _ => {}
        }
    }
    let (Some(salt), Some(want)) = (b64_decode(parts[4]), b64_decode(parts[5])) else { return false };
    let Some(a) = argon(m, t) else { return false };
    let mut got = vec![0u8; want.len()];
    if a.hash_password_into(pw.as_bytes(), &salt, &mut got).is_err() {
        return false;
    }
    // constant-time compare
    got.len() == want.len() && got.iter().zip(&want).fold(0u8, |acc, (a, b)| acc | (a ^ b)) == 0
}

pub struct Session {
    pub user_id: u32,
    last_seen: Instant,
}

#[derive(Serialize, Clone)]
pub struct LoginEvent {
    pub at: u64,
    pub ip: String,
    pub user: String,
    /// "ok", "fail", "locked"
    pub result: &'static str,
}

struct Fails {
    count: u32,
    last: Instant,
    locked_until: Option<Instant>,
}

pub struct Auth {
    sessions: Mutex<HashMap<String, Session>>,
    fails: Mutex<HashMap<IpAddr, Fails>>,
    log: Mutex<VecDeque<LoginEvent>>,
    /// Only one Argon2 computation at a time (8 MB each) to bound RAM on routers.
    pub hash_gate: tokio::sync::Semaphore,
}

impl Auth {
    pub fn new() -> Self {
        Auth {
            sessions: Mutex::default(),
            fails: Mutex::default(),
            log: Mutex::default(),
            hash_gate: tokio::sync::Semaphore::new(1),
        }
    }

    pub fn create_session(&self, user_id: u32) -> String {
        let token = random_hex(24);
        let mut s = self.sessions.lock().unwrap_or_else(|e| e.into_inner());
        s.insert(token.clone(), Session { user_id, last_seen: Instant::now() });
        token
    }

    pub fn session_user(&self, token: &str) -> Option<u32> {
        let mut s = self.sessions.lock().unwrap_or_else(|e| e.into_inner());
        let sess = s.get_mut(token)?;
        if sess.last_seen.elapsed() > SESSION_IDLE {
            s.remove(token);
            return None;
        }
        sess.last_seen = Instant::now();
        Some(sess.user_id)
    }

    pub fn drop_session(&self, token: &str) {
        self.sessions.lock().unwrap_or_else(|e| e.into_inner()).remove(token);
    }

    pub fn drop_user_sessions(&self, user_id: u32, except: Option<&str>) {
        self.sessions
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .retain(|k, s| s.user_id != user_id || Some(k.as_str()) == except);
    }

    pub fn session_count(&self, user_id: u32) -> usize {
        self.sessions.lock().unwrap_or_else(|e| e.into_inner()).values().filter(|s| s.user_id == user_id).count()
    }

    pub fn is_locked(&self, ip: IpAddr) -> bool {
        let mut f = self.fails.lock().unwrap_or_else(|e| e.into_inner());
        match f.get(&ip).and_then(|x| x.locked_until) {
            Some(t) if Instant::now() < t => true,
            Some(_) => {
                f.remove(&ip);
                false
            }
            None => false,
        }
    }

    pub fn record_fail(&self, ip: IpAddr) {
        let mut f = self.fails.lock().unwrap_or_else(|e| e.into_inner());
        let now = Instant::now();
        let e = f.entry(ip).or_insert(Fails { count: 0, last: now, locked_until: None });
        if now.duration_since(e.last) > LOCK_FOR {
            e.count = 0; // old failures expire
        }
        e.last = now;
        e.count += 1;
        if e.count >= MAX_FAILS {
            e.locked_until = Some(Instant::now() + LOCK_FOR);
        }
        // Bound memory if someone sprays from many addresses.
        if f.len() > 4096 {
            f.retain(|_, v| v.locked_until.is_some());
        }
    }

    pub fn record_success(&self, ip: IpAddr) {
        self.fails.lock().unwrap_or_else(|e| e.into_inner()).remove(&ip);
    }

    pub fn log(&self, ip: IpAddr, user: &str, result: &'static str) {
        let mut l = self.log.lock().unwrap_or_else(|e| e.into_inner());
        if l.len() >= LOG_LINES {
            l.pop_front();
        }
        let user: String = user.chars().take(64).collect();
        l.push_back(LoginEvent { at: unix_now(), ip: ip.to_string(), user, result });
    }

    pub fn log_lines(&self) -> Vec<LoginEvent> {
        self.log.lock().unwrap_or_else(|e| e.into_inner()).iter().rev().cloned().collect()
    }

    pub fn purge(&self) {
        self.sessions.lock().unwrap_or_else(|e| e.into_inner()).retain(|_, s| s.last_seen.elapsed() <= SESSION_IDLE);
        let now = Instant::now();
        self.fails
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .retain(|_, f| f.locked_until.map_or(now.duration_since(f.last) <= LOCK_FOR, |t| t > now));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hash_roundtrip() {
        let h = hash_password("s3cret");
        assert!(h.starts_with("$argon2id$v=19$m=8192,t=2,p=1$"));
        assert!(verify_password("s3cret", &h));
        assert!(!verify_password("s3creT", &h));
        assert!(!verify_password("s3cret", "garbage"));
    }

    #[test]
    fn lockout_after_five() {
        let a = Auth::new();
        let ip: IpAddr = "1.2.3.4".parse().unwrap();
        for _ in 0..4 {
            a.record_fail(ip);
        }
        assert!(!a.is_locked(ip));
        a.record_fail(ip);
        assert!(a.is_locked(ip));
    }
}
