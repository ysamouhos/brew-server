//! Software update and restart of this server from the dashboard.
//!
//! The server runs without rights on its host (a container, or a service
//! user), so it cannot pull, rebuild or restart itself. A helper on the host
//! does that: `update.sh --install-button` sets up a systemd path unit that
//! watches the directory `brew-update/` in the server's working directory.
//!
//! The server only ever writes two small files there:
//!
//! - `request`: one word, `check`, `update` or `restart`;
//! - `settings.json`: how often the helper looks for a new version and which
//!   of the sources allowed on the host it follows.
//!
//! The helper answers with `status.json` (what runs, what is available, how
//! the last run ended, the allowed sources) and `log.txt` (the last run).
//! Which repositories may be used is decided on the host only
//! (`update.sh --add-source`); the dashboard chooses among them.

use std::{
    path::{Path, PathBuf},
    sync::Arc,
    time::{SystemTime, UNIX_EPOCH},
};

use axum::{
    extract::State,
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Response},
    Json,
};

use crate::state::AppState;

/// The directory shared with the helper, in the working directory.
pub const DIR: &str = "brew-update";
/// Check intervals offered (hours; 0 = never).
pub const INTERVALS: &[u32] = &[0, 1, 6, 12, 24];
const DEFAULT_HOURS: u32 = 6;
/// At most this much of the log is sent to the browser.
const LOG_TAIL: usize = 12 * 1024;

fn now_ms() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_millis() as u64).unwrap_or(0)
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Settings {
    #[serde(default = "default_hours")]
    pub check_hours: u32,
    /// Name of the source to follow ("" = the one the host uses now).
    #[serde(default)]
    pub source: String,
}

fn default_hours() -> u32 {
    DEFAULT_HOURS
}

impl Default for Settings {
    fn default() -> Self {
        Self { check_hours: DEFAULT_HOURS, source: String::new() }
    }
}

pub fn read_settings(dir: &Path) -> Settings {
    std::fs::read_to_string(dir.join("settings.json")).ok().and_then(|s| serde_json::from_str(&s).ok()).unwrap_or_default()
}

/// The helper's status, if the helper is set up (it writes `"helper":1`).
pub fn read_status(dir: &Path) -> Option<serde_json::Value> {
    let v: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(dir.join("status.json")).ok()?).ok()?;
    (v.get("helper").and_then(|h| h.as_u64()) == Some(1)).then_some(v)
}

/// The request not yet picked up by the helper, with its age in ms.
pub fn pending(dir: &Path) -> Option<(String, u64)> {
    let p = dir.join("request");
    let word = std::fs::read_to_string(&p).ok()?.trim().to_string();
    let age = std::fs::metadata(&p).and_then(|m| m.modified()).ok().and_then(|t| t.elapsed().ok()).map(|d| d.as_millis() as u64).unwrap_or(0);
    Some((word, age))
}

fn log_tail(dir: &Path) -> String {
    let Ok(bytes) = std::fs::read(dir.join("log.txt")) else { return String::new() };
    let from = bytes.len().saturating_sub(LOG_TAIL);
    let text = String::from_utf8_lossy(&bytes[from..]).into_owned();
    // Start at a whole line when the head was cut off.
    match (from > 0, text.find('\n')) {
        (true, Some(i)) => text[i + 1..].to_string(),
        _ => text,
    }
}

/// Crates a build compiles: the packages of `Cargo.lock` without the ones for
/// other platforms (Windows, wasm), so `Compiling` lines can be counted against it.
fn crates_to_build() -> usize {
    static N: std::sync::LazyLock<usize> = std::sync::LazyLock::new(|| {
        include_str!("../Cargo.lock").lines().filter_map(|l| l.strip_prefix("name = \"")).filter(|n| {
            !["windows", "winapi", "wasm", "js-sys", "web-sys", "wasi"].iter().any(|p| n.starts_with(p))
        }).count().max(1)
    });
    *N
}

/// How far an update run is, from the steps `update.sh` writes into its log
/// (`==> Fetching`, `==> Building`, ...) and, while it builds, the crates
/// compiled so far. A guess for the bar on the card: at most 97 % while it
/// compiles, 100 % once the build is done (restart and check run at 100 %).
pub fn update_progress(log: &str, crates: usize) -> (&'static str, u32) {
    let mut stage = ("Starting", 2u32);
    let mut compiled = 0usize;
    let mut built = false;
    for raw in log.lines() {
        // Without the colour codes the script puts around "==>".
        let mut l = String::with_capacity(raw.len());
        let mut esc = false;
        for c in raw.chars() {
            if esc { esc = !c.is_ascii_alphabetic(); } else if c == '\x1b' { esc = true; } else { l.push(c); }
        }
        if let Some(i) = l.find("==> ") {
            let t = &l[i + 4..];
            stage = if t.starts_with("Fetching") { ("Fetching", 5) }
                else if t.starts_with("Updating the checkout") { ("Updating the checkout", 8) }
                else if t.starts_with("Backing up") { ("Backing up", 10) }
                else if t.starts_with("Building") { compiled = 0; built = false; ("Building", 12) }
                else if t.starts_with("Restarting") { ("Restarting", 100) }
                else if t.starts_with("Checking that the server comes up") { ("Checking that the server comes up", 100) }
                else if t.starts_with("Rolling back") { ("Rolling back", 100) }
                else { stage };
        } else if stage.0 == "Building" && l.contains("Compiling ") {
            compiled += 1;
        } else if stage.0 == "Building" && l.contains("Finished ") && l.contains("release") {
            built = true;
        }
    }
    if stage.0 == "Building" {
        // 12 % at the start of the build, up to 97 % by the crates compiled, 100 % when it is done.
        stage.1 = if built { 100 } else { 12 + (85 * compiled.min(crates) / crates.max(1)) as u32 };
    }
    (stage.0, stage.1.min(100))
}

fn write_atomic(dir: &Path, name: &str, content: &str) -> std::io::Result<()> {
    let tmp = dir.join(format!("{name}.tmp"));
    std::fs::write(&tmp, content)?;
    std::fs::rename(tmp, dir.join(name))
}

/// What the dashboard shows (`GET /api/update`).
pub fn snapshot(dir: &Path) -> serde_json::Value {
    let status = read_status(dir);
    let pending = pending(dir);
    // While an update runs: its stage and a guess in %, from the whole log.
    let updating = status.as_ref().is_some_and(|s| s["state"] == "running" && s["action"] == "update");
    let progress = updating.then(|| {
        let log = std::fs::read(dir.join("log.txt")).map(|b| String::from_utf8_lossy(&b).into_owned()).unwrap_or_default();
        let (stage, percent) = update_progress(&log, crates_to_build());
        serde_json::json!({ "stage": stage, "percent": percent })
    });
    serde_json::json!({
        "version": env!("CARGO_PKG_VERSION"),
        "helper": status.is_some(),
        "status": status,
        "pending": pending.as_ref().map(|p| &p.0),
        "pending_ms": pending.as_ref().map(|p| p.1),
        "settings": read_settings(dir),
        "intervals": INTERVALS,
        "log": log_tail(dir),
        "progress": progress,
        "now_ms": now_ms(),
    })
}

#[derive(Debug, PartialEq)]
pub enum Refused {
    /// Not one of check / update / restart.
    BadAction,
    /// `update.sh --install-button` was not run on the host.
    NoHelper,
    /// A run is going on or a request is waiting.
    Busy,
    Io(String),
}

/// Asks the helper for `action`.
pub fn request(dir: &Path, action: &str) -> Result<(), Refused> {
    if !matches!(action, "check" | "update" | "restart") {
        return Err(Refused::BadAction);
    }
    let Some(status) = read_status(dir) else { return Err(Refused::NoHelper) };
    // A request left over from a helper that is gone (older than 2 min) may be replaced.
    if pending(dir).is_some_and(|(_, age)| age < 120_000) {
        return Err(Refused::Busy);
    }
    // "running" for more than an hour: the run died (reboot in the middle); let a new one start.
    let started = status.get("started_ms").and_then(|v| v.as_u64()).unwrap_or(0);
    if status.get("state").and_then(|s| s.as_str()) == Some("running") && now_ms().saturating_sub(started) < 3_600_000 {
        return Err(Refused::Busy);
    }
    write_atomic(dir, "request", action).map_err(|e| Refused::Io(e.to_string()))
}

/// Saves the check interval and the source. The source must be one the
/// helper lists (allowed on the host), or "" to leave it as it is.
pub fn save_settings(dir: &Path, new: &Settings) -> Result<(), String> {
    if !INTERVALS.contains(&new.check_hours) {
        return Err(format!("check interval must be one of {INTERVALS:?} hours"));
    }
    let Some(status) = read_status(dir) else {
        return Err("the update helper is not set up on the host".into());
    };
    if !new.source.is_empty() {
        let known = status.get("sources").and_then(|s| s.as_array()).is_some_and(|l| l.iter().any(|s| s.get("name").and_then(|n| n.as_str()) == Some(new.source.as_str())));
        if !known {
            return Err(format!("'{}' is not an update source allowed on the host (update.sh --add-source)", new.source));
        }
    }
    write_atomic(dir, "settings.json", &serde_json::to_string(new).unwrap_or_default()).map_err(|e| format!("cannot save: {e}"))
}

fn dir() -> PathBuf {
    PathBuf::from(DIR)
}

/// The caller, if it may update and restart the server.
fn may(state: &Arc<AppState>, headers: &HeaderMap) -> Option<crate::dash_users::Access> {
    Some(crate::dashboard::access(state, headers)).filter(|who| who.manages_server())
}

fn forbidden() -> Response {
    (StatusCode::FORBIDDEN, "Updating and restarting the server needs an admin or the right \"Server update & restart\"").into_response()
}

pub async fn api_get(State(state): State<Arc<AppState>>, headers: HeaderMap) -> Response {
    match may(&state, &headers) {
        Some(_) => Json(snapshot(&dir())).into_response(),
        None => forbidden(),
    }
}

#[derive(Debug, serde::Deserialize)]
pub struct ActionRequest {
    pub action: String,
}

pub async fn api_post(State(state): State<Arc<AppState>>, headers: HeaderMap, Json(req): Json<ActionRequest>) -> Response {
    let Some(who) = may(&state, &headers) else { return forbidden() };
    match request(&dir(), &req.action) {
        Ok(()) => {
            tracing::warn!(action = %req.action, by = who.user.as_deref().unwrap_or("the dashboard"), "server update helper: request from the dashboard");
            Json(snapshot(&dir())).into_response()
        }
        Err(Refused::BadAction) => (StatusCode::BAD_REQUEST, "action must be check, update or restart").into_response(),
        Err(Refused::NoHelper) => (StatusCode::CONFLICT, "The update helper is not set up on the host. Run once on the host: sudo ./update.sh --install-button").into_response(),
        Err(Refused::Busy) => (StatusCode::CONFLICT, "Another check, update or restart is still running").into_response(),
        Err(Refused::Io(e)) => (StatusCode::INTERNAL_SERVER_ERROR, format!("cannot write the request: {e}")).into_response(),
    }
}

/// Interval and source: admins only (the route is not in `dashboard::need`).
pub async fn api_settings(State(state): State<Arc<AppState>>, headers: HeaderMap, Json(req): Json<Settings>) -> Response {
    let who = crate::dashboard::access(&state, &headers);
    if !who.admin {
        return (StatusCode::FORBIDDEN, "Only admins may change the update settings").into_response();
    }
    // The source in use before: the one chosen here, else the one the host follows.
    let before = Some(read_settings(&dir()).source).filter(|s| !s.is_empty()).or_else(|| {
        read_status(&dir()).and_then(|s| s.get("source").and_then(|v| v.as_str()).map(str::to_string))
    });
    if let Err(e) = save_settings(&dir(), &req) {
        return (StatusCode::BAD_REQUEST, e).into_response();
    }
    tracing::warn!(check_hours = req.check_hours, source = %req.source, by = who.user.as_deref().unwrap_or("the dashboard"), "server update settings changed");
    // A new source: look at it right away, so the card shows what it holds.
    if !req.source.is_empty() && before.as_deref() != Some(req.source.as_str()) {
        let _ = request(&dir(), "check");
    }
    Json(snapshot(&dir())).into_response()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_update_run_shows_how_far_it_is() {
        let mut log = String::from("[2026-12-20 03:23:52 CET] update (asked by the dashboard)\n==> Found: docker install, checkout /opt/brew-server\n");
        assert_eq!(update_progress(&log, 100), ("Starting", 2));
        log += "\x1b[1m==>\x1b[0m Fetching brew-src-default/main (https://github.com/x/y.git)\n";
        assert_eq!(update_progress(&log, 100), ("Fetching", 5));
        log += "==> Updating the checkout to e09be90\n==> Backing up to /opt/b\n==> Building the new image (this takes a few minutes)\n";
        assert_eq!(update_progress(&log, 100), ("Building", 12));
        for n in 0..50 { log += &format!("#9 12.3    Compiling crate{n} v1.0.0\n"); }
        assert_eq!(update_progress(&log, 100), ("Building", 54), "half of the crates: half of the build");
        log += "#9 99.0     Finished `release` profile [optimized] target(s) in 1m 39s\n";
        assert_eq!(update_progress(&log, 100), ("Building", 100), "built: full bar before the restart");
        log += "==> Restarting brew-server\n";
        assert_eq!(update_progress(&log, 100), ("Restarting", 100));
        log += "==> Checking that the server comes up (up to 60s)\n";
        assert_eq!(update_progress(&log, 100), ("Checking that the server comes up", 100));
        // More crates than expected stay below a full bar until the build is done.
        let many = "==> Building\n".to_string() + &"   Compiling x v1\n".repeat(500);
        assert_eq!(update_progress(&many, 100), ("Building", 97));
        assert!(crates_to_build() > 50, "counted from Cargo.lock");
    }

    fn tmp() -> PathBuf {
        let d = std::env::temp_dir().join(format!("brew-selfupd-{}", uuid::Uuid::new_v4().simple()));
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    const STATUS: &str = r#"{"helper":1,"mode":"docker","state":"ok","action":"check","message":"Update available.",
"started_ms":1,"finished_ms":2,"checked_ms":2,"current_version":"2.0.7","current_commit":"6810b5c",
"new_version":"2.0.8","new_commit":"34cfeed","available":true,"commits":["Update script"],"source":"default",
"sources":[{"name":"default","url":"https://example.org/a.git","branch":"main"},{"name":"fork","url":"https://example.org/b.git","branch":"main"}]}"#;

    #[test]
    fn without_the_helper_nothing_is_requested() {
        let d = tmp();
        assert_eq!(request(&d, "update"), Err(Refused::NoHelper));
        assert!(!d.join("request").exists());
        let s = snapshot(&d);
        assert_eq!(s["helper"], false);
        assert_eq!(s["settings"]["check_hours"], 6);
        // A status file that is not the helper's does not count.
        std::fs::write(d.join("status.json"), r#"{"state":"ok"}"#).unwrap();
        assert_eq!(request(&d, "update"), Err(Refused::NoHelper));
    }

    #[test]
    fn a_request_is_one_known_word_and_only_one_at_a_time() {
        let d = tmp();
        std::fs::write(d.join("status.json"), STATUS).unwrap();
        for bad in ["", "rm -rf /", "update;reboot", "UPDATE", "source"] {
            assert_eq!(request(&d, bad), Err(Refused::BadAction), "{bad}");
        }
        assert!(!d.join("request").exists());
        assert_eq!(request(&d, "update"), Ok(()));
        assert_eq!(std::fs::read_to_string(d.join("request")).unwrap(), "update");
        assert_eq!(request(&d, "restart"), Err(Refused::Busy), "the first one is not picked up yet");
        let s = snapshot(&d);
        assert_eq!(s["pending"], "update");
        assert_eq!(s["status"]["new_version"], "2.0.8");
        // Picked up, and the helper reports a run: still busy.
        std::fs::remove_file(d.join("request")).unwrap();
        let running = STATUS.replace(r#""state":"ok""#, r#""state":"running""#).replace(r#""started_ms":1"#, &format!(r#""started_ms":{}"#, now_ms()));
        std::fs::write(d.join("status.json"), running).unwrap();
        assert_eq!(request(&d, "check"), Err(Refused::Busy));
        // A run that "runs" since 1970 died; a new request goes through.
        std::fs::write(d.join("status.json"), STATUS.replace(r#""state":"ok""#, r#""state":"running""#)).unwrap();
        assert_eq!(request(&d, "check"), Ok(()));
    }

    #[test]
    fn settings_take_only_listed_intervals_and_allowed_sources() {
        let d = tmp();
        let s = Settings { check_hours: 12, source: "fork".into() };
        assert!(save_settings(&d, &s).is_err(), "no helper, nothing to choose from");
        std::fs::write(d.join("status.json"), STATUS).unwrap();
        assert_eq!(save_settings(&d, &s), Ok(()));
        assert_eq!(read_settings(&d), s);
        assert!(save_settings(&d, &Settings { check_hours: 5, source: String::new() }).is_err());
        let e = save_settings(&d, &Settings { check_hours: 6, source: "https://evil.example/x.git".into() }).unwrap_err();
        assert!(e.contains("not an update source allowed"), "{e}");
        assert_eq!(read_settings(&d), s, "a refused change leaves the file alone");
        assert_eq!(save_settings(&d, &Settings { check_hours: 0, source: String::new() }), Ok(()));
    }

    #[test]
    fn the_log_is_cut_to_its_tail_at_a_line() {
        let d = tmp();
        let mut log = String::new();
        for i in 0..2000 {
            log.push_str(&format!("line {i} of the build output\n"));
        }
        std::fs::write(d.join("log.txt"), &log).unwrap();
        let t = log_tail(&d);
        assert!(t.len() <= LOG_TAIL);
        assert!(t.starts_with("line "), "starts at a whole line: {}", &t[..20]);
        assert!(t.ends_with("line 1999 of the build output\n"));
    }
}
