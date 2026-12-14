//! Accounts page of the dashboard: the logins Basestations and terminals use
//! on the Brew, telemetry and control listeners, edited live (the next
//! connection uses them, no restart) and written to the config file.

use crate::state::{AppState, Users};
use axum::{
    extract::{Path, State},
    http::StatusCode,
    response::{IntoResponse, Response},
    Json,
};
use serde::{Deserialize, Serialize};
use std::{collections::BTreeMap, sync::Arc};

#[derive(Debug, Serialize, PartialEq)]
pub struct AccountView {
    pub username: String,
    pub brew: bool,
    pub telemetry: bool,
    pub control: bool,
    /// Free text such as the site name, sysop or relay call sign
    /// (`[bts_locations] name`).
    pub info: Option<String>,
    /// Position of the station, when entered.
    pub lat: Option<f64>,
    pub lon: Option<f64>,
    /// Map marker (`"tbs"` = tower), when set.
    pub icon: Option<String>,
    /// A station that moves: not recorded for the coverage map (`[coverage] mobile`).
    pub mobile: bool,
}

#[derive(Debug, Serialize)]
pub struct ServiceView {
    /// The listener runs (`enabled` in its config section).
    pub enabled: bool,
    /// No login is required: the list is empty (telemetry, control) or
    /// `[auth] enabled = false` (Brew).
    pub open: bool,
}

#[derive(Debug, Serialize)]
pub struct AccountsView {
    pub brew: ServiceView,
    pub telemetry: ServiceView,
    pub control: ServiceView,
    pub accounts: Vec<AccountView>,
}

#[derive(Debug, Deserialize)]
pub struct AccountRequest {
    pub username: String,
    /// Empty keeps the password the account already has on a service.
    #[serde(default)]
    pub password: String,
    pub brew: bool,
    pub telemetry: bool,
    pub control: bool,
    /// Info text; empty removes it.
    #[serde(default)]
    pub info: String,
    /// Position; both or neither.
    #[serde(default)]
    pub lat: Option<f64>,
    #[serde(default)]
    pub lon: Option<f64>,
    /// Map marker: `"tbs"` (tower), `"terminal"` or `"tmo"` / empty (station). Left out
    /// keeps what is set.
    #[serde(default)]
    pub icon: Option<String>,
    /// Mobile station (`[coverage] mobile`). Left out keeps what is set.
    #[serde(default)]
    pub mobile: Option<bool>,
}

const MAX_INFO: usize = 60;

fn read(u: &Users) -> std::collections::HashMap<String, String> {
    u.read().map(|m| m.clone()).unwrap_or_default()
}

fn view(state: &AppState) -> AccountsView {
    let (b, t, c) = (read(&state.logins.brew), read(&state.logins.telemetry), read(&state.logins.control));
    let mut all: BTreeMap<&String, AccountView> = BTreeMap::new();
    for (map, which) in [(&b, 0), (&t, 1), (&c, 2)] {
        for name in map.keys() {
            let a = all.entry(name).or_insert_with(|| AccountView { username: name.clone(), brew: false, telemetry: false, control: false, info: None, lat: None, lon: None, icon: None, mobile: false });
            match which { 0 => a.brew = true, 1 => a.telemetry = true, _ => a.control = true }
        }
    }
    if let Ok(locs) = state.locations.read() {
        for a in all.values_mut() {
            if let Some(l) = locs.get(&a.username) {
                a.info = Some(l.name.clone()).filter(|n| !n.is_empty());
                if crate::fedroute::valid_position(l.lat, l.lon) { (a.lat, a.lon) = (Some(l.lat), Some(l.lon)); }
                a.icon = l.icon.clone();
            }
        }
    }
    if let Ok(cov) = state.coverage_cfg.read() {
        for a in all.values_mut() { a.mobile = cov.is_mobile(&a.username); }
    }
    let cfg = &state.config;
    AccountsView {
        brew: ServiceView { enabled: true, open: !state.brew_auth_enabled() },
        telemetry: ServiceView { enabled: cfg.telemetry.enabled, open: t.is_empty() },
        control: ServiceView { enabled: cfg.control.enabled, open: c.is_empty() },
        accounts: all.into_values().collect(),
    }
}

/// Checks a request against the current lists; the error says what is wrong.
fn check(req: &AccountRequest, lists: [&std::collections::HashMap<String, String>; 3]) -> Result<(), String> {
    let name = &req.username;
    if name.is_empty() || name.len() > 64 || name.chars().any(|c| c == ':' || c.is_whitespace() || c.is_control()) {
        return Err("username: 1 to 64 characters, no spaces or ':'".into());
    }
    if !(req.brew || req.telemetry || req.control) {
        return Err("choose at least one of Brew, telemetry and control".into());
    }
    if req.brew && !crate::server::is_valid_brew_username(name) {
        return Err("a Brew login is the station's or terminal's number: 1 to 7 digits".into());
    }
    if req.info.chars().count() > MAX_INFO || req.info.chars().any(char::is_control) {
        return Err(format!("info: up to {MAX_INFO} characters"));
    }
    match (req.lat, req.lon) {
        (None, None) => {}
        (Some(lat), Some(lon)) if (-90.0..=90.0).contains(&lat) && (-180.0..=180.0).contains(&lon) && crate::fedroute::valid_position(lat, lon) => {}
        (Some(_), Some(_)) => return Err("position: latitude -90 to 90, longitude -180 to 180".into()),
        _ => return Err("position: enter both latitude and longitude, or neither".into()),
    }
    if req.icon.as_deref().is_some_and(|i| !matches!(i, "" | "tmo" | "tbs" | "terminal")) {
        return Err("map icon: tmo, tbs or terminal".into());
    }
    if req.password.chars().any(char::is_control) || req.password.len() > 128 {
        return Err("password: up to 128 characters, no control characters".into());
    }
    if req.password.is_empty() {
        let wanted = [req.brew, req.telemetry, req.control];
        if wanted.iter().zip(lists).any(|(w, l)| *w && !l.contains_key(name)) {
            return Err("enter a password (a new login needs one)".into());
        }
    }
    Ok(())
}

fn set(u: &Users, name: &str, want: bool, password: &str) {
    if let Ok(mut m) = u.write() {
        if !want {
            m.remove(name);
        } else if !password.is_empty() {
            m.insert(name.to_owned(), password.to_owned());
        }
    }
}

/// The login's `[bts_locations]` entry: info as its name, the position or
/// (0, 0) for none (never drawn on the map), the map icon (`None` keeps the
/// one set, `""`/`"tmo"` clears it). Nothing at all removes it.
fn set_location(state: &AppState, name: &str, info: &str, pos: Option<(f64, f64)>, icon: Option<&str>) {
    let Ok(mut locs) = state.locations.write() else { return };
    let icon = match icon {
        Some(i @ ("tbs" | "terminal")) => Some(i.to_owned()),
        Some(_) => None,
        None => locs.get(name).and_then(|l| l.icon.clone()),
    };
    if info.is_empty() && pos.is_none() && icon.is_none() {
        locs.remove(name);
        return;
    }
    let (lat, lon) = pos.unwrap_or((0.0, 0.0));
    locs.insert(name.to_owned(), crate::config::BtsLocationConfig { name: info.to_owned(), lat, lon, icon });
}

/// `GET /api/names`: login -> info text, for showing next to logins on the
/// Stations and Telemetry pages.
pub async fn names(State(state): State<Arc<AppState>>) -> Json<BTreeMap<String, String>> {
    let locs = state.locations.read().map(|l| l.clone()).unwrap_or_default();
    Json(locs.into_iter().filter(|(_, l)| !l.name.is_empty()).map(|(k, l)| (k, l.name)).collect())
}

async fn save(state: &Arc<AppState>) -> Result<(), String> {
    let cfg = state.config_snapshot();
    crate::CONFIG_WRITE_APPLIED_LIVE.store(true, std::sync::atomic::Ordering::SeqCst);
    let saved = crate::dashboard::save_config(state, &cfg).await;
    if saved.is_err() {
        crate::CONFIG_WRITE_APPLIED_LIVE.store(false, std::sync::atomic::Ordering::SeqCst);
    }
    saved.map_err(|e| format!("applied, but writing the config file failed: {e}"))
}

/// `GET /api/accounts` (admins).
pub async fn list(State(state): State<Arc<AppState>>) -> Json<AccountsView> {
    Json(view(&state))
}

/// `POST /api/accounts` (admins): adds a login or changes which services it
/// is on and its password. Applies to the next connection at once.
pub async fn upsert(State(state): State<Arc<AppState>>, Json(mut req): Json<AccountRequest>) -> Response {
    req.username = req.username.trim().to_owned();
    let l = &state.logins;
    let (b, t, c) = (read(&l.brew), read(&l.telemetry), read(&l.control));
    if let Err(e) = check(&req, [&b, &t, &c]) {
        return (StatusCode::BAD_REQUEST, e).into_response();
    }
    set(&l.brew, &req.username, req.brew, &req.password);
    set(&l.telemetry, &req.username, req.telemetry, &req.password);
    set(&l.control, &req.username, req.control, &req.password);
    if let Some(on) = req.mobile {
        let set = state.coverage_cfg.write().map_err(|_| "settings are locked".to_string()).and_then(|mut c| c.set_mobile(&req.username, on));
        if let Err(e) = set { return (StatusCode::BAD_REQUEST, e).into_response(); }
    }
    set_location(&state, &req.username, req.info.trim(), req.lat.zip(req.lon), req.icon.as_deref());
    tracing::warn!(user = %req.username, brew = req.brew, telemetry = req.telemetry, control = req.control, "login changed from the dashboard");
    match save(&state).await {
        Ok(()) => Json(view(&state)).into_response(),
        Err(e) => (StatusCode::INTERNAL_SERVER_ERROR, e).into_response(),
    }
}

#[derive(Debug, Deserialize)]
pub struct AuthRequest {
    pub enabled: bool,
}

/// `PUT /api/accounts/auth` (admins): `[auth] enabled`, whether stations and
/// apps need a Brew login. Applies to the next connection at once (no
/// restart; connected stations stay) and is written to the config file.
pub async fn set_auth(State(state): State<Arc<AppState>>, Json(req): Json<AuthRequest>) -> Response {
    let was = state.brew_auth.swap(req.enabled, std::sync::atomic::Ordering::SeqCst);
    if was != req.enabled {
        if req.enabled {
            tracing::warn!("Brew authentication switched on from the dashboard: stations and apps need a login");
        } else {
            tracing::warn!("Brew authentication switched OFF from the dashboard: any station or app can connect without a login");
        }
    }
    let cfg = state.config_snapshot();
    crate::CONFIG_WRITE_APPLIED_LIVE.store(true, std::sync::atomic::Ordering::SeqCst);
    match crate::dashboard::save_config(&state, &cfg).await {
        Ok(()) => Json(view(&state)).into_response(),
        Err(e) => {
            crate::CONFIG_WRITE_APPLIED_LIVE.store(false, std::sync::atomic::Ordering::SeqCst);
            (StatusCode::INTERNAL_SERVER_ERROR, format!("applied, but saving the config file failed: {e}")).into_response()
        }
    }
}

/// `DELETE /api/accounts/{username}` (admins): removes the login from all
/// three services. Connections already up stay until they reconnect.
pub async fn remove(State(state): State<Arc<AppState>>, Path(name): Path<String>) -> Response {
    let l = &state.logins;
    for u in [&l.brew, &l.telemetry, &l.control] {
        set(u, &name, false, "");
    }
    set_location(&state, &name, "", None, Some(""));
    if let Ok(mut c) = state.coverage_cfg.write() { let _ = c.set_mobile(&name, false); }
    tracing::warn!(user = %name, "login removed from the dashboard");
    match save(&state).await {
        Ok(()) => Json(view(&state)).into_response(),
        Err(e) => (StatusCode::INTERNAL_SERVER_ERROR, e).into_response(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    fn req(name: &str, pw: &str, b: bool, t: bool, c: bool) -> AccountRequest {
        AccountRequest { username: name.into(), password: pw.into(), brew: b, telemetry: t, control: c, info: String::new(), lat: None, lon: None, icon: None, mobile: None }
    }

    #[test]
    fn checks_name_password_and_services() {
        let empty = HashMap::new();
        let have = HashMap::from([("1000001".to_string(), "x".to_string())]);
        assert!(check(&req("1000001", "pw", true, true, true), [&empty, &empty, &empty]).is_ok());
        assert!(check(&req("100000001", "pw", true, false, false), [&empty, &empty, &empty]).is_err(), "Brew needs 1-7 digits");
        assert!(check(&req("100000001", "pw", false, true, true), [&empty, &empty, &empty]).is_ok());
        assert!(check(&req("a b", "pw", false, true, false), [&empty, &empty, &empty]).is_err());
        assert!(check(&req("1000001", "pw", false, false, false), [&empty, &empty, &empty]).is_err());
        assert!(check(&req("1000001", "", true, false, false), [&empty, &empty, &empty]).is_err(), "new login needs a password");
        assert!(check(&req("1000001", "", true, false, false), [&have, &empty, &empty]).is_ok(), "keeps the old one");
        assert!(check(&req("1000001", "", true, true, false), [&have, &empty, &empty]).is_err(), "new on telemetry");
        let mut r = req("1000001", "pw", true, false, false);
        r.lat = Some(47.0);
        assert!(check(&r, [&empty, &empty, &empty]).is_err(), "both or neither");
        r.lon = Some(200.0);
        assert!(check(&r, [&empty, &empty, &empty]).is_err(), "longitude range");
        r.lon = Some(16.0);
        assert!(check(&r, [&empty, &empty, &empty]).is_ok());
    }

    #[tokio::test]
    async fn a_login_applies_live_to_all_three_services_and_goes_again() {
        let path = std::env::temp_dir().join(format!("brew-accounts-{}.toml", uuid::Uuid::new_v4().simple()));
        let mut c = crate::config::Config::default();
        c.storage.enabled = false;
        c.sms_center.enabled = false;
        let state = Arc::new(AppState::new(c, path.clone()).0);
        let r = upsert(State(state.clone()), Json(req("1000005", "secret", true, true, true))).await;
        assert_eq!(r.status(), StatusCode::OK);
        for u in [&state.logins.brew, &state.logins.telemetry, &state.logins.control] {
            assert_eq!(u.read().unwrap().get("1000005").map(String::as_str), Some("secret"));
        }
        let snap = state.config_snapshot();
        assert_eq!(snap.auth.users.get("1000005").map(String::as_str), Some("secret"), "saved with the config");
        assert_eq!(snap.control.users.get("1000005").map(String::as_str), Some("secret"));
        // Off control, password kept.
        upsert(State(state.clone()), Json(req("1000005", "", true, true, false))).await;
        assert!(!state.logins.control.read().unwrap().contains_key("1000005"));
        assert_eq!(state.logins.brew.read().unwrap().get("1000005").map(String::as_str), Some("secret"));
        assert_eq!(view(&state).accounts, vec![AccountView { username: "1000005".into(), brew: true, telemetry: true, control: false, info: None, lat: None, lon: None, icon: None, mobile: false }]);
        // Mobile station: ticked at the login, kept when a request leaves it out, saved as `[coverage] mobile`.
        let mut r = req("1000005", "", true, true, false);
        r.mobile = Some(true);
        upsert(State(state.clone()), Json(r)).await;
        upsert(State(state.clone()), Json(req("1000005", "", true, true, false))).await;
        assert!(view(&state).accounts[0].mobile);
        assert_eq!(state.config_snapshot().coverage.mobile, ["1000005"]);
        let mut r = req("1000005", "", true, true, false);
        r.mobile = Some(false);
        upsert(State(state.clone()), Json(r)).await;
        assert!(!view(&state).accounts[0].mobile && state.config_snapshot().coverage.mobile.is_empty());
        // Info and position go to [bts_locations]; info alone keeps (0, 0).
        let mut r = req("1000005", "", true, true, false);
        r.info = "BS Hauptplatz OE4XYZ".into();
        upsert(State(state.clone()), Json(r)).await;
        let a = &view(&state).accounts[0];
        assert_eq!((a.info.as_deref(), a.lat), (Some("BS Hauptplatz OE4XYZ"), None));
        assert_eq!(state.config_snapshot().bts_locations["1000005"].lat, 0.0);
        let mut r = req("1000005", "", true, true, false);
        (r.info, r.lat, r.lon) = ("BS Hauptplatz".into(), Some(47.5), Some(16.25));
        upsert(State(state.clone()), Json(r)).await;
        let a = &view(&state).accounts[0];
        assert_eq!((a.lat, a.lon), (Some(47.5), Some(16.25)));
        assert_eq!(names(State(state.clone())).await.0.get("1000005").map(String::as_str), Some("BS Hauptplatz"));
        // Map icon: set, kept when the request leaves it out, cleared with "tmo"; anything else is refused.
        let mut r = req("1000005", "", true, true, false);
        (r.info, r.lat, r.lon, r.icon) = ("BS Hauptplatz".into(), Some(47.5), Some(16.25), Some("tbs".into()));
        upsert(State(state.clone()), Json(r)).await;
        assert_eq!(view(&state).accounts[0].icon.as_deref(), Some("tbs"));
        assert_eq!(state.config_snapshot().bts_locations["1000005"].icon.as_deref(), Some("tbs"), "saved with the config");
        let mut r = req("1000005", "", true, true, false);
        (r.info, r.lat, r.lon) = ("BS Hauptplatz".into(), Some(47.5), Some(16.25));
        upsert(State(state.clone()), Json(r)).await;
        assert_eq!(view(&state).accounts[0].icon.as_deref(), Some("tbs"), "kept");
        let mut r = req("1000005", "", true, true, false);
        (r.info, r.lat, r.lon, r.icon) = ("BS Hauptplatz".into(), Some(47.5), Some(16.25), Some("castle".into()));
        assert_eq!(upsert(State(state.clone()), Json(r)).await.status(), StatusCode::BAD_REQUEST);
        assert_eq!(view(&state).accounts[0].icon.as_deref(), Some("tbs"), "unchanged");
        let mut r = req("1000005", "", true, true, false);
        (r.info, r.lat, r.lon, r.icon) = ("BS Hauptplatz".into(), Some(47.5), Some(16.25), Some("tmo".into()));
        upsert(State(state.clone()), Json(r)).await;
        assert_eq!(view(&state).accounts[0].icon, None, "tmo is the default");
        let mut r = req("1000005", "", true, true, false);
        (r.info, r.lat, r.lon, r.icon) = ("BS Hauptplatz".into(), Some(47.5), Some(16.25), Some("terminal".into()));
        upsert(State(state.clone()), Json(r)).await;
        assert_eq!(view(&state).accounts[0].icon.as_deref(), Some("terminal"));
        // A tower with no info and no position still keeps its entry.
        let mut r = req("1000005", "", true, true, false);
        r.icon = Some("tbs".into());
        upsert(State(state.clone()), Json(r)).await;
        assert_eq!(state.config_snapshot().bts_locations["1000005"].icon.as_deref(), Some("tbs"));
        remove(State(state.clone()), Path("1000005".into())).await;
        assert!(view(&state).accounts.is_empty());
        assert!(state.config_snapshot().bts_locations.is_empty(), "location goes with the login");
        assert!(std::fs::read_to_string(&path).unwrap().contains("[auth"), "config file written");
        crate::CONFIG_WRITE_APPLIED_LIVE.store(false, std::sync::atomic::Ordering::SeqCst);
        let _ = std::fs::remove_file(&path);
    }
}
