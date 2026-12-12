//! Apps refused on the Brew port by their `User-Agent` (`[blocked_apps]`),
//! edited live on the Server settings page (admins only).
//!
//! An entry is an app's name: the part of its `User-Agent` before the first
//! "/". "TetraTerminal" refuses "TetraTerminal/1.4.2" and every other version
//! of it; case is ignored. A connection of it that is open when the entry is
//! added is closed at once, and when it comes back:
//!
//! - with `honeypot` on (the default) it is let in to a honeypot: discovery
//!   and the WebSocket upgrade answer as usual (with `[auth]` on it is asked
//!   for its login as anyone is, and any login is taken), but the connection
//!   is never attached: nothing it sends reaches the network, nothing is sent
//!   to it, and it is listed only on the blocked apps card. The app sees no
//!   error to retry on.
//! - with `honeypot` off it gets `403` on its discovery GET and its upgrade
//!   (with `[auth]` on after it has given its login).
//!
//! Every attempt is kept for the card with the Brew login the app gave
//! (and whether it was right) and the ISSIs it registered in the honeypot;
//! a connection dropped when its app was blocked with its login and the
//! ISSIs registered over it. Removing the entry closes its honeypot
//! connections, so the app comes back in properly at once. Telemetry and
//! control channels of stations are not touched.

use crate::state::AppState;
use axum::{
    extract::State,
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Response},
    Json,
};
use std::collections::{BTreeMap, HashMap, VecDeque};
use std::sync::Arc;

/// Longest entry accepted.
pub const MAX_NAME: usize = 80;
/// Most entries kept.
pub const MAX_ENTRIES: usize = 200;
/// A refused app retries every few seconds: its log line is repeated at most
/// this often, with the count since the start.
const LOG_EVERY_MS: u64 = 60_000;
/// Most connections held in the honeypot at once; one more gets `403`.
pub const MAX_TRAPPED: usize = 100;
/// Attempts kept for the card (in memory only).
pub const MAX_ATTEMPTS: usize = 200;
/// ISSIs noted per connection.
const MAX_ISSIS: usize = 20;
/// How long a honeypot session path stays good after its discovery GET.
const LOGIN_TTL_MS: u64 = 60_000;
/// Honeypot session paths waiting for their upgrade.
const MAX_LOGINS: usize = 1000;

/// The Brew login a blocked app gave, and whether it was right.
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct Login {
    pub name: String,
    /// "ok", "wrong password" or "unknown login".
    pub state: &'static str,
}

/// One attempt of a blocked app, or one of its connections dropped when it
/// was blocked.
#[derive(Debug, Clone, serde::Serialize)]
pub struct Attempt {
    pub id: u64,
    pub at_ms: u64,
    /// The entry that blocked it.
    pub name: String,
    pub agent: String,
    pub remote_addr: String,
    pub login: Option<Login>,
    /// ISSIs it registered (in the honeypot, or over the dropped connection).
    pub issis: Vec<u32>,
    /// "honeypot", "refused" (403) or "dropped" (connected when it was blocked).
    pub outcome: &'static str,
}

/// The app name in a `User-Agent`: the part before its first "/", trimmed
/// ("Bost FlowStation/v0.7.9-abc" is "Bost FlowStation"). A value without a
/// "/" is a name of its own.
pub fn app_name(agent: &str) -> &str {
    agent.split('/').next().unwrap_or_default().trim()
}

/// An entry as typed, made into an app name: whatever follows a "/" is
/// dropped, so a whole `User-Agent` can be pasted. `Err` says why not.
pub fn entry_name(input: &str) -> Result<String, &'static str> {
    let name = app_name(input);
    if name.is_empty() {
        return Err("Enter the name of the app: the part of its User-Agent before the \"/\".");
    }
    if name.len() > MAX_NAME {
        return Err("The name is too long (at most 80 characters).");
    }
    // A header the server can read as text is plain ASCII, so an entry with
    // anything else could never match.
    if !name.bytes().all(|b| (0x20..0x7f).contains(&b)) {
        return Err("The name may only use plain characters (no umlauts).");
    }
    Ok(name.to_owned())
}

/// Attempts an entry refused since the start (in memory only).
#[derive(Debug, Default, Clone, Copy, PartialEq)]
pub struct Refused {
    pub count: u64,
    pub last_ms: u64,
    logged_ms: u64,
}

/// One connection held in the honeypot.
#[derive(Debug, Clone, serde::Serialize)]
pub struct Trapped {
    /// The entry that sent it there.
    pub name: String,
    pub agent: String,
    pub remote_addr: String,
    pub since_ms: u64,
    pub login: Option<Login>,
    pub issis: Vec<u32>,
    /// Its entry in the attempts.
    #[serde(skip)]
    pub attempt: u64,
}

/// The live `[blocked_apps]` list.
pub struct AppBlock {
    names: std::sync::RwLock<Vec<String>>,
    honeypot: std::sync::atomic::AtomicBool,
    /// Keyed by the lower-case name.
    refused: std::sync::Mutex<HashMap<String, Refused>>,
    trapped: std::sync::Mutex<HashMap<uuid::Uuid, Trapped>>,
    /// Newest first.
    attempts: std::sync::Mutex<VecDeque<Attempt>>,
    next_attempt: std::sync::atomic::AtomicU64,
    /// Honeypot session token -> when, and the login given on its discovery.
    logins: std::sync::Mutex<HashMap<String, (u64, Login)>>,
    /// Bumped on every change; open sessions wait on it (`until_refused`,
    /// `until_released`).
    rev: tokio::sync::watch::Sender<u64>,
}

impl AppBlock {
    /// The list from the config file. An entry that is not a valid name, or a
    /// second one for the same app, is left out with a warning.
    pub fn from_config(cfg: &crate::config::BlockedAppsConfig) -> Self {
        let mut names: Vec<String> = Vec::new();
        for raw in &cfg.user_agents {
            match entry_name(raw) {
                Ok(n) if !names.iter().any(|x| x.eq_ignore_ascii_case(&n)) && names.len() < MAX_ENTRIES => names.push(n),
                Ok(_) => tracing::warn!(entry = %raw, "[blocked_apps]: entry left out (listed twice, or more than {MAX_ENTRIES})"),
                Err(why) => tracing::warn!(entry = %raw, why, "[blocked_apps]: entry left out"),
            }
        }
        Self {
            names: std::sync::RwLock::new(names),
            honeypot: std::sync::atomic::AtomicBool::new(cfg.honeypot),
            refused: Default::default(),
            trapped: Default::default(),
            attempts: Default::default(),
            next_attempt: Default::default(),
            logins: Default::default(),
            rev: tokio::sync::watch::channel(0).0,
        }
    }

    /// The list as saved in `[blocked_apps]`.
    pub fn config(&self) -> crate::config::BlockedAppsConfig {
        crate::config::BlockedAppsConfig { user_agents: self.list(), honeypot: self.honeypot() }
    }

    /// Whether a blocked app goes to the honeypot (else it gets `403`).
    pub fn honeypot(&self) -> bool {
        self.honeypot.load(std::sync::atomic::Ordering::SeqCst)
    }

    /// Switches the honeypot; whether that changed anything. Switched off, the
    /// connections in it close (and get `403` when they come back).
    pub fn set_honeypot(&self, on: bool) -> bool {
        let changed = self.honeypot.swap(on, std::sync::atomic::Ordering::SeqCst) != on;
        if changed {
            self.rev.send_modify(|v| *v += 1);
        }
        changed
    }

    /// The entries, in the order they were added.
    pub fn list(&self) -> Vec<String> {
        self.names.read().map(|n| n.clone()).unwrap_or_default()
    }

    /// The entry that refuses a connection with this `User-Agent`, if any.
    /// No `User-Agent`, or one without a name, is never refused.
    pub fn refuses(&self, agent: Option<&str>) -> Option<String> {
        let name = app_name(agent?);
        if name.is_empty() {
            return None;
        }
        self.names.read().ok()?.iter().find(|n| n.eq_ignore_ascii_case(name)).cloned()
    }

    /// Adds (`true`) or removes an app; `Ok(true)` when the list changed.
    /// Open sessions are told at once, so one of an added app closes.
    pub fn set(&self, input: &str, blocked: bool) -> Result<bool, &'static str> {
        let name = entry_name(input)?;
        let changed = {
            let Ok(mut names) = self.names.write() else { return Ok(false) };
            let at = names.iter().position(|n| n.eq_ignore_ascii_case(&name));
            match (blocked, at) {
                (true, None) if names.len() >= MAX_ENTRIES => return Err("The list is full (at most 200 apps)."),
                (true, None) => { names.push(name.clone()); true }
                (false, Some(i)) => { names.remove(i); true }
                _ => false,
            }
        };
        if changed {
            if !blocked {
                if let Ok(mut r) = self.refused.lock() { r.remove(&name.to_ascii_lowercase()); }
            }
            self.rev.send_modify(|v| *v += 1);
        }
        Ok(changed)
    }

    /// A receiver that sees every change of the list.
    pub fn subscribe(&self) -> tokio::sync::watch::Receiver<u64> {
        self.rev.subscribe()
    }

    /// Counts a refused attempt of `entry`; `Some(count)` when it is worth a
    /// log line (the first one, then at most once a minute).
    pub fn note_refused(&self, entry: &str, now_ms: u64) -> Option<u64> {
        let mut r = self.refused.lock().ok()?;
        let e = r.entry(entry.to_ascii_lowercase()).or_default();
        e.count += 1;
        e.last_ms = now_ms;
        if e.count == 1 || now_ms.saturating_sub(e.logged_ms) >= LOG_EVERY_MS {
            e.logged_ms = now_ms;
            Some(e.count)
        } else {
            None
        }
    }

    /// Refused attempts of `entry` since the start.
    pub fn refused(&self, entry: &str) -> Refused {
        self.refused.lock().ok().and_then(|r| r.get(&entry.to_ascii_lowercase()).copied()).unwrap_or_default()
    }

    /// Keeps an attempt for the card and returns its id. A refused or
    /// honeypot attempt is counted, and logged at most once a minute per app;
    /// a dropped connection is only kept.
    #[allow(clippy::too_many_arguments)]
    pub fn record(&self, name: &str, agent: &str, remote_addr: std::net::SocketAddr, login: Option<Login>, issis: Vec<u32>, outcome: &'static str, now_ms: u64) -> u64 {
        let id = self.next_attempt.fetch_add(1, std::sync::atomic::Ordering::SeqCst) + 1;
        if outcome != "dropped" {
            if let Some(count) = self.note_refused(name, now_ms) {
                let (who, how) = login.as_ref().map(|l| (l.name.as_str(), l.state)).unwrap_or_default();
                if outcome == "honeypot" {
                    tracing::warn!(app = %name, user_agent = agent, %remote_addr, login = who, login_state = how, attempts = count, "Brew connection of a blocked app sent to the honeypot");
                } else {
                    tracing::warn!(app = %name, user_agent = agent, %remote_addr, login = who, login_state = how, attempts = count, "Brew connection refused: app blocked on Server settings");
                }
            }
        }
        if let Ok(mut a) = self.attempts.lock() {
            a.push_front(Attempt { id, at_ms: now_ms, name: name.to_owned(), agent: agent.to_owned(), remote_addr: remote_addr.ip().to_string(), login, issis, outcome });
            a.truncate(MAX_ATTEMPTS);
        }
        id
    }

    /// The attempts kept, newest first.
    pub fn attempts(&self) -> Vec<Attempt> {
        self.attempts.lock().map(|a| a.iter().cloned().collect()).unwrap_or_default()
    }

    /// Keeps the login a blocked app gave on its discovery GET for the
    /// honeypot session path it was handed.
    pub fn hold_login(&self, token: String, login: Login, now_ms: u64) {
        let Ok(mut m) = self.logins.lock() else { return };
        m.retain(|_, (at, _)| now_ms.saturating_sub(*at) < LOGIN_TTL_MS);
        if m.len() < MAX_LOGINS {
            m.insert(token, (now_ms, login));
        }
    }

    /// The login kept for a honeypot session path, once.
    pub fn take_login(&self, token: &str, now_ms: u64) -> Option<Login> {
        let (at, login) = self.logins.lock().ok()?.remove(token)?;
        (now_ms.saturating_sub(at) < LOGIN_TTL_MS).then_some(login)
    }

    /// An ISSI a connection in the honeypot registered or affiliated.
    pub fn note_issi(&self, id: uuid::Uuid, issi: u32) {
        if issi == 0 || issi > 0xFF_FFFF {
            return;
        }
        let attempt = {
            let Ok(mut m) = self.trapped.lock() else { return };
            let Some(t) = m.get_mut(&id) else { return };
            if t.issis.contains(&issi) || t.issis.len() >= MAX_ISSIS {
                return;
            }
            t.issis.push(issi);
            t.attempt
        };
        if let Ok(mut a) = self.attempts.lock() {
            if let Some(e) = a.iter_mut().find(|e| e.id == attempt) {
                if !e.issis.contains(&issi) && e.issis.len() < MAX_ISSIS {
                    e.issis.push(issi);
                }
            }
        }
    }

    /// Takes a connection into the honeypot; `false` when it is full.
    pub fn trap(&self, id: uuid::Uuid, t: Trapped) -> bool {
        let Ok(mut m) = self.trapped.lock() else { return false };
        if m.len() >= MAX_TRAPPED {
            return false;
        }
        m.insert(id, t);
        true
    }

    pub fn release(&self, id: uuid::Uuid) {
        if let Ok(mut m) = self.trapped.lock() {
            m.remove(&id);
        }
    }

    /// The connections in the honeypot, oldest first.
    pub fn trapped(&self) -> Vec<Trapped> {
        let mut v: Vec<Trapped> = self.trapped.lock().map(|m| m.values().cloned().collect()).unwrap_or_default();
        v.sort_by_key(|t| t.since_ms);
        v
    }

    /// Whether there is room in the honeypot for one more connection.
    pub fn has_room(&self) -> bool {
        self.trapped.lock().is_ok_and(|m| m.len() < MAX_TRAPPED)
    }
}

/// What to do with a Brew request.
#[derive(Debug, Clone, PartialEq)]
pub enum Verdict {
    /// Not blocked: as usual.
    Admit,
    /// Blocked by this entry: into the honeypot.
    Trap(String),
    /// Blocked by this entry: `403` (honeypot off, or full).
    Refuse(String),
}

/// Resolves with the entry once an entry refuses `agent`, which happens when
/// it is added while the session runs. Never for a session without a
/// `User-Agent`.
pub async fn until_refused(state: &AppState, rx: &mut tokio::sync::watch::Receiver<u64>, agent: Option<&str>) -> String {
    loop {
        if agent.is_none() || rx.changed().await.is_err() {
            std::future::pending::<()>().await;
        }
        if let Some(entry) = state.app_block.refuses(agent) {
            return entry;
        }
    }
}

/// Resolves once a honeypot connection with `agent` should end: its entry
/// was removed, or the honeypot was switched off.
pub async fn until_released(state: &AppState, rx: &mut tokio::sync::watch::Receiver<u64>, agent: &str) {
    loop {
        if rx.changed().await.is_err() {
            std::future::pending::<()>().await;
        }
        if !state.app_block.honeypot() || state.app_block.refuses(Some(agent)).is_none() {
            return;
        }
    }
}

/// What a refused app gets: `403`, the same on the discovery GET and on the
/// upgrade.
pub fn forbidden() -> Response {
    (StatusCode::FORBIDDEN, [(axum::http::header::CONTENT_TYPE, "text/plain")], "This app is not allowed on this server\n").into_response()
}

/// What to do with a Brew request from `agent`.
pub fn verdict(state: &AppState, agent: Option<&str>) -> Verdict {
    let Some(entry) = state.app_block.refuses(agent) else { return Verdict::Admit };
    if state.app_block.honeypot() && state.app_block.has_room() { Verdict::Trap(entry) } else { Verdict::Refuse(entry) }
}

/// `403` for a blocked app, kept as an attempt with the login it gave.
pub fn refuse(state: &AppState, entry: &str, agent: Option<&str>, remote_addr: std::net::SocketAddr, login: Option<Login>) -> Response {
    state.app_block.record(entry, agent.unwrap_or_default(), remote_addr, login, Vec::new(), "refused", crate::telemetry::now_ms());
    forbidden()
}

/// One app as connected right now, for the Server settings page.
#[derive(Debug, Default, serde::Serialize)]
struct Connected {
    name: String,
    blocked: bool,
    stations: usize,
    terminals: usize,
    peers: usize,
    /// The full `User-Agent`s seen, at most a few.
    agents: Vec<String>,
}

/// The apps connected right now, by name (case ignored), most connections first.
async fn connected(state: &AppState) -> Vec<Connected> {
    use crate::state::ClientMode;
    let inner = state.inner.read().await;
    let mut by: BTreeMap<String, Connected> = BTreeMap::new();
    for (id, agent) in &inner.client_agents {
        let name = app_name(agent);
        if name.is_empty() {
            continue;
        }
        let Some(client) = inner.clients.get(id) else { continue };
        let c = by.entry(name.to_ascii_lowercase()).or_insert_with(|| Connected { name: name.to_owned(), ..Default::default() });
        match client.mode {
            ClientMode::Basestation => c.stations += 1,
            ClientMode::Terminal => c.terminals += 1,
            ClientMode::Peer | ClientMode::Network => c.peers += 1,
        }
        if c.agents.len() < 5 && !c.agents.contains(agent) {
            c.agents.push(agent.clone());
        }
    }
    drop(inner);
    let mut list: Vec<Connected> = by.into_values().collect();
    for c in &mut list {
        c.blocked = state.app_block.refuses(Some(&c.name)).is_some();
        c.agents.sort();
    }
    list.sort_by(|a, b| (b.stations + b.terminals + b.peers).cmp(&(a.stations + a.terminals + a.peers)).then_with(|| a.name.to_ascii_lowercase().cmp(&b.name.to_ascii_lowercase())));
    list
}

/// `GET /api/config/blocked-apps`: the list with what each entry refused
/// since the start, and the apps connected right now.
pub async fn api_get(State(state): State<Arc<AppState>>) -> Json<serde_json::Value> {
    let trapped = state.app_block.trapped();
    let attempts = state.app_block.attempts();
    let entries: Vec<serde_json::Value> = state.app_block.list().into_iter().map(|name| {
        let r = state.app_block.refused(&name);
        let now = trapped.iter().filter(|t| t.name.eq_ignore_ascii_case(&name)).count();
        // Who used it, from the attempts kept (newest first, a few each).
        let mut logins: Vec<&str> = Vec::new();
        let mut issis: Vec<u32> = Vec::new();
        for a in attempts.iter().filter(|a| a.name.eq_ignore_ascii_case(&name)) {
            if let Some(l) = &a.login {
                if !logins.contains(&l.name.as_str()) && logins.len() < 10 { logins.push(&l.name); }
            }
            for i in &a.issis {
                if !issis.contains(i) && issis.len() < 10 { issis.push(*i); }
            }
        }
        serde_json::json!({ "name": name, "attempts": r.count, "last_attempt_ms": (r.count > 0).then_some(r.last_ms), "trapped": now, "logins": logins, "issis": issis })
    }).collect();
    Json(serde_json::json!({
        "honeypot": state.app_block.honeypot(),
        "max_trapped": MAX_TRAPPED,
        "entries": entries,
        "trapped": trapped,
        "attempts": attempts.iter().take(100).collect::<Vec<_>>(),
        "connected": connected(&state).await,
    }))
}

#[derive(Debug, serde::Deserialize)]
pub struct SetRequest {
    pub name: String,
    pub blocked: bool,
}

/// `POST /api/config/blocked-apps` `{name, blocked}`: adds or removes an app.
/// Applied at once (open connections of an added app close) and written to
/// the config file without a restart. Admins only.
pub async fn api_set(State(state): State<Arc<AppState>>, headers: HeaderMap, Json(req): Json<SetRequest>) -> Response {
    let who = crate::dashboard::access(&state, &headers);
    if !who.admin {
        return (StatusCode::FORBIDDEN, "Only admins may change the blocked apps").into_response();
    }
    let name = match entry_name(&req.name) {
        Ok(n) => n,
        Err(why) => return (StatusCode::BAD_REQUEST, why).into_response(),
    };
    // Counted before the sessions close, for the answer.
    let open = if req.blocked {
        let inner = state.inner.read().await;
        inner.client_agents.values().filter(|a| app_name(a).eq_ignore_ascii_case(&name)).count()
    } else {
        0
    };
    let changed = match state.app_block.set(&name, req.blocked) {
        Ok(c) => c,
        Err(why) => return (StatusCode::BAD_REQUEST, why).into_response(),
    };
    let by = who.user.as_deref().unwrap_or("the dashboard");
    if changed {
        tracing::warn!(app = %name, blocked = req.blocked, by, closed = open, "blocked apps changed");
    }
    if let Err(r) = save(&state).await {
        return r;
    }
    Json(serde_json::json!({ "saved": true, "name": name, "changed": changed, "closed": open })).into_response()
}

#[derive(Debug, serde::Deserialize)]
pub struct HoneypotRequest {
    pub enabled: bool,
}

/// `POST /api/config/blocked-apps/honeypot` `{enabled}`: blocked apps to the
/// honeypot (on) or `403` (off). Applied at once, saved without a restart.
pub async fn api_honeypot(State(state): State<Arc<AppState>>, headers: HeaderMap, Json(req): Json<HoneypotRequest>) -> Response {
    let who = crate::dashboard::access(&state, &headers);
    if !who.admin {
        return (StatusCode::FORBIDDEN, "Only admins may change the blocked apps").into_response();
    }
    if state.app_block.set_honeypot(req.enabled) {
        tracing::warn!(honeypot = req.enabled, by = who.user.as_deref().unwrap_or("the dashboard"), "blocked apps: honeypot switched");
    }
    if let Err(r) = save(&state).await {
        return r;
    }
    Json(serde_json::json!({ "saved": true, "honeypot": req.enabled })).into_response()
}

/// Writes the config file with the live list, without the restart a config
/// change would otherwise bring.
async fn save(state: &Arc<AppState>) -> Result<(), Response> {
    let cfg = state.config_snapshot();
    crate::CONFIG_WRITE_APPLIED_LIVE.store(true, std::sync::atomic::Ordering::SeqCst);
    if let Err(e) = crate::dashboard::save_config(state, &cfg).await {
        crate::CONFIG_WRITE_APPLIED_LIVE.store(false, std::sync::atomic::Ordering::SeqCst);
        return Err((StatusCode::INTERNAL_SERVER_ERROR, format!("applied, but saving the config file failed: {e}")).into_response());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn block(list: &[&str]) -> AppBlock {
        AppBlock::from_config(&crate::config::BlockedAppsConfig { user_agents: list.iter().map(|s| s.to_string()).collect(), honeypot: true })
    }

    #[test]
    fn the_name_is_the_part_before_the_slash() {
        assert_eq!(app_name("TetraTerminal/1.4.2"), "TetraTerminal");
        assert_eq!(app_name("Bost FlowStation/v0.7.9-abc (Linux)"), "Bost FlowStation");
        assert_eq!(app_name("  TMO-Austria Infra 1.0 "), "TMO-Austria Infra 1.0");
        assert_eq!(app_name("/1.0"), "");
        assert_eq!(entry_name(" TetraTerminal/ ").unwrap(), "TetraTerminal");
        assert_eq!(entry_name("TetraTerminal/1.4.2 (Android 14)").unwrap(), "TetraTerminal");
        assert!(entry_name("/1.2").is_err());
        assert!(entry_name("  ").is_err());
        assert!(entry_name("Tetra\u{e4}pp").is_err());
        assert!(entry_name("A\r\nX-Evil: 1").is_err());
        assert!(entry_name(&"x".repeat(MAX_NAME + 1)).is_err());
        assert!(entry_name(&"x".repeat(MAX_NAME)).is_ok());
    }

    #[test]
    fn every_version_of_a_listed_app_is_refused_and_nothing_else() {
        let b = block(&["TetraTerminal"]);
        for ua in ["TetraTerminal/1.4.2", "tetraterminal/2.0", "TetraTerminal", " TetraTerminal /9 (iOS)"] {
            assert_eq!(b.refuses(Some(ua)).as_deref(), Some("TetraTerminal"), "{ua}");
        }
        for ua in ["TetraTerminalPro/1.0", "TetraDispatch/1.0.0", "Bost FlowStation/v0.7.9", "My TetraTerminal/1", ""] {
            assert_eq!(b.refuses(Some(ua)), None, "{ua}");
        }
        assert_eq!(b.refuses(None), None);
    }

    #[test]
    fn the_list_is_edited_live_without_doubles() {
        let b = block(&["TetraTerminal/1.0", "tetraterminal", "", "Bad\u{e4}"]);
        assert_eq!(b.list(), vec!["TetraTerminal"]);
        let mut rx = b.subscribe();
        assert_eq!(b.set("TetraDispatch/1.0.0", true), Ok(true));
        assert!(rx.has_changed().unwrap());
        rx.mark_unchanged();
        assert_eq!(b.set("tetradispatch", true), Ok(false), "same app, other case");
        assert!(!rx.has_changed().unwrap(), "no change, no wake-up");
        assert_eq!(b.list(), vec!["TetraTerminal", "TetraDispatch"]);
        assert!(b.refuses(Some("TetraDispatch/2.1")).is_some());
        assert_eq!(b.set("TETRATERMINAL", false), Ok(true));
        assert_eq!(b.list(), vec!["TetraDispatch"]);
        assert!(b.refuses(Some("TetraTerminal/1.4.2")).is_none());
        assert_eq!(b.set("TetraTerminal", false), Ok(false));
        assert!(b.set("", true).is_err());
    }

    #[test]
    fn refused_attempts_are_counted_and_logged_once_a_minute() {
        let b = block(&["TetraTerminal"]);
        assert_eq!(b.note_refused("TetraTerminal", 1_000), Some(1));
        assert_eq!(b.note_refused("tetraterminal", 5_000), None);
        assert_eq!(b.note_refused("TetraTerminal", 61_000), Some(3));
        let r = b.refused("TetraTerminal");
        assert_eq!((r.count, r.last_ms), (3, 61_000));
        // Removing the entry forgets its count.
        b.set("TetraTerminal", false).unwrap();
        assert_eq!(b.refused("TetraTerminal").count, 0);
    }

    #[test]
    fn attempts_keep_the_login_and_the_issis() {
        let b = block(&["TetraTerminal"]);
        let addr: std::net::SocketAddr = "192.0.2.7:4000".parse().unwrap();
        let login = Login { name: "2320972".into(), state: "wrong password" };
        b.hold_login("tok".into(), login.clone(), 1_000);
        assert_eq!(b.take_login("tok", 2_000), Some(login.clone()));
        assert_eq!(b.take_login("tok", 2_000), None, "a session path is good once");
        b.hold_login("old".into(), login.clone(), 1_000);
        assert_eq!(b.take_login("old", 1_000 + LOGIN_TTL_MS), None, "and only for a minute");

        let id = uuid::Uuid::new_v4();
        let attempt = b.record("TetraTerminal", "TetraTerminal/1.4.2", addr, Some(login.clone()), Vec::new(), "honeypot", 5_000);
        assert!(b.trap(id, Trapped { name: "TetraTerminal".into(), agent: "TetraTerminal/1.4.2".into(), remote_addr: addr.to_string(), since_ms: 5_000, login: Some(login.clone()), issis: Vec::new(), attempt }));
        for issi in [2320972, 2320972, 0, 0x100_0000, 2320973] {
            b.note_issi(id, issi);
        }
        assert_eq!(b.trapped()[0].issis, vec![2320972, 2320973]);
        b.record("TetraTerminal", "TetraTerminal/1.4.2", addr, None, vec![2320974], "dropped", 6_000);
        let a = b.attempts();
        assert_eq!(a.len(), 2);
        assert_eq!((a[0].outcome, a[0].issis.clone(), a[0].login.clone()), ("dropped", vec![2320974], None));
        assert_eq!((a[1].outcome, a[1].issis.clone(), a[1].login.clone(), a[1].remote_addr.as_str()), ("honeypot", vec![2320972, 2320973], Some(login), "192.0.2.7"));
        // A drop is no attempt of the app: not counted.
        assert_eq!(b.refused("TetraTerminal").count, 1);
        for n in 0..MAX_ATTEMPTS as u64 + 5 {
            b.record("TetraTerminal", "TetraTerminal/1", addr, None, Vec::new(), "refused", 7_000 + n);
        }
        assert_eq!(b.attempts().len(), MAX_ATTEMPTS, "only the newest are kept");
    }

    #[test]
    fn the_list_is_saved_with_the_config_and_read_back() {
        let mut c = crate::config::Config::default();
        c.storage.enabled = false;
        c.sms_center.enabled = false;
        // Unused: nothing written, so a config file stays as it was.
        assert!(!c.to_toml_pretty().unwrap().contains("blocked_apps"));
        c.blocked_apps.user_agents = vec!["TetraTerminal".into()];
        let state = AppState::new(c, "test.toml".into()).0;
        state.app_block.set("TetraDispatch/1.0.0", true).unwrap();
        let text = state.config_snapshot().to_toml_pretty().unwrap();
        let back = crate::config::Config::parse(&text).unwrap();
        assert_eq!(back.blocked_apps.user_agents, vec!["TetraTerminal", "TetraDispatch"]);
        // An old config without the section loads with nothing blocked.
        assert!(crate::config::Config::parse("").unwrap().blocked_apps.user_agents.is_empty());
    }
}
