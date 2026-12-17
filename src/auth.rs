//! Password hashing (Argon2id, small parameters for weak routers), signed session cookies,
//! per-IP lockout and a short login log. Nothing here is written to flash.
//!
//! A session lives in the browser cookie: `uid.ver.issued.sig` signed with HMAC-SHA256 and the
//! key from the config file, so a restart does not sign anyone out. `ver` is the user's
//! `session_ver`: bumping it (password change, "sign out everywhere") invalidates old cookies.
//! The server only keeps, in RAM, which cookies it has seen (device count) and signed-out ones.
//!
//! "Remember account": the browser keeps a remember token `r.rand.uid.ver.issued.sig` in localStorage
//! (never the password). It is signed the same way, lives `REMEMBER_SECS` and is exchanged for a
//! cookie and a new remember token on `/api/login/remember`. Signing out the cookie it was issued
//! with also signs it out; a bumped `session_ver` invalidates it like a cookie.

use std::collections::{HashMap, VecDeque};
use std::net::IpAddr;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use argon2::{Algorithm, Argon2, Params, Version};
use ring::hmac;
use serde::Serialize;

use crate::util::{b64_decode, b64_encode, hex, random_bytes, unix_now};

const M_COST_KB: u32 = 8 * 1024;
const T_COST: u32 = 2;
const MAX_FAILS: u32 = 5;
const LOCK_FOR: Duration = Duration::from_secs(15 * 60);
const SESSION_IDLE: Duration = Duration::from_secs(7 * 24 * 3600);
/// Cookie lifetime after it was issued; the app renews it daily (see `needs_renew`).
pub const SESSION_SECS: u64 = 7 * 24 * 3600;
const RENEW_AFTER: u64 = 24 * 3600;
/// Remember-token lifetime; the app swaps it for a new one at most daily while in use.
pub const REMEMBER_SECS: u64 = 365 * 24 * 3600;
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

struct Seen {
    /// Short id shown to the browser instead of the cookie itself.
    id: String,
    user_id: u32,
    last_seen: Instant,
    at: u64,
    ip: String,
    agent: String,
}

/// One signed-in browser, for the "Signed-in devices" list.
#[derive(Serialize)]
pub struct Device {
    pub id: String,
    pub ip: String,
    pub agent: String,
    /// Last use (unix time).
    pub at: u64,
    pub current: bool,
}

/// A cookie with a valid signature that has not expired or been signed out.
pub struct Token {
    pub user_id: u32,
    pub ver: u32,
    issued: u64,
}

impl Token {
    pub fn needs_renew(&self) -> bool {
        unix_now().saturating_sub(self.issued) > RENEW_AFTER
    }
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
    key: hmac::Key,
    /// Cookies used since start: the "signed-in devices" list and count.
    seen: Mutex<HashMap<String, Seen>>,
    /// Signed-out cookies until they would expire anyway (unix time).
    revoked: Mutex<HashMap<String, u64>>,
    /// Cookie → the remember token issued with it, so signing out a device signs out both.
    links: Mutex<HashMap<String, String>>,
    fails: Mutex<HashMap<IpAddr, Fails>>,
    log: Mutex<VecDeque<LoginEvent>>,
    /// Only one Argon2 computation at a time (8 MB each) to bound RAM on routers.
    pub hash_gate: tokio::sync::Semaphore,
}

impl Auth {
    pub fn new(key: &[u8]) -> Self {
        Auth {
            key: hmac::Key::new(hmac::HMAC_SHA256, key),
            seen: Mutex::default(),
            revoked: Mutex::default(),
            links: Mutex::default(),
            fails: Mutex::default(),
            log: Mutex::default(),
            hash_gate: tokio::sync::Semaphore::new(1),
        }
    }

    fn sign(&self, body: &str) -> String {
        hex(&hmac::sign(&self.key, body.as_bytes()).as_ref()[..16])
    }

    fn signed(&self, body: String) -> String {
        let sig = self.sign(&body);
        format!("{body}.{sig}")
    }

    pub fn create_session(&self, user_id: u32, ver: u32) -> String {
        self.signed(format!("{user_id:x}.{ver:x}.{:x}", unix_now()))
    }

    pub fn create_remember(&self, user_id: u32, ver: u32) -> String {
        // The random part keeps two tokens from the same second apart (one may be signed out).
        self.signed(format!("r.{}.{user_id:x}.{ver:x}.{:x}", crate::util::random_hex(4), unix_now()))
    }

    /// Checks signature, age and sign-out; the caller compares `ver` with the user's.
    pub fn session_user(&self, token: &str) -> Option<Token> {
        self.check(token, "", SESSION_SECS)
    }

    /// Same for a remember token.
    pub fn remember_user(&self, token: &str) -> Option<Token> {
        self.check(token, "r.", REMEMBER_SECS)
    }

    fn check(&self, token: &str, prefix: &str, max_age: u64) -> Option<Token> {
        let (body, sig) = token.rsplit_once('.')?;
        let want = self.sign(body);
        // constant-time compare
        if sig.len() != want.len() || sig.bytes().zip(want.bytes()).fold(0u8, |acc, (a, b)| acc | (a ^ b)) != 0 {
            return None;
        }
        let mut it = body.strip_prefix(prefix)?.split('.');
        if !prefix.is_empty() {
            it.next()?; // random part
        }
        let mut num = || u64::from_str_radix(it.next()?, 16).ok();
        let (user_id, ver, issued) = (u32::try_from(num()?).ok()?, u32::try_from(num()?).ok()?, num()?);
        if it.next().is_some() {
            return None;
        }
        let now = unix_now();
        if now.saturating_sub(issued) > max_age || issued > now + 300 {
            return None;
        }
        if self.revoked.lock().unwrap_or_else(|e| e.into_inner()).contains_key(token) {
            return None;
        }
        Some(Token { user_id, ver, issued })
    }

    /// Keep `token` signed out until it would expire anyway.
    fn revoke(&self, token: &str, max_age: u64) {
        let issued = issued_of(token).unwrap_or(0);
        self.revoked.lock().unwrap_or_else(|e| e.into_inner()).insert(token.to_string(), issued + max_age);
    }

    /// Sign out a remember token (replaced by a new one, or its device signed out).
    pub fn drop_remember(&self, token: &str) {
        if self.remember_user(token).is_some() {
            self.revoke(token, REMEMBER_SECS);
        }
    }

    /// The remember token now belongs to this cookie (replacing any earlier one, which is signed out).
    pub fn link_remember(&self, cookie: &str, remember: &str) {
        let old = self.links.lock().unwrap_or_else(|e| e.into_inner()).insert(cookie.to_string(), remember.to_string());
        if let Some(old) = old.filter(|o| o != remember) {
            self.drop_remember(&old);
        }
    }

    /// Remember that a valid cookie was just used, from where and by which browser.
    pub fn mark_seen(&self, token: &str, user_id: u32, ip: IpAddr, agent: &str) {
        let mut s = self.seen.lock().unwrap_or_else(|e| e.into_inner());
        let e = s.entry(token.to_string()).or_insert_with(|| Seen {
            id: crate::util::random_hex(6),
            user_id,
            last_seen: Instant::now(),
            at: 0,
            ip: String::new(),
            agent: agent.chars().take(200).collect(),
        });
        e.last_seen = Instant::now();
        e.at = unix_now();
        e.ip = ip.to_string();
    }

    /// The user's browsers seen since start, most recent first.
    pub fn devices(&self, user_id: u32, current: &str) -> Vec<Device> {
        let s = self.seen.lock().unwrap_or_else(|e| e.into_inner());
        let mut out: Vec<Device> = s
            .iter()
            .filter(|(_, v)| v.user_id == user_id)
            .map(|(k, v)| Device {
                id: v.id.clone(),
                ip: v.ip.clone(),
                agent: v.agent.clone(),
                at: v.at,
                current: k == current,
            })
            .collect();
        out.sort_by(|a, b| b.current.cmp(&a.current).then(b.at.cmp(&a.at)));
        out
    }

    /// The cookie behind a device id of this user.
    pub fn device_token(&self, user_id: u32, id: &str) -> Option<String> {
        let s = self.seen.lock().unwrap_or_else(|e| e.into_inner());
        s.iter().find(|(_, v)| v.user_id == user_id && v.id == id).map(|(k, _)| k.clone())
    }

    /// Sign out one cookie (logout, or this device signed out from another), and the remember
    /// token issued with it.
    pub fn drop_session(&self, token: &str) {
        self.seen.lock().unwrap_or_else(|e| e.into_inner()).remove(token);
        self.revoke(token, SESSION_SECS);
        let linked = self.links.lock().unwrap_or_else(|e| e.into_inner()).remove(token);
        if let Some(r) = linked {
            self.drop_remember(&r);
        }
    }

    /// The cookie was replaced by a renewed one: the old one is signed out, its remember token
    /// now belongs to the new one.
    pub fn renew_session(&self, old: &str, new: &str) {
        self.seen.lock().unwrap_or_else(|e| e.into_inner()).remove(old);
        self.revoke(old, SESSION_SECS);
        let mut l = self.links.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(r) = l.remove(old) {
            l.insert(new.to_string(), r);
        }
    }

    /// Forget the user's devices; their cookies are already invalid through a bumped `session_ver`.
    pub fn drop_user_sessions(&self, user_id: u32) {
        self.seen.lock().unwrap_or_else(|e| e.into_inner()).retain(|_, s| s.user_id != user_id);
    }

    pub fn session_count(&self, user_id: u32) -> usize {
        self.seen.lock().unwrap_or_else(|e| e.into_inner()).values().filter(|s| s.user_id == user_id).count()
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
        self.seen.lock().unwrap_or_else(|e| e.into_inner()).retain(|_, s| s.last_seen.elapsed() <= SESSION_IDLE);
        let t = unix_now();
        self.revoked.lock().unwrap_or_else(|e| e.into_inner()).retain(|_, exp| *exp > t);
        self.links
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .retain(|c, _| issued_of(c).is_some_and(|i| t.saturating_sub(i) <= SESSION_SECS));
        let now = Instant::now();
        self.fails
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .retain(|_, f| f.locked_until.map_or(now.duration_since(f.last) <= LOCK_FOR, |t| t > now));
    }
}

/// Issue time (unix) of a cookie or remember token: the field before the signature.
fn issued_of(token: &str) -> Option<u64> {
    let mut it = token.rsplit('.');
    it.next()?;
    u64::from_str_radix(it.next()?, 16).ok()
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
    fn signed_session() {
        let a = Auth::new(b"key");
        let t = a.create_session(7, 3);
        let s = a.session_user(&t).unwrap();
        assert_eq!((s.user_id, s.ver, s.needs_renew()), (7, 3, false));
        a.mark_seen(&t, 7, "10.0.0.2".parse().unwrap(), "Firefox");
        assert_eq!(a.session_count(7), 1);
        let d = a.devices(7, &t);
        assert!(d[0].current && d[0].ip == "10.0.0.2");
        assert_eq!(a.device_token(7, &d[0].id).as_deref(), Some(t.as_str()));
        assert!(a.device_token(8, &d[0].id).is_none());
        assert!(Auth::new(b"other").session_user(&t).is_none());
        let forged = t.replacen("7.", "8.", 1);
        assert!(a.session_user(&forged).is_none());
        a.drop_session(&t);
        assert!(a.session_user(&t).is_none());
        assert_eq!(a.session_count(7), 0);
    }

    #[test]
    fn remember_token() {
        let a = Auth::new(b"key");
        let r = a.create_remember(7, 3);
        assert!(r.starts_with("r."));
        let s = a.remember_user(&r).unwrap();
        assert_eq!((s.user_id, s.ver), (7, 3));
        // Not interchangeable with a cookie, and not forgeable.
        assert!(a.session_user(&r).is_none());
        assert!(a.remember_user(&a.create_session(7, 3)).is_none());
        assert!(Auth::new(b"other").remember_user(&r).is_none());
        assert!(a.remember_user(&r.replacen(".7.3.", ".8.3.", 1)).is_none());
        assert_ne!(r, a.create_remember(7, 3));

        // Renewing the cookie keeps the link; signing the device out drops the remember token.
        let c1 = a.create_session(7, 3);
        a.link_remember(&c1, &r);
        let c2 = a.create_session(7, 4);
        a.renew_session(&c1, &c2);
        assert!(a.remember_user(&r).is_some());
        a.drop_session(&c2);
        assert!(a.remember_user(&r).is_none());

        // A new remember token for the same cookie signs out the previous one.
        let c3 = a.create_session(7, 3);
        let (r1, r2) = (a.create_remember(7, 3), a.create_remember(7, 4));
        a.link_remember(&c3, &r1);
        a.link_remember(&c3, &r2);
        assert!(a.remember_user(&r1).is_none());
    }

    #[test]
    fn lockout_after_five() {
        let a = Auth::new(b"k");
        let ip: IpAddr = "1.2.3.4".parse().unwrap();
        for _ in 0..4 {
            a.record_fail(ip);
        }
        assert!(!a.is_locked(ip));
        a.record_fail(ip);
        assert!(a.is_locked(ip));
    }
}
