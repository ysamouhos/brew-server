//! Pages for the browser of a radio (`[wap]`), served below the Brew address
//! (`/brew/wap/`) on the port of the Brew login.
//!
//! The radio never talks to this server: the WAP gateway of its Basestation
//! loads the page, with the Brew login of the station (HTTP digest, as at the
//! Brew login) and the radio's number in `X-Brew-Issi`, turns it into text and
//! links and answers the radio. So nothing here needs its own port, and a
//! request without a login of this server gets nothing. Without Brew logins
//! (`[auth] enabled = false`) the pages stay closed.
//!
//! The number counts only when that radio is registered over the same login;
//! otherwise the page is made as for an unknown radio, which sees only what
//! is open for all. A radio that must not open an entry does not see it in
//! the menu and gets 403 for its address.
//!
//! The menu is a list of entries: ready-made pages (stations, radios,
//! positions), own pages (HTML typed or uploaded on the dashboard) and links
//! to other web sites. Edited live on the dashboard's WAP page and written to
//! the config file without a restart.

use crate::dashboard::html_escape as esc;
use crate::state::{AppState, ClientMode};
use axum::extract::{OriginalUri, State};
use axum::http::{header, HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Json;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::fmt::Write;
use std::sync::Arc;

/// The radio a page is loaded for, set by the Basestation.
pub const X_BREW_ISSI: &str = "X-Brew-Issi";

pub const ITEMS_MAX: usize = 30;
pub const HTML_MAX: usize = 32 * 1024;
const TITLE_MAX: usize = 30;
const URL_MAX: usize = 300;
const ISSIS_MAX: usize = 5_000;

/// `[wap]`. `language`: of the ready-made pages, `en` or `de`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct WapConfig {
    pub enabled: bool,
    pub title: String,
    pub language: Language,
    pub items: Vec<WapItem>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Language {
    #[default]
    En,
    De,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    Stations,
    Radios,
    Positions,
    /// `html`
    Page,
    /// `url`
    Link,
}

/// An entry of the menu. `for_all = false` opens it only for `issis`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WapItem {
    /// Last part of its address: `/brew/wap/<id>`.
    pub id: String,
    pub title: String,
    pub kind: Kind,
    /// Closed unless opened on purpose, also when the line is missing.
    #[serde(default)]
    pub for_all: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub issis: Vec<u32>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub hidden: bool,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub html: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub url: String,
}

impl Default for WapConfig {
    fn default() -> Self {
        let item = |id: &str, title: &str, kind, for_all| WapItem {
            id: id.into(), title: title.into(), kind, for_all, issis: Vec::new(), hidden: false, html: String::new(), url: String::new(),
        };
        Self {
            enabled: true,
            title: "Brew".into(),
            language: Language::En,
            // Where somebody is right now is nobody's business until it is opened.
            items: vec![item("stations", "Stations", Kind::Stations, true), item("radios", "Radios", Kind::Radios, true), item("positions", "Positions", Kind::Positions, false)],
        }
    }
}

impl WapConfig {
    pub fn is_unset(&self) -> bool { *self == Self::default() }

    /// Trims, sorts and drops what an entry's kind does not use.
    pub fn tidy(&mut self) {
        self.title = self.title.trim().into();
        for i in &mut self.items {
            i.id = i.id.trim().to_ascii_lowercase();
            i.title = i.title.trim().into();
            i.url = i.url.trim().into();
            i.issis.sort_unstable();
            i.issis.dedup();
            if i.kind != Kind::Page { i.html.clear(); }
            if i.kind != Kind::Link { i.url.clear(); }
        }
    }

    pub fn validate(&self) -> Result<(), String> {
        let text = |s: &str| !s.is_empty() && s.chars().count() <= TITLE_MAX && !s.chars().any(char::is_control);
        if !text(&self.title) { return Err(format!("the title needs 1 to {TITLE_MAX} characters")); }
        if self.items.len() > ITEMS_MAX { return Err(format!("at most {ITEMS_MAX} menu entries")); }
        let mut seen = HashSet::new();
        for i in &self.items {
            if i.id.is_empty() || i.id.len() > 24 || !i.id.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-') {
                return Err(format!("address \"{}\": 1 to 24 of a-z, 0-9 and -", i.id));
            }
            if !seen.insert(i.id.as_str()) { return Err(format!("address \"{}\" is used twice", i.id)); }
            if !text(&i.title) { return Err(format!("{}: the name needs 1 to {TITLE_MAX} characters", i.id)); }
            if i.issis.len() > ISSIS_MAX || i.issis.iter().any(|n| !(1..=0xFF_FFFF).contains(n)) { return Err(format!("{}: ISSIs are 1 to 16777215, at most {ISSIS_MAX}", i.title)); }
            if i.html.len() > HTML_MAX { return Err(format!("{}: the page is larger than {} KB", i.title, HTML_MAX / 1024)); }
            if i.kind == Kind::Link {
                let host = i.url.strip_prefix("https://").or_else(|| i.url.strip_prefix("http://")).unwrap_or_default();
                if host.is_empty() || host.starts_with('/') || i.url.len() > URL_MAX || i.url.chars().any(|c| c.is_control() || c.is_whitespace()) {
                    return Err(format!("{}: the address has to begin with http:// or https://", i.title));
                }
                if host.split('/').next().is_some_and(|h| h.contains('@')) { return Err(format!("{}: addresses with a login are not supported", i.title)); }
            }
        }
        Ok(())
    }
}

/// Who a page is made for.
#[derive(Debug, Clone, Default)]
pub struct Asker {
    /// The numbers the radio is known by (a visitor has its home ISSI too); empty: unknown.
    pub issis: Vec<u32>,
}

impl WapItem {
    fn open_for(&self, asker: &Asker) -> bool {
        !self.hidden && (self.for_all || asker.issis.iter().any(|i| self.issis.binary_search(i).is_ok() || self.issis.contains(i)))
    }
}

/// The fixed texts of the ready-made pages.
struct Texts {
    none: &'static str, offline: &'static str, radios: &'static str, station: &'static str, groups: &'static str, position: &'static str,
    other: &'static str, menu: &'static str, age: &'static str, from_you: &'static str, now: &'static str, closed: &'static str, missing: &'static str,
    points: [&'static str; 8], comma: bool,
}

const EN: Texts = Texts {
    none: "Nothing to show", offline: "offline", radios: "Radios", station: "Station", groups: "Groups", position: "Position",
    other: "other server", menu: "Menu", age: "Age", from_you: "From you", now: "now", closed: "Not open for this radio", missing: "Page not found",
    points: ["N", "NE", "E", "SE", "S", "SW", "W", "NW"], comma: false,
};
const DE: Texts = Texts {
    none: "Nichts vorhanden", offline: "offline", radios: "Funkgeräte", station: "Station", groups: "Gruppen", position: "Position",
    other: "anderer Server", menu: "Menü", age: "Alter", from_you: "Von dir", now: "jetzt", closed: "Für dieses Funkgerät nicht freigegeben", missing: "Seite nicht gefunden",
    points: ["N", "NO", "O", "SO", "S", "SW", "W", "NW"], comma: true,
};

impl Texts {
    fn of(l: Language) -> &'static Self { match l { Language::En => &EN, Language::De => &DE } }

    /// "3 min", "5 h", "2 d": short, for a small display.
    fn age(&self, ms: u64) -> String {
        match ms / 60_000 {
            0 => self.now.into(),
            m if m < 60 => format!("{m} min"),
            m if m < 48 * 60 => format!("{} h", m / 60),
            m => format!("{} d", m / 1440),
        }
    }

    /// "850 m NE", "12.3 km S" from `a` to `b`.
    fn way(&self, a: (f64, f64), b: (f64, f64)) -> String {
        let km = crate::fleet_bulk::distance_km(a, b);
        let far = match km {
            k if k < 1.0 => format!("{} m", (k * 100.0).round() as u32 * 10),
            k if k < 100.0 => format!("{k:.1} km"),
            k => format!("{k:.0} km"),
        };
        let far = if self.comma { far.replace('.', ",") } else { far };
        if km < 0.01 { return far; }
        format!("{far} {}", self.points[((bearing(a, b) + 22.5) / 45.0) as usize % 8])
    }
}

/// Initial bearing from `a` to `b`, 0 to 360 degrees from north.
fn bearing(a: (f64, f64), b: (f64, f64)) -> f64 {
    let (la1, la2, dlo) = (a.0.to_radians(), b.0.to_radians(), (b.1 - a.1).to_radians());
    (dlo.sin() * la2.cos()).atan2(la1.cos() * la2.sin() - la1.sin() * la2.cos() * dlo.cos()).to_degrees().rem_euclid(360.0)
}

/// Six-character Maidenhead locator.
fn locator(lat: f64, lon: f64) -> String {
    let (x, y) = ((lon + 180.0).clamp(0.0, 359.9999), (lat + 90.0).clamp(0.0, 179.9999));
    let c = |base: u8, n: f64| (base + n as u8) as char;
    [c(b'A', x / 20.0), c(b'A', y / 10.0), c(b'0', x % 20.0 / 2.0), c(b'0', y % 10.0), c(b'a', x % 2.0 * 12.0), c(b'a', y % 1.0 * 24.0)].iter().collect()
}

struct Station { key: String, name: String, online: bool, at: Option<(f64, f64)>, radios: usize }

/// The stations of this server: connected ones, and those with a place in the settings.
async fn stations(state: &AppState) -> Vec<Station> {
    let places = state.locations.read().map(|l| l.clone()).unwrap_or_default();
    let mut out: BTreeMap<String, Station> = BTreeMap::new();
    for (key, p) in places.iter().filter(|(_, p)| p.icon.as_deref() != Some("terminal")) {
        let name = if p.name.trim().is_empty() { key.clone() } else { p.name.clone() };
        let at = Some((p.lat, p.lon)).filter(|(a, o)| crate::fedroute::valid_position(*a, *o));
        out.insert(key.clone(), Station { key: key.clone(), name, online: false, at, radios: 0 });
    }
    {
        let inner = state.inner.read().await;
        let mut radios: HashMap<_, usize> = HashMap::new();
        for s in inner.subscribers.values().filter(|s| s.route.path.is_empty()) { *radios.entry(s.client_id).or_default() += 1; }
        for (id, c) in &inner.clients {
            let Some(login) = c.username.as_ref() else { continue };
            if c.mode != ClientMode::Basestation {
                // An app with a place of its own is not a station.
                out.remove(login);
                continue;
            }
            let s = out.entry(login.clone()).or_insert_with(|| Station { key: login.clone(), name: login.clone(), online: false, at: None, radios: 0 });
            s.online = true;
            s.radios += radios.get(id).copied().unwrap_or(0);
        }
    }
    // What the station says about itself comes first, as on the map.
    for t in state.telemetry.read().await.stations.values() {
        let Some(s) = out.get_mut(&t.id) else { continue };
        if let Some(n) = t.site_name.as_ref().filter(|n| !n.trim().is_empty()) { s.name = n.clone(); }
        if let Some(at) = t.site_location.filter(|(a, o)| crate::fedroute::valid_position(*a, *o)) { s.at = Some(at); }
    }
    let mut out: Vec<Station> = out.into_values().collect();
    out.sort_by(|a, b| b.online.cmp(&a.online).then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase())));
    out
}

struct Radio { issi: u32, name: String, station: Option<String>, groups: Vec<u32> }

fn name_of(state: &AppState, issi: u32) -> Option<String> {
    state.issi_names.read().ok().and_then(|n| n.get(&issi.to_string()).cloned()).map(|n| n.trim().to_owned()).filter(|n| !n.is_empty())
        .or_else(|| state.callsign_db.get(issi))
}

fn named(state: &AppState, issi: u32) -> String {
    name_of(state, issi).map_or_else(|| issi.to_string(), |n| format!("{n} {issi}"))
}

/// The radios registered now, under their home ISSI.
async fn radios(state: &Arc<AppState>) -> Vec<Radio> {
    let homes = crate::map_track::visitor_homes(state).await;
    let names: HashMap<String, String> = stations(state).await.into_iter().map(|s| (s.key, s.name)).collect();
    let mut out: Vec<Radio> = {
        let inner = state.inner.read().await;
        inner.subscribers.iter().map(|(&issi, s)| {
            let issi = homes.get(&issi).copied().unwrap_or(issi);
            let login = inner.clients.get(&s.client_id).and_then(|c| c.username.clone()).filter(|_| s.route.path.is_empty());
            let mut groups: Vec<u32> = s.groups.iter().copied().collect();
            groups.sort_unstable();
            Radio { issi, name: named(state, issi), station: login.map(|l| names.get(&l).cloned().unwrap_or(l)), groups }
        }).collect()
    };
    out.sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase()).then(a.issi.cmp(&b.issi)));
    out.dedup_by_key(|r| r.issi);
    out
}

/// The newest position of each radio under its home ISSI, newest first, without those the map hides.
async fn positions(state: &Arc<AppState>) -> Vec<crate::telemetry::PositionFix> {
    let homes = crate::map_track::visitor_homes(state).await;
    let home = |i: u32| homes.get(&i).copied().unwrap_or(i);
    let hide = state.map_cfg.read().map(|c| c.hide_offline_after_h).unwrap_or_default();
    let now = crate::telemetry::now_ms();
    let online: HashSet<u32> = state.inner.read().await.subscribers.keys().map(|i| home(*i)).collect();
    let mut seen = HashSet::new();
    let mut fixes = crate::dashboard::collect_positions(state).await;
    fixes.retain_mut(|f| {
        f.issi = home(f.issi);
        !crate::map_track::hidden_offline(online.contains(&f.issi), f.emergency, Some(f), hide, now) && seen.insert(f.issi)
    });
    fixes
}

fn page(status: StatusCode, title: &str, body: &str) -> Response {
    let html = format!("<!DOCTYPE html><html><head><meta charset=\"utf-8\"><title>{}</title></head><body>{body}</body></html>", esc(title));
    (status, [(header::CONTENT_TYPE, "text/html; charset=utf-8"), (header::CACHE_CONTROL, "no-store")], html).into_response()
}

/// `<title, entries as "text" or link>`, with the way back to the menu.
struct Lines<'a> { base: &'a str, t: &'static Texts, out: String }

impl Lines<'_> {
    fn text(&mut self, s: &str) { let _ = write!(self.out, "{}<br>", esc(s)); }
    fn link(&mut self, path: &str, name: &str, more: &str) {
        let _ = write!(self.out, "<a href=\"{}/{path}\">{}</a>{}{}<br>", self.base, esc(name), if more.is_empty() { "" } else { " " }, esc(more));
    }
    fn done(mut self, title: &str) -> Response {
        if self.out.is_empty() { self.text(self.t.none); }
        let _ = write!(self.out, "<a href=\"{}\">{}</a>", self.base, self.t.menu);
        page(StatusCode::OK, title, &self.out)
    }
}

/// The page at `path` (below `/brew/wap`, without slashes around it) for `asker`; `base` is the address of the menu.
pub async fn render(state: &Arc<AppState>, cfg: &WapConfig, base: &str, path: &str, asker: &Asker) -> Response {
    let t = Texts::of(cfg.language);
    let (id, rest) = path.split_once('/').map_or((path, None), |(id, rest)| (id, Some(rest)));
    if id.is_empty() {
        let mut out = format!("<b>{}</b><br>", esc(&cfg.title));
        for i in cfg.items.iter().filter(|i| i.open_for(asker)) {
            let to = if i.kind == Kind::Link { esc(&i.url) } else { format!("{base}/{}", i.id) };
            let _ = write!(out, "<a href=\"{to}\">{}</a><br>", esc(&i.title));
        }
        return page(StatusCode::OK, &cfg.title, &out);
    }
    let back = |status, text: &str| page(status, &cfg.title, &format!("{}<br><a href=\"{base}\">{}</a>", esc(text), t.menu));
    let Some(item) = cfg.items.iter().find(|i| i.id == id && !i.hidden) else { return back(StatusCode::NOT_FOUND, t.missing) };
    if !item.open_for(asker) { return back(StatusCode::FORBIDDEN, t.closed); }
    let mut l = Lines { base, t, out: String::new() };
    let now = crate::telemetry::now_ms();
    let title = item.title.as_str();
    match (item.kind, rest) {
        (Kind::Page, None) => {
            let own = &item.html;
            let whole = own.to_ascii_lowercase().contains("<html");
            let back = format!("<br><a href=\"{base}\">{}</a>", t.menu);
            if !whole { return page(StatusCode::OK, title, &format!("{own}{back}")); }
            // The way back goes to the end of the page, in front of its closing tag.
            let at = own.to_ascii_lowercase().rfind("</body").unwrap_or(own.len());
            let html = format!("{}{back}{}", &own[..at], &own[at..]);
            (StatusCode::OK, [(header::CONTENT_TYPE, "text/html; charset=utf-8"), (header::CACHE_CONTROL, "no-store")], html).into_response()
        }
        (Kind::Link, None) => (StatusCode::FOUND, [(header::LOCATION, item.url.clone())]).into_response(),
        (Kind::Stations, None) => {
            for s in stations(state).await { l.link(&format!("{id}/{}", s.key), &s.name, if s.online { "" } else { t.offline }); }
            l.done(title)
        }
        (Kind::Stations, Some(key)) => {
            let Some(s) = stations(state).await.into_iter().find(|s| s.key == key) else { return back(StatusCode::NOT_FOUND, t.missing) };
            l.text(&s.name);
            if s.online { l.text(&format!("{}: {}", t.radios, s.radios)); } else { l.text(t.offline); }
            if let Some(at) = s.at {
                l.text(&format!("{} {:.4} {:.4}", locator(at.0, at.1), at.0, at.1));
                if let Some(own) = own_place(state, asker).await { l.text(&format!("{}: {}", t.from_you, t.way(own, at))); }
            }
            l.done(title)
        }
        (Kind::Radios, None) => {
            for r in radios(state).await { l.link(&format!("{id}/{}", r.issi), &r.name, ""); }
            l.done(title)
        }
        (Kind::Radios, Some(issi)) => {
            let Some(r) = radios(state).await.into_iter().find(|r| r.issi.to_string() == issi) else { return back(StatusCode::NOT_FOUND, t.missing) };
            l.text(&r.name);
            l.text(&format!("{}: {}", t.station, r.station.as_deref().unwrap_or(t.other)));
            if !r.groups.is_empty() { l.text(&format!("{}: {}", t.groups, r.groups.iter().map(u32::to_string).collect::<Vec<_>>().join(", "))); }
            // The position has its own right.
            if let Some(p) = cfg.items.iter().find(|i| i.kind == Kind::Positions && i.open_for(asker)) {
                if positions(state).await.iter().any(|f| f.issi == r.issi) { l.link(&format!("{}/{}", p.id, r.issi), t.position, ""); }
            }
            l.done(title)
        }
        (Kind::Positions, None) => {
            let own = own_place(state, asker).await;
            for f in positions(state).await {
                let mut more = t.age(now.saturating_sub(f.at_ms));
                if f.emergency { more.insert_str(0, "SOS "); }
                if let Some(own) = own.filter(|_| !asker.issis.contains(&f.issi)) { let _ = write!(more, ", {}", t.way(own, (f.lat, f.lon))); }
                l.link(&format!("{id}/{}", f.issi), &name_of(state, f.issi).unwrap_or_else(|| f.issi.to_string()), &more);
            }
            l.done(title)
        }
        (Kind::Positions, Some(issi)) => {
            let Some(f) = positions(state).await.into_iter().find(|f| f.issi.to_string() == issi) else { return back(StatusCode::NOT_FOUND, t.missing) };
            l.text(&named(state, f.issi));
            if f.emergency { l.text("SOS"); }
            l.text(&format!("{}: {}", t.age, t.age(now.saturating_sub(f.at_ms))));
            l.text(&format!("{} {:.5} {:.5}", locator(f.lat, f.lon), f.lat, f.lon));
            if let Some(own) = own_place(state, asker).await.filter(|_| !asker.issis.contains(&f.issi)) { l.text(&format!("{}: {}", t.from_you, t.way(own, (f.lat, f.lon)))); }
            l.done(title)
        }
        _ => back(StatusCode::NOT_FOUND, t.missing),
    }
}

/// Where the asking radio is itself, when it has sent a position.
async fn own_place(state: &Arc<AppState>, asker: &Asker) -> Option<(f64, f64)> {
    if asker.issis.is_empty() { return None; }
    positions(state).await.into_iter().find(|f| asker.issis.contains(&f.issi)).map(|f| (f.lat, f.lon))
}

/// The radio `issi`, if it is registered over a connection of `login`.
async fn asker(state: &AppState, login: &str, issi: Option<u32>) -> Asker {
    let Some(issi) = issi else { return Asker::default() };
    let here = {
        let inner = state.inner.read().await;
        inner.subscribers.get(&issi).filter(|s| s.route.path.is_empty()).and_then(|s| inner.clients.get(&s.client_id)).is_some_and(|c| c.username.as_deref() == Some(login))
    };
    if !here { return Asker::default(); }
    let mut issis = vec![issi];
    issis.extend(crate::map_track::visitor_homes(state).await.get(&issi).copied().filter(|h| *h != issi));
    Asker { issis }
}

/// `GET /brew/wap` and everything below it.
pub async fn serve(State(state): State<Arc<AppState>>, OriginalUri(uri): OriginalUri, headers: HeaderMap) -> Response {
    let cfg = state.wap.read().map(|c| c.clone()).unwrap_or_default();
    if !cfg.enabled { return StatusCode::NOT_FOUND.into_response(); }
    if !state.brew_auth_enabled() { return (StatusCode::FORBIDDEN, "the WAP pages need Brew logins\n").into_response(); }
    let asked = uri.path_and_query().map(|p| p.as_str()).unwrap_or("/");
    let Some(login) = crate::server::verify_digest(&state, &headers, "GET", asked).await else { return crate::server::digest_challenge(&state).await };
    let issi = headers.get(X_BREW_ISSI).and_then(|v| v.to_str().ok()).and_then(|v| v.trim().parse().ok());
    let who = asker(&state, &login, issi).await;
    let base = base(&state);
    let path = uri.path().strip_prefix(base.as_str()).unwrap_or_default().trim_matches('/');
    let res = render(&state, &cfg, &base, path, &who).await;
    tracing::info!(station = %login, issi = issi.unwrap_or(0), known = !who.issis.is_empty(), path, status = res.status().as_u16(), "WAP page");
    res
}

/// `GET /api/wap` (admins): the settings, and what the dashboard page needs around them.
pub async fn api_get(State(state): State<Arc<AppState>>) -> Json<serde_json::Value> {
    let cfg = state.wap.read().map(|c| c.clone()).unwrap_or_default();
    Json(serde_json::json!({
        "config": cfg, "base": base(&state), "logins": state.brew_auth_enabled(), "items_max": ITEMS_MAX, "html_max": HTML_MAX,
    }))
}

/// `POST /api/wap/settings` (admins): the whole `[wap]` section, applied at once and written to the config file.
pub async fn api_set(State(state): State<Arc<AppState>>, Json(mut cfg): Json<WapConfig>) -> Response {
    cfg.tidy();
    if let Err(e) = cfg.validate() { return (StatusCode::BAD_REQUEST, e).into_response(); }
    tracing::warn!(enabled = cfg.enabled, entries = cfg.items.len(), "WAP pages changed");
    if let Ok(mut c) = state.wap.write() { *c = cfg; }
    match crate::dashboard::save_live(&state).await {
        Ok(()) => api_get(State(state)).await.into_response(),
        Err(e) => (StatusCode::INTERNAL_SERVER_ERROR, format!("applied, but writing the config file failed: {e}")).into_response(),
    }
}

#[derive(Debug, Deserialize)]
pub struct PreviewRequest {
    /// Also while it is not saved yet.
    pub config: WapConfig,
    #[serde(default)]
    pub path: String,
    /// The radio to look as (0: one nobody knows).
    #[serde(default)]
    pub issi: u32,
}

/// `POST /api/wap/preview` (admins): a page as the station would get it.
pub async fn api_preview(State(state): State<Arc<AppState>>, Json(mut req): Json<PreviewRequest>) -> Response {
    req.config.tidy();
    if let Err(e) = req.config.validate() { return (StatusCode::BAD_REQUEST, e).into_response(); }
    let base = base(&state);
    let path = req.path.strip_prefix(base.as_str()).unwrap_or(&req.path).trim_matches('/').to_owned();
    let who = Asker { issis: (req.issi != 0).then_some(req.issi).into_iter().collect() };
    let res = render(&state, &req.config, &base, &path, &who).await;
    let status = res.status().as_u16();
    let html = axum::body::to_bytes(res.into_body(), 4 * 1024 * 1024).await.map(|b| String::from_utf8_lossy(&b).into_owned()).unwrap_or_default();
    // As JSON: the page is never a document of the dashboard's own origin.
    Json(serde_json::json!({"status": status, "html": html})).into_response()
}

/// Address of the menu: `/brew/wap`.
pub fn base(state: &AppState) -> String {
    format!("{}/wap", crate::server::normalized_path(&state.config.websocket_path).trim_end_matches('/'))
}

#[cfg(test)]
#[path = "wap_tests.rs"]
mod tests;
