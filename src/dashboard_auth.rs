//! Dashboard sign-in with a session cookie, next to HTTP Basic auth.
//!
//! The redesigned dashboard signs in through its own login window
//! (`POST /api/login`) and gets a `brew_session` cookie. Basic credentials keep
//! working everywhere (classic pages, scripts). A session ends 48 hours after its
//! last use. The sessions are kept next to the users file, so a restart signs
//! nobody out.

use crate::state::AppState;
use axum::{
    extract::State,
    http::{header, HeaderMap, HeaderValue, StatusCode},
    response::{IntoResponse, Response},
    Json,
};
use base64::Engine as _;
use blake2::{Blake2b512, Digest};
use serde::Deserialize;
use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    sync::{Arc, LazyLock, Mutex, MutexGuard},
    time::{Duration, SystemTime, UNIX_EPOCH},
};

pub const COOKIE: &str = "brew_session";
/// A session ends this long after its last use, in seconds.
const IDLE: u64 = 48 * 3600;
/// How long a browser keeps the cookie: longer than any session, the server decides when one ends. Without
/// it a phone forgets the login when it closes the browser in the background.
const COOKIE_AGE: u64 = 400 * 24 * 3600;
/// The last use is written to the file at most this often, in seconds.
const WRITE_EVERY: u64 = 600;
const MAX_SESSIONS: usize = 256;

/// Header the new dashboard sends with its requests: an unauthenticated one
/// then gets a plain 401 (its login window opens) instead of a Basic
/// challenge, which would make the browser pop its own dialog.
pub const UI_HEADER: &str = "x-brew-ui";

#[derive(serde::Serialize, Deserialize)]
struct Session {
    user: String,
    /// Last use, unix seconds.
    last: u64,
    /// Digest of the user's password entry (`DashUsers::stamp`): a session from before a restart counts
    /// only while the password is the same, which may have been changed in the config file meanwhile.
    stamp: String,
    #[serde(skip)]
    written: u64,
    #[serde(skip)]
    checked: bool,
}

/// The sessions by the digest of their token: the file lets nobody in who reads it.
#[derive(Default)]
struct Sessions {
    path: Option<PathBuf>,
    map: HashMap<String, Session>,
}

static SESSIONS: LazyLock<Mutex<Sessions>> = LazyLock::new(Default::default);

fn sessions() -> MutexGuard<'static, Sessions> { SESSIONS.lock().unwrap_or_else(|e| e.into_inner()) }

fn unix_now() -> u64 { SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs()) }

fn digest(token: &str) -> String {
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(&Blake2b512::digest(token.as_bytes())[..32])
}

fn new_token() -> String {
    format!("{}{}", uuid::Uuid::new_v4().simple(), uuid::Uuid::new_v4().simple())
}

impl Sessions {
    /// The sessions of `<users_file>.sessions`, without those that ended meanwhile.
    fn open(path: PathBuf, now: u64) -> Self {
        let mut map: HashMap<String, Session> = match std::fs::read(&path) {
            Ok(bytes) => serde_json::from_slice(&bytes).unwrap_or_else(|e| {
                tracing::warn!(path = %path.display(), error = %e, "dashboard sessions not readable, everyone signs in again");
                HashMap::new()
            }),
            Err(_) => HashMap::new(),
        };
        map.retain(|_, v| now.saturating_sub(v.last) < IDLE);
        for v in map.values_mut() { v.written = v.last; }
        Self { path: Some(path), map }
    }

    fn save(&mut self) {
        let Some(path) = &self.path else { return };
        for v in self.map.values_mut() { v.written = v.last; }
        let Ok(bytes) = serde_json::to_vec(&self.map) else { return };
        if let Err(e) = crate::dash_users::write_file(path, &bytes) {
            tracing::warn!(path = %path.display(), error = %e, "dashboard sessions not written, a restart signs everyone out");
        }
    }

    fn create(&mut self, user: &str, stamp: impl Fn(&str, &str) -> Option<String>, now: u64) -> String {
        let token = new_token();
        let key = digest(&token);
        self.map.retain(|_, v| now.saturating_sub(v.last) < IDLE);
        if self.map.len() >= MAX_SESSIONS {
            if let Some(oldest) = self.map.iter().min_by_key(|(_, v)| v.last).map(|(k, _)| k.clone()) {
                self.map.remove(&oldest);
            }
        }
        let stamp = stamp(user, &key).unwrap_or_default();
        self.map.insert(key, Session { user: user.to_owned(), last: now, stamp, written: now, checked: true });
        self.save();
        token
    }

    fn user(&mut self, token: &str, stamp: impl Fn(&str, &str) -> Option<String>, now: u64) -> Option<String> {
        let key = digest(token);
        let v = self.map.get_mut(&key)?;
        let current = stamp(&v.user, &key).filter(|c| now.saturating_sub(v.last) < IDLE && (v.checked || *c == v.stamp));
        let Some(current) = current else {
            self.map.remove(&key);
            self.save();
            return None;
        };
        v.checked = true;
        v.last = now;
        let user = v.user.clone();
        // An own new password keeps this session, also over the next restart
        let changed = v.stamp != current;
        v.stamp = current;
        if changed || now.saturating_sub(v.written) >= WRITE_EVERY { self.save(); }
        Some(user)
    }

    fn end(&mut self, user: &str, keep: Option<&str>) {
        let keep = keep.map(digest);
        self.map.retain(|k, v| v.user != user || keep.as_ref() == Some(k));
        self.save();
    }

    fn remove(&mut self, token: &str) {
        if self.map.remove(&digest(token)).is_some() { self.save(); }
    }
}

/// Takes over the sessions from before the restart. Called once, when the server starts.
pub fn open(users_file: &Path) {
    let mut path = users_file.as_os_str().to_owned();
    path.push(".sessions");
    *sessions() = Sessions::open(path.into(), unix_now());
}

fn cookie_token(headers: &HeaderMap) -> Option<String> {
    headers.get_all(header::COOKIE).iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|v| v.split(';'))
        .find_map(|kv| kv.trim().strip_prefix(COOKIE).and_then(|r| r.strip_prefix('=')).map(str::to_owned))
}

/// The user of the request's session cookie, if the session is alive and the
/// user still exists (`stamp`: `DashUsers::stamp`).
pub fn session_user(stamp: impl Fn(&str, &str) -> Option<String>, headers: &HeaderMap) -> Option<String> {
    let token = cookie_token(headers)?;
    sessions().user(&token, stamp, unix_now())
}

/// Ends every session of `user` except the one of this request (a new
/// password signs the user out elsewhere).
pub fn end_sessions(user: &str, headers: &HeaderMap) {
    sessions().end(user, cookie_token(headers).as_deref());
}

/// Whether the request comes from the new dashboard's own scripts.
pub fn from_ui(headers: &HeaderMap) -> bool {
    headers.contains_key(UI_HEADER)
}

#[derive(Deserialize)]
pub struct LoginRequest {
    pub username: String,
    pub password: String,
}

fn cookie(state: &AppState, value: &str, max_age: Option<u64>) -> HeaderValue {
    let secure = if state.config.dashboard.tls.enabled { "; Secure" } else { "" };
    let age = max_age.map(|a| format!("; Max-Age={a}")).unwrap_or_default();
    HeaderValue::from_str(&format!("{COOKIE}={value}; Path=/; HttpOnly; SameSite=Strict{secure}{age}"))
        .unwrap_or_else(|_| HeaderValue::from_static(""))
}

/// `POST /api/login`: checks the dashboard user and sets the session cookie.
pub async fn login(State(state): State<Arc<AppState>>, Json(req): Json<LoginRequest>) -> Response {
    let ok = state.dash_users.check(&req.username, &req.password);
    if !ok {
        tracing::warn!(user = %req.username, "dashboard login failed");
        // Slows down guessing; the real protection is a good password.
        tokio::time::sleep(Duration::from_millis(600)).await;
        return (StatusCode::UNAUTHORIZED, "Wrong username or password").into_response();
    }
    let a = state.dash_users.access(Some(&req.username));
    tracing::info!(user = %req.username, admin = a.admin, "dashboard login");
    let token = sessions().create(&req.username, |u, salt| state.dash_users.stamp(u, salt), unix_now());
    let mut res = Json(serde_json::json!({ "username": req.username, "admin": a.admin, "pages": a.pages })).into_response();
    res.headers_mut().insert(header::SET_COOKIE, cookie(&state, &token, Some(COOKIE_AGE)));
    res
}

/// `POST /api/logout`: ends the session and clears the cookie.
pub async fn logout(State(state): State<Arc<AppState>>, headers: HeaderMap) -> Response {
    if let Some(token) = cookie_token(&headers) {
        sessions().remove(&token);
    }
    let mut res = StatusCode::NO_CONTENT.into_response();
    res.headers_mut().insert(header::SET_COOKIE, cookie(&state, "", Some(0)));
    res
}

#[cfg(test)]
mod tests {
    use super::*;

    fn with_cookie(v: &str) -> HeaderMap {
        let mut h = HeaderMap::new();
        h.insert(header::COOKIE, HeaderValue::from_str(v).unwrap());
        h
    }

    /// Every user exists with the password `pw`.
    fn all(user: &str, salt: &str) -> Option<String> { Some(format!("{user} {salt} pw")) }
    fn create(user: &str) -> String { sessions().create(user, all, unix_now()) }

    #[test]
    fn a_session_cookie_signs_its_user_in_until_the_user_is_removed() {
        let token = create("admin");
        let h = with_cookie(&format!("theme=dark; {COOKIE}={token}"));
        assert_eq!(session_user(all, &h).as_deref(), Some("admin"));
        assert_eq!(session_user(all, &with_cookie(&format!("{COOKIE}=nope"))), None);
        assert_eq!(session_user(all, &HeaderMap::new()), None);
        assert_eq!(session_user(|_, _| None, &h), None, "user gone: session ends");
        assert_eq!(session_user(all, &h), None, "and stays ended");
    }

    #[test]
    fn a_session_lasts_48_hours_from_its_last_use_and_over_a_restart() {
        const H: u64 = 3600;
        let path = std::env::temp_dir().join(format!("brew-sessions-{}", uuid::Uuid::new_v4().simple()));
        let t = 1_800_000_000;
        let mut s = Sessions::open(path.clone(), t);
        let (token, idle, gone) = (s.create("admin", all, t), s.create("admin", all, t), s.create("viewer", all, t));
        assert_eq!(s.user(&token, all, t + 47 * H).as_deref(), Some("admin"));
        assert_eq!(s.user(&token, all, t + 94 * H).as_deref(), Some("admin"), "48 hours count from the last use");
        assert_eq!(s.user(&idle, all, t + 48 * H), None, "not used for 48 hours");
        s.remove(&gone);

        let file = std::fs::read_to_string(&path).unwrap();
        assert!(!file.contains(&token), "the file does not hold what a browser sends: {file}");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(std::fs::metadata(&path).unwrap().permissions().mode() & 0o777, 0o600);
        }
        let mut s = Sessions::open(path.clone(), t + 95 * H);
        assert_eq!(s.user(&token, all, t + 95 * H).as_deref(), Some("admin"), "a restart signs nobody out");
        assert_eq!(s.user(&gone, all, t + 95 * H), None, "signed out stays signed out");

        // The own password was changed on the dashboard: this session goes on, also after a restart
        let new = |user: &str, salt: &str| Some(format!("{user} {salt} new"));
        assert_eq!(s.user(&token, new, t + 95 * H).as_deref(), Some("admin"));
        let mut s = Sessions::open(path.clone(), t + 96 * H);
        assert_eq!(s.user(&token, new, t + 96 * H).as_deref(), Some("admin"));
        // Changed in the config file while the server was down: the session ends
        let mut s = Sessions::open(path.clone(), t + 96 * H);
        assert_eq!(s.user(&token, all, t + 96 * H), None);
        assert!(Sessions::open(path.clone(), t + 96 * H).map.is_empty());

        std::fs::write(&path, "broken").unwrap();
        assert!(Sessions::open(path.clone(), t).map.is_empty());
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn a_new_password_ends_the_users_other_sessions() {
        let (here, there, other) = (create("pwuser"), create("pwuser"), create("pwother"));
        let h = |t: &str| with_cookie(&format!("{COOKIE}={t}"));
        end_sessions("pwuser", &h(&here));
        assert_eq!(session_user(all, &h(&here)).as_deref(), Some("pwuser"), "this session stays");
        assert_eq!(session_user(all, &h(&there)), None, "the other one ends");
        assert_eq!(session_user(all, &h(&other)).as_deref(), Some("pwother"), "other users stay");
        end_sessions("pwuser", &HeaderMap::new());
        assert_eq!(session_user(all, &h(&here)), None, "an admin's change ends them all");
    }
}
