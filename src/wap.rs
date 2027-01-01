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
//! positions, and the switches of Multi Network), own pages (HTML typed or uploaded on the dashboard) and links
//! to other web sites. Edited live on the dashboard's WAP page and written to
//! the config file without a restart.
//!
//! The pages are in the language of the settings until a radio chooses the
//! other one at the end of the menu. The choice is kept per radio ([`Languages`])
//! and stands in the addresses (`/brew/wap/_de/...`), because a station keeps a
//! page for a moment.
//!
//! The pages come in a look ([`crate::wap_look`]): as text, which every station
//! can pass on, or built for the browser of a radio with colours and number keys,
//! for a station that passes such a page on as it is.
//!
//! Switching a network needs a listed ISSI, a question that is answered with
//! *Yes*, and works once per question: a page that a station or a radio loads
//! again never switches anything a second time.

use crate::dashboard::html_escape as esc;
use crate::state::{AppState, ClientMode};
use crate::wap_look::{self, Dress, Look, Row};
use axum::extract::{OriginalUri, State};
use axum::http::{header, HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Json;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::fmt::Write;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// The radio a page is loaded for, set by the Basestation.
pub const X_BREW_ISSI: &str = "X-Brew-Issi";

pub const ITEMS_MAX: usize = 30;
pub const HTML_MAX: usize = 32 * 1024;
/// Pictures of an own page.
pub const PICTURES_MAX: usize = 6;
const TITLE_MAX: usize = 30;
const URL_MAX: usize = 300;
const ISSIS_MAX: usize = 5_000;
/// `[issi_groups]`: name -> radios.
type IssiGroups = std::collections::BTreeMap<String, Vec<u32>>;
/// How long the question before switching a network can be answered.
const ASK_FOR: Duration = Duration::from_secs(300);

/// `[wap]`. `language`: of the pages, `en` or `de`; a radio can choose the other one. `timezone`: of the times on them, empty = UTC.
/// `map`: a map below the place of a radio or a station, loaded from OpenStreetMap. `map_look`: `black-white`, `grey`, `colours-4` or `colours-8`.
/// `look`: of the pages, `colours` or `text`; colours only through a station that passes them on.
/// `markup`: what the stations send to the radios, `auto` (what the browser of each radio takes), `xhtml` or `wml`.
/// `large_pictures`: maps and own pictures in as few parts as the station says its radio takes; off = always small parts.
/// `weather_accuracy`: metres the place of a radio is rounded to before the weather service sees it, 100, 500 or 1000.
/// `weather_place`: the name of that place above the weather, from OpenStreetMap; off = its locator.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct WapConfig {
    pub enabled: bool,
    pub title: String,
    pub language: Language,
    /// A radio can choose the other language at the end of the menu. Off: no such link, every radio gets `language`.
    pub language_choice: bool,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub timezone: String,
    pub map: bool,
    pub map_look: crate::wap_map::Look,
    pub look: Look,
    pub markup: Markup,
    pub large_pictures: bool,
    pub weather_accuracy: u32,
    pub weather_place: bool,
    pub items: Vec<WapItem>,
}

/// `markup` in `[wap]`. A station finds out from the browser of a radio whether it takes XHTML
/// (WAP 2) or only WML (WAP 1). `xhtml` and `wml` name one of them for all radios instead.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Markup {
    #[default]
    Auto,
    Xhtml,
    Wml,
}

impl Markup {
    /// The value of [`MARKUP_HEADER`]; none while the station is to decide.
    fn named(self) -> Option<&'static str> {
        match self { Self::Auto => None, Self::Xhtml => Some("xhtml"), Self::Wml => Some("wml") }
    }
    /// A page of WML has text and links: a page built for a radio, in XHTML with a style sheet, has no place in it.
    fn room(self, room: usize) -> usize {
        if self == Self::Wml { 0 } else { room }
    }
}

/// Response header of every page while `markup` names one: the station gives all its radios WML or XHTML.
pub const MARKUP_HEADER: &str = "x-brew-wap-markup";

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Language {
    #[default]
    En,
    De,
}

impl Language {
    /// First part of an address in this language. No entry can have it: `_` is not allowed there.
    fn part(self) -> &'static str { match self { Self::En => "_en", Self::De => "_de" } }
    fn name(self) -> &'static str { match self { Self::En => "English", Self::De => "Deutsch" } }
    /// As other services name it.
    fn code(self) -> &'static str { match self { Self::En => "en", Self::De => "de" } }
    fn other(self) -> Self { match self { Self::En => Self::De, Self::De => Self::En } }
    /// Splits it off a path.
    fn split(path: &str) -> (Option<Self>, &str) {
        let (first, rest) = path.split_once('/').unwrap_or((path, ""));
        [Self::En, Self::De].into_iter().find(|l| l.part() == first).map_or((None, path), |l| (Some(l), rest))
    }
}

/// The language each radio has chosen, in the file `<storage>.wap-languages`.
#[derive(Default)]
pub struct Languages { path: Option<PathBuf>, chosen: Mutex<BTreeMap<u32, Language>> }

impl Languages {
    /// Without `storage` everything stays in memory.
    pub fn load(storage: Option<&Path>) -> Self {
        let path = storage.map(|p| { let mut s = p.as_os_str().to_owned(); s.push(".wap-languages"); PathBuf::from(s) });
        let chosen = path.as_deref().and_then(|p| std::fs::read(p).ok())
            .and_then(|b| serde_json::from_slice(&b).map_err(|e| tracing::warn!(error = %e, "file of the WAP languages unreadable, starting empty")).ok())
            .unwrap_or_default();
        Self { path, chosen: Mutex::new(chosen) }
    }

    fn of(&self, issi: u32) -> Option<Language> { self.chosen.lock().unwrap_or_else(|e| e.into_inner()).get(&issi).copied() }

    fn choose(&self, issi: u32, language: Language) {
        let mut chosen = self.chosen.lock().unwrap_or_else(|e| e.into_inner());
        if chosen.insert(issi, language) == Some(language) { return; }
        let Some(path) = &self.path else { return };
        let Ok(bytes) = serde_json::to_vec(&*chosen) else { return };
        let mut tmp = path.clone().into_os_string();
        tmp.push(".tmp");
        if let Err(e) = std::fs::write(&tmp, bytes).and_then(|_| std::fs::rename(&tmp, path)) {
            tracing::warn!(error = %e, path = %path.display(), "cannot write the file of the WAP languages");
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    Stations,
    Radios,
    Positions,
    /// Multi Network on and off; never open for all.
    Networks,
    /// Small pictures in several formats and widths, to see what a radio can draw.
    Pictures,
    /// `html`
    Page,
    /// `picture`
    Picture,
    /// `url`
    Link,
    /// The weather at the place of the radio that asks, see [`crate::wap_weather`].
    Weather,
}

/// An entry of the menu. `for_all = false` opens it only for `issis` and the radios of `issi_groups`.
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
    /// ISSI groups (`[issi_groups]`, by name) whose radios count as listed, as the groups are at the moment.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub issi_groups: Vec<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub hidden: bool,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub html: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub url: String,
    /// A picture as [`crate::wap_picture`] has made it for radios.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub picture: String,
    /// The pictures of an own page, made like `picture`. `<img src="picture1">` in `html` is where the first stands;
    /// one that the page does not show is empty.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub pictures: Vec<String>,
}

impl Default for WapConfig {
    fn default() -> Self {
        let item = |id: &str, title: &str, kind, for_all| WapItem {
            id: id.into(), title: title.into(), kind, for_all, issis: Vec::new(), issi_groups: Vec::new(), hidden: false, html: String::new(), url: String::new(), picture: String::new(), pictures: Vec::new(),
        };
        Self {
            enabled: true,
            title: "Brew-Server".into(),
            language: Language::En,
            language_choice: true,
            timezone: String::new(),
            map: true,
            map_look: Default::default(),
            look: Look::default(),
            markup: Markup::default(),
            large_pictures: true,
            weather_accuracy: crate::wap_weather::ACCURACY_DEFAULT,
            weather_place: true,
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
        self.timezone = self.timezone.trim().into();
        for i in &mut self.items {
            i.id = i.id.trim().to_ascii_lowercase();
            i.title = i.title.trim().into();
            i.url = i.url.trim().into();
            i.issis.sort_unstable();
            i.issis.dedup();
            for g in &mut i.issi_groups { *g = g.trim().into(); }
            i.issi_groups.retain(|g| !g.is_empty());
            i.issi_groups.sort();
            i.issi_groups.dedup();
            if i.kind != Kind::Page { i.html.clear(); }
            if i.kind != Kind::Link { i.url.clear(); }
            if i.kind != Kind::Picture { i.picture.clear(); }
            if i.kind != Kind::Page { i.pictures.clear(); }
            // The numbers of the others stay: a picture that the page no longer shows leaves its place empty.
            let mut shown = HashSet::new();
            if !i.pictures.is_empty() { with_pictures(&i.html, |n| { shown.insert(n); None }); }
            for (n, p) in i.pictures.iter_mut().enumerate() { if !shown.contains(&n) { p.clear(); } }
            while i.pictures.last().is_some_and(String::is_empty) { i.pictures.pop(); }
        }
    }

    pub fn validate(&self) -> Result<(), String> {
        let text = |s: &str| !s.is_empty() && s.chars().count() <= TITLE_MAX && !s.chars().any(char::is_control);
        if !text(&self.title) { return Err(format!("the title needs 1 to {TITLE_MAX} characters")); }
        crate::pool_schedule::zone(&self.timezone)?;
        if !crate::wap_weather::ACCURACIES.contains(&self.weather_accuracy) { return Err("the place for the weather is rounded to 100, 500 or 1000 metres".into()); }
        if self.items.len() > ITEMS_MAX { return Err(format!("at most {ITEMS_MAX} menu entries")); }
        let mut seen = HashSet::new();
        for i in &self.items {
            if i.id.is_empty() || i.id.len() > 24 || !i.id.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-') {
                return Err(format!("address \"{}\": 1 to 24 of a-z, 0-9 and -", i.id));
            }
            if !seen.insert(i.id.as_str()) { return Err(format!("address \"{}\" is used twice", i.id)); }
            if !text(&i.title) { return Err(format!("{}: the name needs 1 to {TITLE_MAX} characters", i.id)); }
            if i.issis.len() > ISSIS_MAX || i.issis.iter().any(|n| !(1..=0xFF_FFFF).contains(n)) { return Err(format!("{}: ISSIs are 1 to 16777215, at most {ISSIS_MAX}", i.title)); }
            if i.kind == Kind::Networks && i.for_all { return Err(format!("{}: switching networks is only for listed ISSIs", i.title)); }
            if i.html.len() > HTML_MAX { return Err(format!("{}: the page is larger than {} KB", i.title, HTML_MAX / 1024)); }
            if i.kind == Kind::Picture { crate::wap_picture::Picture::kept(&i.picture).map_err(|e| format!("{}: {e}", i.title))?; }
            if i.pictures.len() > PICTURES_MAX { return Err(format!("{}: at most {PICTURES_MAX} pictures on a page", i.title)); }
            for (n, p) in i.pictures.iter().enumerate().filter(|(_, p)| !p.is_empty()) {
                crate::wap_picture::Picture::kept(p).map_err(|e| format!("{}, picture {}: {e}", i.title, n + 1))?;
            }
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

impl WapConfig {
    /// Every ISSI group an entry names has to exist.
    pub fn validate_groups(&self, groups: &IssiGroups) -> Result<(), String> {
        for i in &self.items {
            if let Some(g) = i.issi_groups.iter().find(|g| !groups.contains_key(*g)) { return Err(format!("{}: there is no ISSI group '{g}'", i.title)); }
        }
        Ok(())
    }

    /// The radios of every named ISSI group are added to the list of its entry, and the names are gone. Done for each
    /// request, so an entry follows its groups. A name that is not in `groups` opens it for nobody.
    fn write_out(&mut self, groups: &IssiGroups) {
        for i in &mut self.items {
            for g in std::mem::take(&mut i.issi_groups) { i.issis.extend(groups.get(&g).into_iter().flatten()); }
            i.issis.sort_unstable();
            i.issis.dedup();
        }
    }

    /// ISSI group -> names of the entries it opens. An entry for all radios does not need its groups.
    pub fn groups_used(&self) -> std::collections::BTreeMap<String, Vec<String>> {
        let mut used = std::collections::BTreeMap::<String, Vec<String>>::new();
        for i in self.items.iter().filter(|i| !i.for_all) {
            for g in &i.issi_groups { used.entry(g.clone()).or_default().push(i.title.clone()); }
        }
        used
    }

    pub fn rename_group(&mut self, from: &str, to: &str) {
        for i in &mut self.items {
            for g in i.issi_groups.iter_mut().filter(|g| *g == from) { *g = to.to_owned(); }
            i.issi_groups.sort();
        }
    }

    pub fn drop_group(&mut self, name: &str) {
        for i in &mut self.items { i.issi_groups.retain(|g| g != name); }
    }
}

/// The settings with the ISSI groups of its entries written out as they are now.
fn current(state: &AppState) -> WapConfig {
    // Both locks at once, in the order `group_access::set_issi_group` takes them: no moment between a rename here and there.
    let Ok(wap) = state.wap.read() else { return WapConfig { items: Vec::new(), ..Default::default() } };
    let mut cfg = wap.clone();
    if let Ok(groups) = state.issi_groups.read() { cfg.write_out(&groups); }
    cfg
}

/// Who a page is made for.
#[derive(Debug, Clone, Default)]
pub struct Asker {
    /// The numbers the radio is known by (a visitor has its home ISSI too); empty: unknown.
    pub issis: Vec<u32>,
    /// Only looked at on the dashboard: nothing is switched.
    pub preview: bool,
    /// Octets of a page that the station passes on as it is built, see [`wap_look::ROOM_HEADER`]; 0: it passes on text.
    pub room: usize,
    /// Octets of the largest picture for this radio, see [`wap_look::PICTURE_HEADER`]; 0: one small packet.
    pub picture: usize,
    /// Brew login of the station the radio is registered at.
    pub station: Option<String>,
}

impl WapItem {
    /// Its name on the radio. A standard name comes in the language of the page, any other as it was written.
    fn name(&self, language: Language) -> &str {
        let (en, de) = match self.kind {
            Kind::Stations => ("Stations", "Stationen"),
            Kind::Radios => ("Radios", "Funkgeräte"),
            Kind::Positions => ("Positions", "Positionen"),
            Kind::Pictures => ("Picture test", "Bildtest"),
            Kind::Weather => ("Weather", "Wetter"),
            Kind::Networks | Kind::Page | Kind::Link | Kind::Picture => return &self.title,
        };
        if ![en, de].contains(&self.title.as_str()) { return &self.title; }
        match language { Language::En => en, Language::De => de }
    }

    fn open_for(&self, asker: &Asker) -> bool {
        !self.hidden && (self.for_all && self.kind != Kind::Networks || asker.issis.iter().any(|i| self.issis.binary_search(i).is_ok() || self.issis.contains(i)))
    }
}

/// The fixed texts of the ready-made pages.
struct Texts {
    none: &'static str, offline: &'static str, radios: &'static str, station: &'static str, groups: &'static str, position: &'static str,
    other: &'static str, menu: &'static str, back: &'static str, age: &'static str, from_you: &'static str, now: &'static str, closed: &'static str, missing: &'static str,
    points: [&'static str; 8], comma: bool,
    status: &'static str, on: &'static str, off: &'static str, up: &'static str, down: &'static str,
    ask_on: &'static str, ask_off: &'static str, yes: &'static str, no: &'static str, is_now: &'static str, is_already: &'static str,
    all_off: &'static str, too_old: &'static str, only_shown: &'static str, failed: &'static str,
    width: &'static str, strips: &'static str, site: &'static str, not_set: &'static str,
    map: &'static str, wide: &'static str, mid: &'static str, near: &'static str, no_map: &'static str,
    of: &'static str, you: &'static str, web: &'static str,
    distance: &'static str, time: &'static str, latlon: &'static str, style: &'static str, text_only: &'static str, key_works: &'static str,
    styles: [&'static str; 18],
    at_present: &'static str, high_low: &'static str, rain: &'static str, forecast: &'static str, no_weather: &'static str, no_place: &'static str,
    /// Monday first.
    days: [&'static str; 7],
    /// In the order of [`crate::wap_weather::Sky`].
    skies: [&'static str; 14],
}

const EN: Texts = Texts {
    none: "Nothing to show", offline: "offline", radios: "Radios", station: "Station", groups: "Groups", position: "Position",
    other: "other server", menu: "Menu", back: "Back", age: "Age", from_you: "from you", now: "now", closed: "Not open for this radio", missing: "Page not found",
    points: ["N", "NE", "E", "SE", "S", "SW", "W", "NW"], comma: false,
    status: "Status", on: "on", off: "off", up: "connected", down: "not connected",
    ask_on: "Switch on?", ask_off: "Switch off?", yes: "Yes", no: "No", is_now: "is now", is_already: "was already",
    all_off: "Multi Network is switched off on the server", too_old: "This question is no longer valid", only_shown: "Preview: nothing was switched", failed: "Not saved",
    width: "Width", strips: "Map in strips", site: "Location", not_set: "not set",
    map: "Map", wide: "Wide", mid: "Mid", near: "Near", no_map: "The map cannot be loaded right now",
    of: "of", you: "you", web: "Web",
    distance: "Distance", time: "Time", latlon: "Lat / Lon", style: "Style test", text_only: "This station passes on text only", key_works: "The number key works",
    styles: ["1 class: white on blue", "2 inline: white on red", "3 element: white on green", "4 table cell: yellow", "5 frame around", "right", "6 float", "7 right aligned",
        "8 left", "right", "9 bold", "small", "big", "10 link: white on blue", "11 press key 5", "12 symbol", "13 line above", "14 space around"],
    at_present: "Now", high_low: "High / Low", rain: "Rain", forecast: "Forecast", no_weather: "The weather cannot be loaded right now", no_place: "No position. Please switch on GPS.",
    days: ["Mon", "Tue", "Wed", "Thu", "Fri", "Sat", "Sun"],
    skies: ["Clear", "Mostly clear", "Partly cloudy", "Overcast", "Fog", "Drizzle", "Freezing drizzle", "Rain", "Freezing rain", "Snow", "Showers", "Snow showers", "Thunderstorm", ""],
};
const DE: Texts = Texts {
    none: "Nichts vorhanden", offline: "offline", radios: "Funkgeräte", station: "Station", groups: "Gruppen", position: "Position",
    other: "anderer Server", menu: "Menü", back: "Zurück", age: "Alter", from_you: "von dir", now: "jetzt", closed: "Für dieses Funkgerät nicht freigegeben", missing: "Seite nicht gefunden",
    points: ["N", "NO", "O", "SO", "S", "SW", "W", "NW"], comma: true,
    status: "Status", on: "an", off: "aus", up: "verbunden", down: "nicht verbunden",
    ask_on: "Einschalten?", ask_off: "Ausschalten?", yes: "Ja", no: "Nein", is_now: "ist jetzt", is_already: "war schon",
    all_off: "Multi Network ist am Server ausgeschaltet", too_old: "Diese Frage gilt nicht mehr", only_shown: "Vorschau: nichts geschaltet", failed: "Nicht gespeichert",
    width: "Breite", strips: "Karte in Streifen", site: "Standort", not_set: "nicht eingetragen",
    map: "Karte", wide: "Weit", mid: "Mittel", near: "Nah", no_map: "Karte gerade nicht erreichbar",
    of: "von", you: "du", web: "Web",
    distance: "Entfernung", time: "Zeit", latlon: "Breite / Länge", style: "Stiltest", text_only: "Diese Station gibt nur Text weiter", key_works: "Die Zifferntaste geht",
    styles: ["1 Klasse: weiß auf blau", "2 inline: weiß auf rot", "3 Element: weiß auf grün", "4 Tabellenzelle: gelb", "5 Rahmen rundum", "rechts", "6 float", "7 rechtsbündig",
        "8 links", "rechts", "9 fett", "klein", "groß", "10 Link: weiß auf blau", "11 Taste 5 drücken", "12 Symbol", "13 Linie darüber", "14 Abstand rundum"],
    at_present: "Jetzt", high_low: "Höchst / Tiefst", rain: "Regen", forecast: "Vorhersage", no_weather: "Wetter gerade nicht erreichbar", no_place: "Keine Position. Bitte GPS einschalten.",
    days: ["Mo", "Di", "Mi", "Do", "Fr", "Sa", "So"],
    skies: ["Klar", "Heiter", "Wolkig", "Bedeckt", "Nebel", "Nieseln", "Gefr. Nieseln", "Regen", "Gefr. Regen", "Schnee", "Schauer", "Schneeschauer", "Gewitter", ""],
};

impl Texts {
    fn of(l: Language) -> &'static Self { match l { Language::En => &EN, Language::De => &DE } }

    /// Date and time to the second, in the zone of the settings. The year only when it is not
    /// the one of `now_ms`: without it the line fits a small display.
    fn time(&self, cfg: &WapConfig, at_ms: u64, now_ms: u64) -> String {
        let zone = crate::pool_schedule::zone(&cfg.timezone).unwrap_or(jiff::tz::TimeZone::UTC);
        let (Ok(at), Ok(now)) = (jiff::Timestamp::from_millisecond(at_ms as i64), jiff::Timestamp::from_millisecond(now_ms as i64)) else { return "-".into() };
        let (at, now) = (at.to_zoned(zone.clone()), now.to_zoned(zone));
        let format = match (self.comma, at.year() == now.year()) {
            (true, true) => "%d.%m. %H:%M:%S",
            (true, false) => "%d.%m.%Y %H:%M:%S",
            (false, true) => "%d %b %H:%M:%S",
            (false, false) => "%d %b %Y %H:%M:%S",
        };
        format!("{}{}", at.strftime(format), if cfg.timezone.is_empty() { " UTC" } else { "" })
    }

    /// "3 min", "5 h", "2 d": short, for a small display.
    fn age(&self, ms: u64) -> String {
        match ms / 60_000 {
            0 => self.now.into(),
            m if m < 60 => format!("{m} min"),
            m if m < 48 * 60 => format!("{} h", m / 60),
            m => format!("{} d", m / 1440),
        }
    }

    /// "850 m NE", "8.3 km S", "25 km W" from `a` to `b`.
    fn way(&self, a: (f64, f64), b: (f64, f64)) -> String {
        let km = crate::fleet_bulk::distance_km(a, b);
        let far = match km {
            // The limits are where the shorter form would round up to the next one
            k if k < 0.995 => format!("{} m", (k * 100.0).round() as u32 * 10),
            k if k < 9.95 => format!("{k:.1} km"),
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

/// The types set for logins and numbers (`[issi_kinds]`), to tell radios and stations from bridges.
struct Kinds(BTreeMap<String, String>);

impl Kinds {
    fn of(state: &AppState) -> Self { Self(state.issi_kinds.read().map(|k| k.clone()).unwrap_or_default()) }
    fn is(&self, number: &str, kind: &str) -> bool { self.0.get(number).is_some_and(|k| k == kind) }

    /// A login that is no station although it logs in like one: set to Terminal or Bridge, or the
    /// link of another brew-server.
    fn no_station(&self, login: &str, agent: Option<&String>) -> bool {
        self.0.contains_key(login) || agent.is_some_and(|a| a.starts_with("brew-server/"))
    }

    /// A number that is a bridge, or is registered over the login of one.
    fn bridge(&self, inner: &crate::state::Inner, issi: u32) -> bool {
        let number = issi.to_string();
        if self.is(&number, "bridge") { return true; }
        if self.is(&number, "terminal") { return false; }
        let client = inner.subscribers.get(&issi).filter(|s| s.route.path.is_empty()).and_then(|s| inner.clients.get(&s.client_id));
        client.is_some_and(|c| c.mode == ClientMode::Network || c.username.as_ref().is_some_and(|u| self.is(u, "bridge")))
    }
}

struct Station { key: String, name: String, online: bool, at: Option<(f64, f64)>, radios: usize }

/// The stations of this server: connected ones, and those with a place in the settings. No terminals, no bridges.
async fn stations(state: &AppState) -> Vec<Station> {
    let places = state.locations.read().map(|l| l.clone()).unwrap_or_default();
    let fleet_places = crate::fleet_bulk::positions(state);
    // A station can have logins of their own for telemetry and control; Fleet Control knows its Brew login.
    let brew_logins: HashMap<String, String> = state.fleet.lock().unwrap_or_else(|e| e.into_inner()).stations().into_iter().filter_map(|s| Some((s.id, s.brew_login?))).collect();
    let brew_login = |id: &String| brew_logins.get(id).unwrap_or(id).clone();
    let kinds = Kinds::of(state);
    let known: HashSet<String> = state.telemetry.read().await.stations.values().map(|t| brew_login(&t.id)).collect();
    let mut out: BTreeMap<String, Station> = BTreeMap::new();
    for (key, p) in places.iter().filter(|(k, p)| p.icon.as_deref() != Some("terminal") && !kinds.no_station(k, None)) {
        let name = if p.name.trim().is_empty() { key.clone() } else { p.name.clone() };
        let at = Some((p.lat, p.lon)).filter(|(a, o)| crate::fedroute::valid_position(*a, *o));
        // Any login can have a name there. Without a place only a station seen in the telemetry is one for sure.
        if at.is_none() && !known.contains(key) { continue; }
        out.insert(key.clone(), Station { key: key.clone(), name, online: false, at, radios: 0 });
    }
    {
        let inner = state.inner.read().await;
        let mut radios: HashMap<_, usize> = HashMap::new();
        for (&issi, s) in inner.subscribers.iter().filter(|(_, s)| s.route.path.is_empty()) {
            if !kinds.bridge(&inner, issi) { *radios.entry(s.client_id).or_default() += 1; }
        }
        for (id, c) in &inner.clients {
            let Some(login) = c.username.as_ref() else { continue };
            if c.mode != ClientMode::Basestation || kinds.no_station(login, inner.client_agents.get(id)) {
                // An app or a bridge with a place of its own is not a station.
                out.remove(login);
                continue;
            }
            let s = out.entry(login.clone()).or_insert_with(|| Station { key: login.clone(), name: login.clone(), online: false, at: None, radios: 0 });
            s.online = true;
            s.radios += radios.get(id).copied().unwrap_or(0);
        }
    }
    for s in out.values_mut().filter(|s| s.at.is_none()) { s.at = fleet_places.get(&s.key).copied(); }
    // What the station says about itself comes first, as on the map.
    for t in state.telemetry.read().await.stations.values() {
        let Some(s) = out.get_mut(&brew_login(&t.id)) else { continue };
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

/// The radios and terminals registered now, under their home ISSI. No bridges.
async fn radios(state: &Arc<AppState>) -> Vec<Radio> {
    let homes = crate::map_track::visitor_homes(state).await;
    let names: HashMap<String, String> = stations(state).await.into_iter().map(|s| (s.key, s.name)).collect();
    let kinds = Kinds::of(state);
    let mut out: Vec<Radio> = {
        let inner = state.inner.read().await;
        inner.subscribers.iter().filter(|(&issi, _)| !kinds.bridge(&inner, issi)).map(|(&issi, s)| {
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

/// The newest position of each radio under its home ISSI, newest first, without bridges and those the map hides.
async fn positions(state: &Arc<AppState>) -> Vec<crate::telemetry::PositionFix> {
    let homes = crate::map_track::visitor_homes(state).await;
    let home = |i: u32| homes.get(&i).copied().unwrap_or(i);
    let hide = state.map_cfg.read().map(|c| c.hide_offline_after_h).unwrap_or_default();
    let now = crate::telemetry::now_ms();
    let kinds = Kinds::of(state);
    let (online, bridges): (HashSet<u32>, HashSet<u32>) = {
        let inner = state.inner.read().await;
        (inner.subscribers.keys().map(|i| home(*i)).collect(), inner.subscribers.keys().filter(|i| kinds.bridge(&inner, **i)).map(|i| home(*i)).collect())
    };
    let mut seen = HashSet::new();
    let mut fixes = crate::dashboard::collect_positions(state).await;
    fixes.retain_mut(|f| {
        f.issi = home(f.issi);
        !bridges.contains(&f.issi) && !kinds.is(&f.issi.to_string(), "bridge") && !crate::map_track::hidden_offline(online.contains(&f.issi), f.emergency, Some(f), hide, now) && seen.insert(f.issi)
    });
    fixes
}

/// An own page that is a deck of WML, with the way back at the end of its last card; `None` for any other page.
fn deck(own: &str, base: &str, back: &str) -> Option<String> {
    let lower = own.to_ascii_lowercase();
    if !lower.contains("<wml") { return None; }
    let Some(at) = lower.rfind("</card") else { return Some(own.to_owned()) };
    Some(format!("{}<p><a href=\"{}\">{}</a></p>{}", &own[..at], esc(base), esc(back), &own[at..]))
}

fn page(status: StatusCode, title: &str, body: &str) -> Response {
    let html = format!("<!DOCTYPE html><html><head><meta charset=\"utf-8\"><title>{}</title></head><body>{body}</body></html>", esc(title));
    (status, [(header::CONTENT_TYPE, "text/html; charset=utf-8"), (header::CACHE_CONTROL, "no-store")], html).into_response()
}

/// A page built for the browser of a radio, see [`wap_look`]: the station passes its style sheet and its content on.
fn ready(title: &str, style: &str, body: &str) -> Response {
    let html = format!("<!DOCTYPE html><html><head><meta charset=\"utf-8\"><title>{}</title><style>{style}</style></head><body>{body}</body></html>", esc(title));
    let headers = [(header::CONTENT_TYPE, "text/html; charset=utf-8"), (header::CACHE_CONTROL, "no-store"), (header::HeaderName::from_static("x-brew-wap-page"), wap_look::PAGE_READY)];
    (StatusCode::OK, headers, html).into_response()
}

/// `html` of an own page with `with(n)` in the place of each `<img src="picture<n + 1>">`. Where that is `None`, and
/// for every other picture, the tag stays: a station leaves it out.
fn with_pictures(html: &str, mut with: impl FnMut(usize) -> Option<String>) -> String {
    let (lower, mut out, mut done) = (html.to_ascii_lowercase(), String::with_capacity(html.len()), 0);
    while let Some(at) = lower[done..].find("<img").map(|i| done + i) {
        let Some(end) = lower[at..].find('>').map(|i| at + i + 1) else { break };
        let source = lower[at + 4..end].split_once("src=").map(|(_, v)| v.trim_start_matches(['"', '\'']));
        let number = source.and_then(|v| v.strip_prefix("picture")).and_then(|v| v.split(['"', '\'', ' ', '/', '>']).next()).and_then(|n| n.parse::<usize>().ok());
        out.push_str(&html[done..at]);
        match number.and_then(|n| n.checked_sub(1)).and_then(&mut with) { Some(new) => out.push_str(&new), None => out.push_str(&html[at..end]) }
        done = end;
    }
    out + &html[done..]
}

/// Text that somebody has typed, with nothing but links, pictures and letters in it: its lines stay lines.
fn with_lines(html: &str) -> String {
    let is_text = html.split('<').skip(1).all(|tag| {
        let name: String = tag.trim_start_matches('/').chars().take_while(char::is_ascii_alphanumeric).collect();
        ["a", "img", "b", "i", "u", "em", "strong", "big", "small"].contains(&name.to_ascii_lowercase().as_str())
    });
    if is_text { html.trim().replace("\r\n", "\n").replace('\n', "<br>") } else { html.to_owned() }
}

/// The symbol in the title of the page of an entry of the menu.
fn icon(kind: Kind) -> &'static str {
    match kind {
        Kind::Stations => "stations", Kind::Radios => "radios", Kind::Positions => "positions", Kind::Networks => "networks",
        Kind::Pictures | Kind::Picture => "pictures", Kind::Page => "page", Kind::Link => "link", Kind::Weather => "weather",
    }
}

/// For [`Kind::Pictures`]: what the browser of a radio draws of a style sheet. Every line names what it tries, so that a
/// photo of the display tells which of it a look can use. Two pages, each small enough for the shortest
/// answer of such a station. Style sheet and content.
fn style_test(t: &Texts, second: bool, own: &str, symbol: &str, back: &str) -> (String, String) {
    let (s, back_name) = (t.styles.map(wap_look::asc), wap_look::asc(t.back));
    if !second {
        let style = ".a{background-color:#249;color:#fff}.b{border:1px solid #000}.c{float:right}.d{text-align:right}u{background-color:#2a2;color:#fff;text-decoration:none}";
        let body = format!(
            "<div class=\"a\">{}</div><div style=\"background-color:#c22;color:#fff\">{}</div><u>{}</u><br/>\
             <table><tr><td bgcolor=\"#ffcc00\">{}</td></tr></table><div class=\"b\">{}</div><span class=\"c\">{}</span>{}<br/><div class=\"d\">{}</div>\
             <a href=\"{own}/2\">8 - 14</a> | <a href=\"{back}\">{}</a>",
            s[0], s[1], s[2], s[3], s[4], s[5], s[6], s[7], back_name,
        );
        return (style.into(), body);
    }
    let style = ".a{background-color:#249;color:#fff}.e{font-size:small}.f{border-top:2px solid #c22}.g{background-color:#ccd;padding:4px}";
    let body = format!(
        "<table width=\"100%\"><tr><td>{}</td><td align=\"right\">{}</td></tr></table><b>{}</b> <span class=\"e\">{}</span> <big>{}</big><br/>\
         <a class=\"a\" href=\"{own}/key\">{}</a><br/><a accesskey=\"5\" href=\"{own}/key\">{}</a><br/><img alt=\"\" src=\"{symbol}\"/> {}<br/>\
         <div class=\"f\">{}</div><div class=\"g\">{}</div><a href=\"{own}\">1 - 7</a> | <a href=\"{back}\">{}</a>",
        s[8], s[9], s[10], s[11], s[12], s[13], s[14], s[15], s[16], s[17], back_name,
    );
    (style.into(), body)
}

/// A picture has to fit into one answer of the station.
#[cfg(test)]
const PICTURE_MAX: usize = 541;
/// For [`Kind::Pictures`]: name, content type, bytes.
const PICTURES: [(&str, &str, &[u8]); 11] = [
    ("sample.png", "image/png", include_bytes!("../assets/wap/sample.png")),
    ("sample.gif", "image/gif", include_bytes!("../assets/wap/sample.gif")),
    ("sample.jpg", "image/jpeg", include_bytes!("../assets/wap/sample.jpg")),
    ("sample.wbmp", "image/vnd.wap.wbmp", include_bytes!("../assets/wap/sample.wbmp")),
    ("width-120.png", "image/png", include_bytes!("../assets/wap/width-120.png")),
    ("width-160.png", "image/png", include_bytes!("../assets/wap/width-160.png")),
    ("width-200.png", "image/png", include_bytes!("../assets/wap/width-200.png")),
    ("width-240.png", "image/png", include_bytes!("../assets/wap/width-240.png")),
    ("strip-1.png", "image/png", include_bytes!("../assets/wap/strip-1.png")),
    ("strip-2.png", "image/png", include_bytes!("../assets/wap/strip-2.png")),
    ("strip-3.png", "image/png", include_bytes!("../assets/wap/strip-3.png")),
];

/// The maps of a place: last part of the address and zoom.
const ZOOMS: [(&str, u8); 3] = [("map", crate::wap_map::WIDE), ("mid", crate::wap_map::MID), ("near", crate::wap_map::NEAR)];
/// Octets of a name above a map.
const NAME_MAX: usize = 20;

/// The lines of a page, with the way back to its list (`back`, below the menu) and to the menu. `out` is the page in
/// the look `text`, `rows` is what the look for a radio is made of; `icon` is the symbol in the titles that follow.
struct Lines<'a> {
    base: &'a str, id: &'a str, t: &'static Texts, back: Option<&'a str>, out: String, rows: Vec<Row>, dress: &'a Dress, icon: &'static str,
    /// Octets a strip of a map or a picture may have for the radio that asks.
    strip: usize,
}

impl Lines<'_> {
    fn plain(&mut self, s: &str) { let _ = write!(self.out, "{}<br>", esc(s)); }
    fn text(&mut self, s: &str) { self.plain(s); self.rows.push(Row::text(s)); }
    /// A value that only a look with room for it shows with its name.
    fn value(&mut self, label: &str, value: &str) {
        self.plain(value);
        self.rows.push(Row::Field { label: label.into(), value: vec![value.into()] });
    }
    /// A value that every look shows with its name.
    fn field(&mut self, label: &str, value: &str) {
        let line = format!("{label}: {value}");
        self.plain(&line);
        self.rows.push(Row::Field { label: label.into(), value: vec![value.into()] });
    }
    fn link(&mut self, path: &str, name: &str, more: &str) {
        let _ = write!(self.out, "<a href=\"{}/{path}\">{}</a>{}{}<br>", self.base, esc(name), if more.is_empty() { "" } else { " " }, esc(more));
        self.rows.push(Row::Entry { to: format!("{}/{path}", self.base), name: name.into(), more: more.into(), on: None });
    }
    /// A name for the lines below it, on a band where a look has one.
    fn band(&mut self, name: &str) {
        self.plain(name);
        self.rows.push(Row::Field { label: name.into(), value: Vec::new() });
    }
    /// A line with a symbol in front of it where a look shows one, and with `word` for it where not.
    fn mark(&mut self, src: String, name: &str, more: &str, word: &str) {
        let line: Vec<&str> = [name, more, word].into_iter().filter(|s| !s.is_empty()).collect();
        self.plain(&line.join(" "));
        self.rows.push(Row::Mark { src, name: name.into(), more: more.into() });
    }
    /// The name of a page without a list, where a look has a place for it.
    fn title(&mut self, name: &str) { self.rows.push(Row::Title { name: name.into(), more: String::new(), icon: self.icon, before: None, after: None }); }
    /// A list starts with its name and how many entries it has.
    fn count(&mut self, name: &str, entries: usize) {
        if entries > 0 { self.plain(&format!("{name} {entries}")); }
        let more = if entries > 0 { entries.to_string() } else { String::new() };
        self.rows.push(Row::Title { name: name.into(), more, icon: self.icon, before: None, after: None });
    }
    /// The name of what the page shows, with a way to the one before and after it in the list.
    /// Below it `more` and where it is in the list.
    fn head(&mut self, name: &str, more: &str, keys: &[String], key: &str) {
        let at = keys.iter().position(|k| k == key);
        let to = |to: Option<&String>| to.map(|k| format!("{}/{}/{k}", self.base, self.id));
        let (before, after) = (to(at.and_then(|i| keys.get(i.checked_sub(1)?))), to(at.and_then(|i| keys.get(i + 1))));
        let way = |to: &Option<String>, sign: &str| to.as_ref().map(|to| format!("<a href=\"{to}\">{sign}</a>")).unwrap_or_default();
        let _ = write!(self.out, "{}<br>", [way(&before, "&lt;"), esc(name), way(&after, "&gt;")].iter().filter(|s| !s.is_empty()).map(String::as_str).collect::<Vec<_>>().join(" "));
        let place = at.filter(|_| keys.len() > 1).map(|i| format!("{} {} {}", i + 1, self.t.of, keys.len()));
        let short = at.filter(|_| keys.len() > 1).map(|i| format!("{}/{}", i + 1, keys.len())).unwrap_or_default();
        self.rows.push(Row::Title { name: name.into(), more: short, icon: self.icon, before, after });
        match (more.is_empty(), place) {
            (true, Some(place)) => self.plain(&place),
            (false, Some(place)) => { self.plain(&format!("{more} ({place})")); self.rows.push(Row::text(more)); }
            (false, None) => self.text(more),
            (true, None) => {}
        }
    }
    /// How far it is from the asking radio.
    fn far(&mut self, own: Option<(f64, f64)>, at: (f64, f64)) {
        let Some(own) = own else { return };
        let way = self.t.way(own, at);
        let line = format!("{way} {}", self.t.from_you);
        self.plain(&line);
        self.rows.push(Row::Field { label: self.t.distance.into(), value: vec![way] });
    }
    /// A picture of this entry. A station passes on what fits into one answer.
    fn picture(&mut self, name: &str, file: &str) {
        let label = if name.is_empty() { String::new() } else { format!("{name}<br>") };
        let _ = write!(self.out, "{label}<img src=\"{}/{}/{file}\" alt=\"-\"><br>", self.base, self.id);
        self.rows.push(Row::Picture { label: name.into(), src: format!("{}/{}/{file}", self.base, self.id) });
    }
    /// Locator, latitude and longitude, each on a line of its own.
    fn place(&mut self, lat: f64, lon: f64) {
        let p = &self.t.points;
        let side = |value: f64, plus: usize, minus: usize| format!("{:.5} {}", value.abs(), p[if value < 0.0 { minus } else { plus }]);
        let [locator, lat, lon] = [locator(lat, lon), side(lat, 0, 4), side(lon, 2, 6)];
        for s in [&locator, &lat, &lon] { self.plain(s); }
        self.rows.push(Row::Field { label: "Locator".into(), value: vec![locator] });
        self.rows.push(Row::Field { label: self.t.latlon.into(), value: vec![lat, lon] });
    }
    /// The page with the map of a place at zoom `z`, and the ways to the other zooms. These are
    /// above the map: what does not fit on one page of a station goes to a second one.
    async fn map(mut self, state: &AppState, look: crate::wap_map::Look, name: &str, at: (f64, f64), z: u8, title: &str) -> Response {
        use crate::wap_map::View;
        let place = self.back.unwrap_or(self.id);
        // Short enough for all strips to stay on the page.
        let mut short = String::new();
        for c in name.chars() { if short.len() + c.len_utf8() > NAME_MAX { break; } short.push(c); }
        self.plain(short.trim_end());
        self.rows.push(Row::Title { name: short.trim_end().into(), more: String::new(), icon: "map", before: None, after: None });
        let ways: Vec<(Option<String>, String)> = ZOOMS.iter().map(|(to, zoom)| {
            let name = match *to { "map" => self.t.wide, "mid" => self.t.mid, _ => self.t.near };
            ((*zoom != z).then(|| format!("{}/{place}/{to}", self.base)), name.to_owned())
        }).collect();
        let zooms: Vec<String> = ways.iter().map(|(to, name)| to.as_ref().map_or_else(|| name.clone(), |to| format!("<a href=\"{to}\">{name}</a>"))).collect();
        let _ = write!(self.out, "{}<br>", zooms.join(" "));
        self.rows.push(Row::Ways(ways));
        let view = View::at(at.0, at.1, z);
        let strips = match view { Some(v) => state.wap_maps.strips_of(v, look, self.strip).await, None => None };
        if let (Some(v), Some(strips)) = (view, strips) {
            for n in 0..strips.len() { self.picture("", &v.file_of(look, n, self.strip)); }
            self.text("© OpenStreetMap");
        } else {
            self.text(self.t.no_map);
        }
        let _ = write!(self.out, "<a href=\"{}/{place}\">{}</a>", self.base, self.t.back);
        self.rows.push(Row::Foot(vec![(format!("{}/{place}", self.base), self.t.back.into())]));
        self.end(title)
    }
    fn done(mut self, title: &str) -> Response {
        if self.out.is_empty() { self.text(self.t.none); }
        // From a list the menu is the way back. Below it both ways are on one line.
        let (base, t) = (self.base, self.t);
        let _ = match self.back {
            Some(list) => write!(self.out, "<a href=\"{base}/{list}\">{}</a> | <a href=\"{base}\">{}</a>", t.back, t.menu),
            None => write!(self.out, "<a href=\"{base}\">{}</a>", t.back),
        };
        self.rows.push(Row::Foot(match self.back {
            Some(list) => vec![(format!("{base}/{list}"), t.back.into()), (base.into(), t.menu.into())],
            None => vec![(base.into(), t.back.into())],
        }));
        self.end(title)
    }
    /// The page in the look of the settings for a station that passes that on, else as text.
    fn end(self, title: &str) -> Response {
        match self.dress.page(&self.rows) {
            Some((style, body)) => ready(title, &style, &body),
            None => page(StatusCode::OK, title, &self.out),
        }
    }
}

/// The page at `path` (below `/brew/wap`, without slashes around it) for `asker`; `base` is the address of the menu.
pub async fn render(state: &Arc<AppState>, cfg: &WapConfig, base: &str, path: &str, asker: &Asker) -> Response {
    let (asked, path) = Language::split(path);
    let asked = asked.filter(|_| cfg.language_choice);
    let known = asker.issis.first().copied();
    if let (Some(l), Some(issi), "", false) = (asked, known, path, asker.preview) { state.wap_languages.choose(issi, l); }
    let own = asked.or_else(|| state.wap_languages.of(known?).filter(|_| cfg.language_choice && !asker.preview));
    let language = own.unwrap_or(cfg.language);
    let with_language = own.map(|l| format!("{base}/{}", l.part()));
    let all = base;
    let base = with_language.as_deref().unwrap_or(base);
    let t = Texts::of(language);
    // `<page>/~<n>`: part n of a page that is longer than one answer in its look.
    let (path, part) = {
        let (front, last) = path.rsplit_once('/').unwrap_or(("", path));
        last.strip_prefix('~').and_then(|n| n.parse::<usize>().ok()).map_or((path, 0), |n| (front, n))
    };
    let here = if path.is_empty() { base.to_owned() } else { format!("{base}/{path}") };
    let dress = Dress { look: cfg.look, room: asker.room, menu: all.to_owned(), own: here, query: String::new(), part };
    let (id, rest) = path.split_once('/').map_or((path, None), |(id, rest)| (id, Some(rest)));
    if id.is_empty() {
        let mut out = format!("<b>{}</b><br>", esc(&cfg.title));
        let mut rows = vec![Row::Title { name: cfg.title.clone(), more: String::new(), icon: wap_look::MENU_ICON, before: None, after: None }];
        for i in cfg.items.iter().filter(|i| i.open_for(asker)) {
            let to = match i.kind {
                Kind::Link => i.url.clone(),
                Kind::Networks => format!("{base}/{}?{}", i.id, stamp()),
                _ => format!("{base}/{}", i.id),
            };
            // What is behind the entry: how many and an arrow where it opens a menu of its own, or that it leaves the server
            let more = match i.kind {
                Kind::Stations => format!("{} >", stations(state).await.len()),
                Kind::Radios => format!("{} >", radios(state).await.len()),
                Kind::Positions => format!("{} >", positions(state).await.len()),
                Kind::Networks => ">".to_owned(),
                Kind::Link => format!("({})", t.web),
                Kind::Page | Kind::Pictures | Kind::Picture | Kind::Weather => String::new(),
            };
            let _ = write!(out, "<a href=\"{}\">{}</a>{}{}<br>", esc(&to), esc(i.name(language)), if more.is_empty() { "" } else { " " }, esc(&more));
            rows.push(Row::Entry { to, name: i.name(language).into(), more, on: None });
        }
        if cfg.language_choice {
            let other = language.other();
            let _ = write!(out, "<a href=\"{all}/{}\">{}</a><br>", other.part(), other.name());
            rows.push(Row::Entry { to: format!("{all}/{}", other.part()), name: other.name().into(), more: String::new(), on: None });
        }
        rows.push(Row::Start(base.to_owned(), t.back.into()));
        return match dress.page(&rows) {
            Some((style, body)) => ready(&cfg.title, &style, &body),
            None => page(StatusCode::OK, &cfg.title, &out),
        };
    }
    let back = |status, text: &str| page(status, &cfg.title, &format!("{}<br><a href=\"{base}\">{}</a>", esc(text), t.menu));
    // The symbols of the titles are open to every station.
    if id == wap_look::ICONS {
        let of = |set: &str| rest.and_then(|f| f.strip_prefix(set)).and_then(|f| f.strip_prefix('/')).and_then(|f| f.strip_suffix(".png"));
        let (band, sky) = (of(wap_look::BAND_ICONS), of(crate::wap_weather::SKY_ICONS));
        let file = wap_look::BAND_FILES.iter().find(|(name, _)| band == Some(*name)).or_else(|| crate::wap_weather::SKY_FILES.iter().find(|(name, _)| sky == Some(*name)));
        return match file {
            Some((_, png)) => (StatusCode::OK, [(header::CONTENT_TYPE, "image/png"), (header::CACHE_CONTROL, "no-store")], *png).into_response(),
            None => back(StatusCode::NOT_FOUND, t.missing),
        };
    }
    let Some(item) = cfg.items.iter().find(|i| i.id == id && !i.hidden) else { return back(StatusCode::NOT_FOUND, t.missing) };
    if !item.open_for(asker) { return back(StatusCode::FORBIDDEN, t.closed); }
    // `<key>/map`, `<key>/mid` and `<key>/near`: the maps of a place, with the place as the way back.
    let (rest, map) = match rest.and_then(|r| r.rsplit_once('/')) {
        Some((key, zoom)) if cfg.map => ZOOMS.iter().find(|(to, _)| *to == zoom).map_or((rest, None), |(_, z)| (Some(key), Some(*z))),
        _ => (rest, None),
    };
    let place = format!("{id}/{}", rest.unwrap_or_default());
    let mut l = Lines { base, id, t, back: rest.map(|_| if map.is_some() { place.as_str() } else { id }), out: String::new(), rows: Vec::new(), dress: &dress, icon: icon(item.kind), strip: crate::wap_map::strip_octets(asker.picture) };
    let now = crate::telemetry::now_ms();
    let title = item.name(language);
    match (item.kind, rest) {
        (Kind::Page, None) => {
            let own = &item.html;
            // A deck of WML stays one: the station reads it, also for a radio that takes XHTML.
            if let Some(deck) = deck(own, base, t.back) {
                return (StatusCode::OK, [(header::CONTENT_TYPE, "text/vnd.wap.wml; charset=utf-8"), (header::CACHE_CONTROL, "no-store")], deck).into_response();
            }
            // Its pictures go out in strips below each other, like a picture of its own.
            let own = with_pictures(&with_lines(own), |n| {
                let text = item.pictures.get(n).filter(|p| !p.is_empty())?;
                let strips = crate::wap_picture::Picture::kept(text).ok()?.strips_of(l.strip)?.len();
                Some((0..strips).map(|s| format!("<img src=\"{base}/{id}/{}\" alt=\"-\">", crate::wap_picture::file_of(text, s, l.strip))).collect::<Vec<_>>().join("<br>"))
            });
            let whole = own.to_ascii_lowercase().contains("<html");
            let back = format!("<br><a href=\"{base}\">{}</a>", t.back);
            if !whole { return page(StatusCode::OK, title, &format!("{own}{back}")); }
            // The way back goes to the end of the page, in front of its closing tag.
            let at = own.to_ascii_lowercase().rfind("</body").unwrap_or(own.len());
            let html = format!("{}{back}{}", &own[..at], &own[at..]);
            (StatusCode::OK, [(header::CONTENT_TYPE, "text/html; charset=utf-8"), (header::CACHE_CONTROL, "no-store")], html).into_response()
        }
        (Kind::Link, None) => (StatusCode::FOUND, [(header::LOCATION, item.url.clone())]).into_response(),
        (Kind::Stations, None) => {
            let (all, own) = (stations(state).await, own_place(state, asker).await);
            l.count(title, all.len());
            for s in all {
                let more = if s.online { own.zip(s.at).map(|(own, at)| t.way(own, at)).unwrap_or_default() } else { t.offline.to_owned() };
                l.link(&format!("{id}/{}", s.key), &s.name, &more);
            }
            l.done(title)
        }
        (Kind::Stations | Kind::Positions, Some(file)) if cfg.map && file.starts_with("map-") => {
            let strip = match crate::wap_map::View::parse(file) {
                Some((view, look, n, octets)) => state.wap_maps.strips_of(view, look, octets).await.and_then(|s| s.get(n).cloned()),
                None => None,
            };
            match strip {
                Some(png) => (StatusCode::OK, [(header::CONTENT_TYPE, "image/png"), (header::CACHE_CONTROL, "no-store")], png).into_response(),
                None => back(StatusCode::NOT_FOUND, t.missing),
            }
        }
        (Kind::Stations, Some(key)) => {
            let all = stations(state).await;
            let Some(s) = all.iter().find(|s| s.key == key) else { return back(StatusCode::NOT_FOUND, t.missing) };
            if let (Some(z), Some(at)) = (map, s.at) { return l.map(state, cfg.map_look, &s.name, at, z, title).await; }
            l.head(&s.name, "", &all.iter().map(|s| s.key.clone()).collect::<Vec<_>>(), key);
            if s.online { l.field(t.radios, &s.radios.to_string()); } else { l.text(t.offline); }
            let Some(at) = s.at else {
                l.field(t.site, t.not_set);
                return l.done(title);
            };
            l.far(own_place(state, asker).await, at);
            l.place(at.0, at.1);
            l.icon = "map";
            if cfg.map { l.link(&format!("{place}/map"), t.map, ""); }
            l.done(title)
        }
        (Kind::Radios, None) => {
            let all = radios(state).await;
            l.count(title, all.len());
            for r in all { l.link(&format!("{id}/{}", r.issi), &r.name, ""); }
            l.done(title)
        }
        (Kind::Radios, Some(issi)) => {
            let all = radios(state).await;
            let Some(r) = all.iter().find(|r| r.issi.to_string() == issi) else { return back(StatusCode::NOT_FOUND, t.missing) };
            let call = name_of(state, r.issi);
            l.head(call.as_deref().unwrap_or(issi), call.as_ref().map_or("", |_| issi), &all.iter().map(|r| r.issi.to_string()).collect::<Vec<_>>(), issi);
            l.field(t.station, r.station.as_deref().unwrap_or(t.other));
            if !r.groups.is_empty() { l.field(t.groups, &r.groups.iter().map(u32::to_string).collect::<Vec<_>>().join(", ")); }
            // The position has its own right.
            l.icon = "positions";
            if let Some(p) = cfg.items.iter().find(|i| i.kind == Kind::Positions && i.open_for(asker)) {
                if positions(state).await.iter().any(|f| f.issi == r.issi) { l.link(&format!("{}/{}", p.id, r.issi), t.position, ""); }
            }
            l.done(title)
        }
        (Kind::Positions, None) => {
            let (all, own) = positions_for(state, asker).await;
            l.count(title, all.len());
            for f in all {
                let (age, is_own) = (now.saturating_sub(f.at_ms), asker.issis.contains(&f.issi));
                // The age only when it is worth a word: a line of the display is short
                let mut more = Vec::new();
                if f.emergency { more.push("SOS".to_owned()); }
                if age >= 60_000 { more.push(t.age(age)); }
                if is_own { more.push(format!("({})", t.you)); } else if let Some(own) = own { more.push(t.way(own, (f.lat, f.lon))); }
                if more.is_empty() { more.push(t.now.to_owned()); }
                l.link(&format!("{id}/{}", f.issi), &name_of(state, f.issi).unwrap_or_else(|| f.issi.to_string()), &more.join(", "));
            }
            l.done(title)
        }
        (Kind::Positions, Some(issi)) => {
            let (all, own) = positions_for(state, asker).await;
            let Some(f) = all.iter().find(|f| f.issi.to_string() == issi) else { return back(StatusCode::NOT_FOUND, t.missing) };
            if let Some(z) = map { return l.map(state, cfg.map_look, &named(state, f.issi), (f.lat, f.lon), z, title).await; }
            let call = name_of(state, f.issi);
            l.head(call.as_deref().unwrap_or(issi), call.as_ref().map_or("", |_| issi), &all.iter().map(|f| f.issi.to_string()).collect::<Vec<_>>(), issi);
            if f.emergency { l.text("SOS"); }
            l.far(own.filter(|_| !asker.issis.contains(&f.issi)), (f.lat, f.lon));
            l.value(t.time, &t.time(cfg, f.at_ms, now));
            if now.saturating_sub(f.at_ms) >= 60_000 { l.field(t.age, &t.age(now.saturating_sub(f.at_ms))); }
            l.place(f.lat, f.lon);
            l.icon = "map";
            if cfg.map { l.link(&format!("{place}/map"), t.map, ""); }
            l.done(title)
        }
        (Kind::Weather, None) => Box::pin(weather(l, state, cfg, asker, language, all, title)).await,
        (Kind::Pictures, None) => {
            l.title(title);
            for (name, file) in [("PNG", "sample.png"), ("GIF", "sample.gif"), ("JPEG", "sample.jpg"), ("WBMP", "sample.wbmp")] { l.picture(name, file); }
            l.link(&format!("{id}/width"), t.width, "");
            l.link(&format!("{id}/strips"), t.strips, "");
            l.link(&format!("{id}/style"), t.style, "");
            l.done(title)
        }
        // What the browser of the radio draws of a style sheet: in both looks, for a station that passes it on.
        (Kind::Pictures, Some("style" | "style/2")) => {
            let second = rest == Some("style/2");
            let symbol = format!("{all}/{}/{}/stations.png", wap_look::ICONS, wap_look::BAND_ICONS);
            let (style, body) = style_test(t, second, &format!("{base}/{id}/style"), &symbol, &format!("{base}/{id}"));
            if asker.room < wap_look::wire(&style) + wap_look::wire(&body) { l.title(t.style); l.text(t.text_only); return l.done(title); }
            ready(title, &style, &body)
        }
        (Kind::Pictures, Some("style/key")) => {
            l.title(t.style);
            l.text(t.key_works);
            l.done(title)
        }
        (Kind::Pictures, Some("width")) => {
            l.title(t.width);
            for (name, file) in [("120", "width-120.png"), ("160", "width-160.png"), ("200", "width-200.png"), ("240", "width-240.png")] { l.picture(name, file); }
            l.done(title)
        }
        (Kind::Pictures, Some("strips")) => {
            l.title(t.strips);
            for file in ["strip-1.png", "strip-2.png", "strip-3.png"] { l.picture("", file); }
            l.done(title)
        }
        (Kind::Pictures, Some(file)) => match PICTURES.iter().find(|(name, ..)| *name == file) {
            Some((_, kind, bytes)) => (StatusCode::OK, [(header::CONTENT_TYPE, *kind), (header::CACHE_CONTROL, "no-store")], *bytes).into_response(),
            None => back(StatusCode::NOT_FOUND, t.missing),
        },
        // An own picture, in strips like a map.
        (Kind::Picture, None) => {
            l.title(title);
            match crate::wap_picture::Picture::kept(&item.picture).ok().and_then(|p| p.strips_of(l.strip)) {
                Some(strips) => for n in 0..strips.len() { l.picture("", &crate::wap_picture::file_of(&item.picture, n, l.strip)); },
                None => l.text(t.missing),
            }
            l.done(title)
        }
        (Kind::Picture | Kind::Page, Some(file)) => {
            let strip = item.pictures.iter().chain([&item.picture]).filter(|p| !p.is_empty()).find_map(|p| {
                let (n, octets) = crate::wap_picture::strip_of(p, file)?;
                crate::wap_picture::Picture::kept(p).ok()?.strips_of(octets)?.into_iter().nth(n)
            });
            match strip {
                Some(png) => (StatusCode::OK, [(header::CONTENT_TYPE, "image/png"), (header::CACHE_CONTROL, "no-store")], png).into_response(),
                None => back(StatusCode::NOT_FOUND, t.missing),
            }
        }
        (Kind::Networks, rest) => networks(state, &cfg.title, item, base, t, rest.unwrap_or_default(), asker, &dress).await,
        _ => back(StatusCode::NOT_FOUND, t.missing),
    }
}

/// Makes an address new. Stations keep a page for a moment, and a state that
/// has just been switched must not come from there.
fn stamp() -> String { format!("{:x}", crate::telemetry::now_ms()) }

/// A question that waits for its *Yes*.
struct Ask { issi: u32, network: String, on: bool, since: Instant }

/// The open questions, by the last part of the address of *Yes*.
#[derive(Default)]
pub struct Asks(Mutex<HashMap<String, Ask>>);

impl Asks {
    fn add(&self, ask: Ask) -> String {
        let key = uuid::Uuid::new_v4().simple().to_string()[..12].to_owned();
        let mut open = self.0.lock().unwrap_or_else(|e| e.into_inner());
        open.retain(|_, a| a.since.elapsed() < ASK_FOR);
        open.insert(key.clone(), ask);
        key
    }

    /// Takes the question of `issi` out: it is answered once.
    fn take(&self, key: &str, issi: u32) -> Option<Ask> {
        let mut open = self.0.lock().unwrap_or_else(|e| e.into_inner());
        open.retain(|_, a| a.since.elapsed() < ASK_FOR);
        if open.get(key)?.issi != issi { return None; }
        open.remove(key)
    }
}

/// The switches of Multi Network: the list, `<slot>`, `<slot>/on`, `<slot>/off` (the question)
/// and `yes/<key>` (the answer). The main switch is only on the dashboard.
async fn networks(state: &Arc<AppState>, menu: &str, item: &WapItem, base: &str, t: &'static Texts, rest: &str, asker: &Asker, dress: &Dress) -> Response {
    let cfg = state.networks.read().map(|c| c.clone()).unwrap_or_default();
    let slots = state.netlinks.slots(&cfg);
    let word = |on| if on { t.on } else { t.off };
    let id = &item.id;
    let is_on = |cfg: &crate::config::MultiNetworkConfig, n: &str| cfg.networks.iter().find(|x| x.name == n).map(|x| x.enabled);
    // In the order of the dashboard.
    let listed: Vec<(u8, &str)> = cfg.networks.iter().filter_map(|n| Some((slots.get(&n.name).copied()?, n.name.as_str()))).collect();
    // Every link is new, see `stamp`. The menu too: its link to this page is.
    let now = stamp();
    let to = |path: &str| format!("{base}/{path}?{now}");
    let link = |path: &str, name: &str| format!("<a href=\"{}\">{}</a><br>", to(path), esc(name));
    let entry = |path: &str, name: &str, more: &str, on| Row::Entry { to: to(path), name: name.into(), more: more.into(), on };
    let title = |name: &str, more: String, before, after| Row::Title { name: name.into(), more, icon: "networks", before, after };
    let dress = Dress { query: format!("?{now}"), ..dress.clone() };
    let done = |status, mut out: String, mut rows: Vec<Row>| {
        // From the list the menu is the way back, below it both ways are on one line, as in `Lines::done`.
        let _ = match rest.is_empty() {
            true => write!(out, "<a href=\"{base}?{now}\">{}</a>", t.back),
            false => write!(out, "<a href=\"{base}/{id}?{now}\">{}</a> | <a href=\"{base}?{now}\">{}</a>", t.back, t.menu),
        };
        rows.push(Row::Foot(match rest.is_empty() {
            true => vec![(format!("{base}?{now}"), t.back.into())],
            false => vec![(to(id), t.back.into()), (format!("{base}?{now}"), t.menu.into())],
        }));
        match dress.page(&rows) {
            Some((style, body)) if status == StatusCode::OK => ready(menu, &style, &body),
            _ => page(status, menu, &out),
        }
    };
    let missing = || done(StatusCode::NOT_FOUND, format!("{}<br>", t.missing), Vec::new());
    if rest.is_empty() {
        let mut out = format!("<b>{}</b><br>", esc(&item.title));
        let mut rows = vec![title(&item.title, String::new(), None, None)];
        if cfg.networks.is_empty() { let _ = write!(out, "{}<br>", t.none); rows.push(Row::text(t.none)); return done(StatusCode::OK, out, rows); }
        if !cfg.enabled { let _ = write!(out, "{}<br>", t.all_off); rows.push(Row::text(t.all_off)); }
        for (s, n) in &listed {
            let on = is_on(&cfg, n).unwrap_or(false);
            let _ = write!(out, "{} {}<br>", link(&format!("{id}/{s}"), n).replace("<br>", ""), word(on));
            rows.push(entry(&format!("{id}/{s}"), n, word(on), Some(on)));
        }
        return done(StatusCode::OK, out, rows);
    }
    let (first, second) = rest.split_once('/').unwrap_or((rest, ""));
    if first == "yes" {
        let Some(ask) = asker.issis.first().and_then(|i| state.wap_asks.take(second, *i)) else {
            return done(StatusCode::OK, format!("{}<br>", t.too_old), vec![Row::text(t.too_old)]);
        };
        let mut out = format!("{}<br>", esc(&ask.network));
        let mut rows = vec![title(&ask.network, String::new(), None, None)];
        let Some(was) = is_on(&cfg, &ask.network) else { return missing() };
        if was == ask.on {
            let _ = write!(out, "{} {}<br>", t.is_already, word(ask.on));
            rows.push(Row::text(format!("{} {}", t.is_already, word(ask.on))));
        } else {
            let mut new = cfg.clone();
            for x in new.networks.iter_mut().filter(|x| x.name == ask.network) { x.enabled = ask.on; }
            tracing::warn!(issi = ask.issi, network = %ask.network, on = ask.on, "Multi Network switched by a radio (WAP)");
            if let Err(e) = crate::netlink::apply(state, new, &format!("WAP, ISSI {}", ask.issi)).await {
                tracing::error!(error = %e, "Multi Network switch of a radio (WAP)");
                let _ = write!(out, "{}<br>", t.failed);
                rows.push(Row::text(t.failed));
            }
            // What is really set, also after an error.
            let set = state.networks.read().ok().and_then(|c| is_on(&c, &ask.network)).unwrap_or(was);
            let _ = write!(out, "{} {}<br>", t.is_now, word(set));
            rows.push(Row::text(format!("{} {}", t.is_now, word(set))));
        }
        if let Some(s) = slots.get(&ask.network) {
            let _ = write!(out, "{}", link(&format!("{id}/{s}"), t.status));
            rows.push(entry(&format!("{id}/{s}"), t.status, "", None));
        }
        return done(StatusCode::OK, out, rows);
    }
    let Ok(slot) = first.parse::<u8>() else { return missing() };
    let Some(at) = listed.iter().position(|(s, _)| *s == slot) else { return missing() };
    let network = listed[at].1;
    let Some(on) = is_on(&cfg, network) else { return missing() };
    let mut out = format!("<b>{}</b><br>", esc(network));
    let mut rows = Vec::new();
    match second {
        "" => {
            // A way to the network before and after it.
            let (before, after) = (at.checked_sub(1).and_then(|i| listed.get(i)), listed.get(at + 1));
            let way = |to: Option<&(u8, &str)>, sign| to.map(|(s, _)| link(&format!("{id}/{s}"), sign).replace("<br>", "")).unwrap_or_default();
            out = format!("{} <b>{}</b> {}", way(before, "<"), esc(network), way(after, ">")).trim().to_owned() + "<br>";
            let place = if listed.len() > 1 { format!("{}/{}", at + 1, listed.len()) } else { String::new() };
            let address = |net: Option<&(u8, &str)>| net.map(|(s, _)| to(&format!("{id}/{s}")));
            rows.push(title(network, place, address(before), address(after)));
            let mut status = word(on).to_owned();
            if on && cfg.enabled { let _ = write!(status, ", {}", if crate::netlink::connected(state).contains(network) { t.up } else { t.down }); }
            let _ = write!(out, "{}: {status}<br>", t.status);
            rows.push(Row::Field { label: t.status.into(), value: vec![status] });
            if !cfg.enabled { let _ = write!(out, "{}<br>", t.all_off); rows.push(Row::text(t.all_off)); }
            for (path, on) in [("on", true), ("off", false)] {
                let mut w = word(on).to_owned();
                w[..1].make_ascii_uppercase();
                let _ = write!(out, "{}", link(&format!("{id}/{slot}/{path}"), &w));
                rows.push(entry(&format!("{id}/{slot}/{path}"), &w, "", None));
            }
        }
        "on" | "off" => {
            let want = second == "on";
            let question = if want { t.ask_on } else { t.ask_off };
            let _ = write!(out, "{question}<br>");
            rows.extend([title(network, String::new(), None, None), Row::text(question)]);
            if asker.preview {
                let _ = write!(out, "{}<br>", t.only_shown);
                rows.push(Row::text(t.only_shown));
            } else if let Some(&issi) = asker.issis.first() {
                let key = state.wap_asks.add(Ask { issi, network: network.to_owned(), on: want, since: Instant::now() });
                let _ = write!(out, "{}", link(&format!("{id}/yes/{key}"), t.yes));
                rows.push(entry(&format!("{id}/yes/{key}"), t.yes, "", None));
            }
            let _ = write!(out, "{}", link(&format!("{id}/{slot}"), t.no));
            rows.push(entry(&format!("{id}/{slot}"), t.no, "", None));
        }
        _ => return missing(),
    }
    done(StatusCode::OK, out, rows)
}

/// The positions in the order of their list, and where the asking radio is itself: emergencies
/// first, then the nearest, the asking radio last. Without its place the newest comes first.
async fn positions_for(state: &Arc<AppState>, asker: &Asker) -> (Vec<crate::telemetry::PositionFix>, Option<(f64, f64)>) {
    let mut all = positions(state).await;
    let own = all.iter().find(|f| asker.issis.contains(&f.issi)).map(|f| (f.lat, f.lon));
    if let Some(own) = own {
        let key = |f: &crate::telemetry::PositionFix| (asker.issis.contains(&f.issi), !f.emergency, crate::fleet_bulk::distance_km(own, (f.lat, f.lon)));
        all.sort_by(|a, b| { let (a, b) = (key(a), key(b)); (a.0, a.1).cmp(&(b.0, b.1)).then(a.2.total_cmp(&b.2)) });
    }
    (all, own)
}

/// The page of [`Kind::Weather`]: the weather where the radio is that asks. A future of its own: with the two
/// requests it waits for it is too large for the one of [`render`].
async fn weather(mut l: Lines<'_>, state: &Arc<AppState>, cfg: &WapConfig, asker: &Asker, language: Language, all: &str, title: &str) -> Response {
    let t = l.t;
    l.title(title);
    // Where the radio is itself, else where its station is. The preview has no station: the first with a place.
    let own = own_place(state, asker).await;
    let station = match (own, &asker.station) {
        (Some(_), _) => None,
        (None, Some(login)) => stations(state).await.into_iter().find(|s| s.key == *login).and_then(|s| Some((s.at?, s.name))),
        (None, None) if asker.preview => stations(state).await.into_iter().find_map(|s| Some((s.at?, s.name))),
        (None, None) => None,
    };
    let place = own.or(station.as_ref().map(|s| s.0));
    // What leaves the server is the place on the grid of the settings
    let Some(spot) = place.and_then(|(lat, lon)| crate::wap_weather::Spot::at(lat, lon, cfg.weather_accuracy)) else {
        l.text(t.no_place);
        return l.done(title);
    };
    let (report, name) = tokio::join!(state.wap_weather.report(spot), async {
        if cfg.weather_place { state.wap_weather.name(spot, language.code()).await } else { None }
    });
    let Some(report) = report else {
        l.text(t.no_weather);
        return l.done(title);
    };
    let credit = if name.is_some() { "Open-Meteo.com, © OpenStreetMap" } else { "Open-Meteo.com" };
    l.text(&name.unwrap_or_else(|| locator(spot.lat(), spot.lon())));
    if let Some((_, station)) = &station { l.text(&format!("{}: {station}", t.site)); }
    // Whole degrees; nothing is "-0"
    let whole = |v: f64| format!("{:.0}", if v.round() == 0.0 { 0.0 } else { v.round() });
    if let Some((now, sky)) = report.now {
        let tenths = format!("{:.1}", if now.abs() < 0.05 { 0.0 } else { now });
        let degrees = format!("{} °C", if t.comma { tenths.replace('.', ",") } else { tenths });
        let word = t.skies[sky.word()];
        l.field(t.at_present, &if word.is_empty() { degrees } else { format!("{degrees}, {word}") });
    }
    if let Some(today) = report.days.first() {
        l.field(t.high_low, &format!("{} °C / {} °C", whole(today.high), whole(today.low)));
        if let Some(rain) = today.rain { l.field(t.rain, &format!("{rain} %")); }
    }
    if report.days.len() > 1 { l.band(t.forecast); }
    for day in report.days.iter().skip(1) {
        let rain = day.rain.map(|r| format!(" {r}%")).unwrap_or_default();
        let symbol = format!("{all}/{}/{}/{}.png", wap_look::ICONS, crate::wap_weather::SKY_ICONS, day.sky.icon());
        l.mark(symbol, t.days[day.date.weekday().to_monday_zero_offset() as usize], &format!("{}/{}°{rain}", whole(day.high), whole(day.low)), t.skies[day.sky.word()]);
    }
    l.text(credit);
    l.done(title)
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
    Asker { issis, station: Some(login.to_owned()), ..Default::default() }
}

/// `GET /brew/wap` and everything below it.
pub async fn serve(State(state): State<Arc<AppState>>, OriginalUri(uri): OriginalUri, headers: HeaderMap) -> Response {
    let cfg = current(&state);
    if !cfg.enabled { return StatusCode::NOT_FOUND.into_response(); }
    if !state.brew_auth_enabled() { return (StatusCode::FORBIDDEN, "the WAP pages need Brew logins\n").into_response(); }
    let asked = uri.path_and_query().map(|p| p.as_str()).unwrap_or("/");
    let Some(login) = crate::server::verify_digest(&state, &headers, "GET", asked).await else { return crate::server::digest_challenge(&state).await };
    let issi = headers.get(X_BREW_ISSI).and_then(|v| v.to_str().ok()).and_then(|v| v.trim().parse().ok());
    // A station that passes on a page built for the radio names the room of one answer.
    let room = headers.get(wap_look::ROOM_HEADER).and_then(|v| v.to_str().ok()).and_then(|v| v.trim().parse().ok()).unwrap_or(0);
    // And how large a picture may be for this radio, where that is more than one small packet.
    let picture = headers.get(wap_look::PICTURE_HEADER).filter(|_| cfg.large_pictures).and_then(|v| v.to_str().ok()).and_then(|v| v.trim().parse().ok()).unwrap_or(0);
    let who = Asker { room: cfg.markup.room(room), picture, ..asker(&state, &login, issi).await };
    let base = base(&state);
    let path = uri.path().strip_prefix(base.as_str()).unwrap_or_default().trim_matches('/');
    let mut res = render(&state, &cfg, &base, path, &who).await;
    if let Some(markup) = cfg.markup.named() {
        res.headers_mut().insert(header::HeaderName::from_static(MARKUP_HEADER), header::HeaderValue::from_static(markup));
    }
    tracing::info!(station = %login, issi = issi.unwrap_or(0), known = !who.issis.is_empty(), path, status = res.status().as_u16(), "WAP page");
    res
}

/// `GET /api/wap` (admins): the settings, and what the dashboard page needs around them.
pub async fn api_get(State(state): State<Arc<AppState>>) -> Json<serde_json::Value> {
    let cfg = state.wap.read().map(|c| c.clone()).unwrap_or_default();
    Json(serde_json::json!({
        "config": cfg, "base": base(&state), "logins": state.brew_auth_enabled(), "items_max": ITEMS_MAX, "html_max": HTML_MAX, "pictures_max": PICTURES_MAX,
    }))
}

/// `GET /api/wap/groups` (admins): which ISSI groups open which entries, for the Directory page.
pub async fn api_groups(State(state): State<Arc<AppState>>) -> Json<std::collections::BTreeMap<String, Vec<String>>> {
    Json(state.wap.read().map(|c| c.groups_used()).unwrap_or_default())
}

/// `POST /api/wap/settings` (admins): the whole `[wap]` section, applied at once and written to the config file.
pub async fn api_set(State(state): State<Arc<AppState>>, Json(mut cfg): Json<WapConfig>) -> Response {
    cfg.tidy();
    if let Err(e) = cfg.validate() { return (StatusCode::BAD_REQUEST, e).into_response(); }
    tracing::warn!(enabled = cfg.enabled, entries = cfg.items.len(), "WAP pages changed");
    if let Ok(mut c) = state.wap.write() {
        // Checked under the lock: a group cannot be deleted or renamed in between.
        if let Err(e) = state.issi_groups.read().map_err(|_| String::new()).and_then(|g| cfg.validate_groups(&g)) { return (StatusCode::BAD_REQUEST, e).into_response(); }
        *c = cfg;
    }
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

const MAX_PREVIEW_PICTURES: usize = 64;

/// `POST /api/wap/preview` (admins): a page as the station would get it.
pub async fn api_preview(State(state): State<Arc<AppState>>, Json(mut req): Json<PreviewRequest>) -> Response {
    req.config.tidy();
    if let Err(e) = req.config.validate() { return (StatusCode::BAD_REQUEST, e).into_response(); }
    if let Ok(groups) = state.issi_groups.read() { req.config.write_out(&groups); }
    let base = base(&state);
    let path = req.path.strip_prefix(base.as_str()).unwrap_or(&req.path).trim_matches('/').to_owned();
    let path = path.split('?').next().unwrap_or_default().trim_matches('/');
    let who = Asker { issis: (req.issi != 0).then_some(req.issi).into_iter().collect(), preview: true, room: req.config.markup.room(wap_look::ROOM_PREVIEW), picture: 0, station: None };
    let res = render(&state, &req.config, &base, path, &who).await;
    let (status, is_ready) = (res.status().as_u16(), res.headers().contains_key(wap_look::PAGE_HEADER));
    let mut html = axum::body::to_bytes(res.into_body(), 4 * 1024 * 1024).await.map(|b| String::from_utf8_lossy(&b).into_owned()).unwrap_or_default();
    // The browser has no login for the pictures: they come with the page.
    let start = format!("src=\"{base}/");
    let files: std::collections::BTreeSet<String> = html.split(start.as_str()).skip(1).filter_map(|p| p.split_once('"')).map(|(f, _)| f.to_owned()).take(MAX_PREVIEW_PICTURES).collect();
    for file in files {
        let res = render(&state, &req.config, &base, &file, &who).await;
        let kind = res.headers().get(header::CONTENT_TYPE).and_then(|k| k.to_str().ok()).unwrap_or_default().to_owned();
        if !kind.starts_with("image/") { continue; }
        let Ok(bytes) = axum::body::to_bytes(res.into_body(), 64 * 1024).await else { continue };
        use base64::Engine;
        let data = base64::engine::general_purpose::STANDARD.encode(&bytes);
        html = html.replace(&format!("{start}{file}\""), &format!("src=\"data:{kind};base64,{data}\""));
    }
    // As JSON: the page is never a document of the dashboard's own origin.
    Json(serde_json::json!({"status": status, "html": html, "ready": is_ready})).into_response()
}

#[derive(Debug, Deserialize)]
pub struct PictureRequest {
    /// A PNG as text (base64), also as a `data:` address.
    pub png: String,
    #[serde(default)]
    pub look: crate::wap_picture::Look,
    #[serde(default)]
    pub size: crate::wap_picture::Size,
}

/// `POST /api/wap/picture` (admins): an uploaded picture as radios will get it, for the `picture` of an entry. Nothing is saved.
pub async fn api_picture(Json(req): Json<PictureRequest>) -> Response {
    use base64::Engine;
    let text = req.png.rsplit(',').next().unwrap_or_default().trim();
    let Ok(upload) = base64::engine::general_purpose::STANDARD.decode(text) else { return (StatusCode::BAD_REQUEST, "this is not a picture the server can read").into_response() };
    // Scaling and cutting take a moment: not on a thread that serves requests.
    let made = tokio::task::spawn_blocking(move || {
        let picture = crate::wap_picture::prepare(&upload, req.look, req.size)?;
        let strips = picture.strips().unwrap_or_default();
        Ok::<_, String>(serde_json::json!({
            "picture": picture.text()?, "width": picture.width, "height": picture.height,
            "parts": strips.len(), "octets": strips.iter().map(Vec::len).sum::<usize>(),
        }))
    }).await;
    match made {
        Ok(Ok(answer)) => Json(answer).into_response(),
        Ok(Err(e)) => (StatusCode::BAD_REQUEST, e).into_response(),
        Err(e) => (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()).into_response(),
    }
}

/// Address of the menu: `/brew/wap`.
pub fn base(state: &AppState) -> String {
    format!("{}/wap", crate::server::normalized_path(&state.config.websocket_path).trim_end_matches('/'))
}

#[cfg(test)]
#[path = "wap_tests.rs"]
mod tests;
