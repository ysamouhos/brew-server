//! Coverage map: where radios were heard, and how strongly.
//!
//! A sample is a radio's position (LIP or a text beacon, decoded here)
//! together with the uplink level the station it is registered on measured
//! for it at about that time (`SERVICE_RSSI` on the Brew connection, or the
//! station's telemetry). The level is dBFS at the station's receiver: it is
//! not calibrated and differs from station to station, so the map compares
//! places of one station, not stations with each other. A station with a
//! measuring table reports the level in dBm too (`rx_level`): its tiles keep
//! both, and the map shows dBm where every tile in view has it.
//!
//! Samples are summed up per map tile (web mercator, zoom [`TILE_Z`], about
//! 13 m in Central Europe) and per source: the station login, or
//! `<login>/<cell>` when the station reported the radio's cell. Kept in
//! `<storage>.coverage`. A station marked *mobile* in `[coverage]` is not
//! recorded: its tiles would say nothing about a place.

use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use crate::state::{AppState, ClientId, ClientMode};

/// Zoom of the stored tiles.
pub const TILE_Z: u32 = 21;
/// The coarsest zoom a query sums up to.
const MIN_Z: u32 = 8;
/// A level measured at most this long before the position counts for it.
const BEFORE_MS: u64 = 5_000;
/// A level measured at most this long after the position counts for it
/// (a radio that talks right after it sent where it is). Short, so a radio
/// on the move stays in its tile.
const AFTER_MS: u64 = 10_000;
/// The store is written at most this often.
const SAVE_EVERY_MS: u64 = 300_000;
/// At most this many tiles are kept, over all sources; the ones not heard
/// for the longest go first.
const MAX_TILES: usize = 500_000;
/// At most this many tiles in one answer.
const MAX_ANSWER: usize = 20_000;

/// `[coverage]`. Every station is recorded, except the logins in `mobile`
/// (stations that move; ticked at the login under Accounts).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct CoverageConfig {
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub mobile: Vec<String>,
}

impl CoverageConfig {
    pub const MAX_MOBILE: usize = 1000;
    pub fn is_default(&self) -> bool { *self == Self::default() }
    pub fn validate(&self) -> Result<(), String> {
        if self.mobile.len() > Self::MAX_MOBILE { return Err(format!("at most {} mobile stations", Self::MAX_MOBILE)); }
        if self.mobile.iter().any(|m| m.is_empty() || m.len() > 64) { return Err("a station login has 1 to 64 characters".into()); }
        Ok(())
    }
    pub fn is_mobile(&self, login: &str) -> bool { self.mobile.iter().any(|m| m == login) }
    /// Marks `login` as mobile or takes the mark away; `Err` when the list is full.
    pub fn set_mobile(&mut self, login: &str, on: bool) -> Result<(), String> {
        self.mobile.retain(|m| m != login);
        if on {
            self.mobile.push(login.to_string());
            self.mobile.sort();
        }
        self.validate()
    }
}

/// The sums of one tile for one source.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Tile {
    pub n: u32,
    pub sum: f64,
    pub min: f32,
    pub max: f32,
    pub last_ms: u64,
    /// The samples that also came in dBm (the station has a measuring table,
    /// see `rx_level`): how many, their sum, the strongest, the newest (ms).
    pub dn: u32,
    pub dsum: f64,
    pub dmax: f32,
    pub dlast_ms: u64,
}

impl Tile {
    fn one(dbfs: f32, dbm: Option<f32>, at_ms: u64) -> Self {
        let mut t = Self { n: 1, sum: dbfs as f64, min: dbfs, max: dbfs, last_ms: at_ms, dn: 0, dsum: 0.0, dmax: f32::NEG_INFINITY, dlast_ms: 0 };
        if let Some(d) = dbm.filter(|d| d.is_finite()) { (t.dn, t.dsum, t.dmax, t.dlast_ms) = (1, d as f64, d, at_ms); }
        t
    }
    fn merge(&mut self, o: &Tile) {
        self.n = self.n.saturating_add(o.n);
        self.sum += o.sum;
        self.min = self.min.min(o.min);
        self.max = self.max.max(o.max);
        self.last_ms = self.last_ms.max(o.last_ms);
        self.dn = self.dn.saturating_add(o.dn);
        self.dsum += o.dsum;
        self.dmax = self.dmax.max(o.dmax);
        self.dlast_ms = self.dlast_ms.max(o.dlast_ms);
    }
    fn avg(&self) -> f64 { self.sum / self.n.max(1) as f64 }
    /// The mean in dBm of the samples that came with it, while the newest
    /// sample is one of them. After that (the receiver was changed and its
    /// table no longer applies, an older station software) the tile is dBFS again.
    fn dbm(&self) -> Option<f64> { (self.dn > 0 && self.dlast_ms >= self.last_ms).then(|| self.dsum / self.dn as f64) }
}

/// The tile of a position at zoom [`TILE_Z`]; `None` outside the map (beyond
/// 85 degrees) or for no position at all.
pub fn tile_of(lat: f64, lon: f64) -> Option<(u32, u32)> {
    if !lat.is_finite() || !lon.is_finite() || lat.abs() > 85.0 || lon.abs() > 180.0 || (lat == 0.0 && lon == 0.0) { return None; }
    let n = (1u32 << TILE_Z) as f64;
    let x = ((lon + 180.0) / 360.0 * n).floor();
    let y = ((1.0 - lat.to_radians().tan().asinh() / std::f64::consts::PI) / 2.0 * n).floor();
    Some((x.clamp(0.0, n - 1.0) as u32, y.clamp(0.0, n - 1.0) as u32))
}

/// The login of a source (`<login>` or `<login>/<cell>`).
fn login_of(source: &str) -> &str { source.split('/').next().unwrap_or(source) }

/// One file line: `[x, y, n, sum, min, max, last_ms]`.
type Row = (u32, u32, u32, f64, f32, f32, u64);
/// One line of the dBm part: `[x, y, n, sum, max, last_ms]` of the samples that came in dBm.
type DbmRow = (u32, u32, u32, f64, f32, u64);

#[derive(Serialize, Deserialize, Default)]
struct FileV1 {
    v: u32,
    /// Zoom of the tiles in the file; another one is not read.
    #[serde(default)]
    z: u32,
    sources: BTreeMap<String, Vec<Row>>,
    /// Per source the tiles with samples in dBm. Its own list, so a file
    /// without it (and a server that does not know it) reads as before.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    dbm: BTreeMap<String, Vec<DbmRow>>,
}

#[derive(Default)]
pub struct Coverage {
    path: Option<PathBuf>,
    data: BTreeMap<String, HashMap<(u32, u32), Tile>>,
    /// The last position per radio: lat, lon, when.
    last_pos: HashMap<u32, (f64, f64, u64)>,
    /// Per radio: levels measured up to here are used up.
    used_until: HashMap<u32, u64>,
    dirty: bool,
    saved_ms: u64,
}

/// What a query answers.
#[derive(Serialize, Default, Debug)]
pub struct Answer {
    pub z: u32,
    /// Every source with data: name, tiles, samples, weakest and strongest tile mean.
    pub sources: Vec<SourceOut>,
    /// `[x, y, mean dBFS, samples, strongest dBFS, last ms, source index,
    /// mean dBm, strongest dBm]` at zoom `z`; the last two `null` for a tile
    /// that is not in dBm (`Tile::dbm`).
    pub tiles: Vec<(u32, u32, f32, u32, f32, u64, usize, Option<f32>, Option<f32>)>,
    /// More tiles matched than fit: zoom in.
    pub cut: bool,
    /// Station login -> the name entered for it (`[bts_locations] name`), where there is one.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub names: BTreeMap<String, String>,
    /// For admins: the mobile stations and the station logins to choose from.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub admin: Option<AdminOut>,
}

#[derive(Serialize, Debug, PartialEq)]
pub struct SourceOut {
    pub name: String,
    pub tiles: usize,
    pub samples: u64,
    pub last_ms: u64,
}

#[derive(Serialize, Debug)]
pub struct AdminOut {
    pub mobile: Vec<String>,
    pub logins: Vec<String>,
}

impl Coverage {
    /// File `<storage>.coverage`; `None` keeps everything in memory.
    pub fn load(storage: Option<&Path>) -> Self {
        let path = storage.map(|p| {
            let mut s = p.as_os_str().to_owned();
            s.push(".coverage");
            PathBuf::from(s)
        });
        let mut c = Self { path, ..Default::default() };
        if let Some(f) = c.path.as_ref().and_then(|p| std::fs::read(p).ok()).and_then(|b| serde_json::from_slice::<FileV1>(&b).ok()).filter(|f| f.z == TILE_Z) {
            for (name, rows) in f.sources {
                let m = c.data.entry(name).or_default();
                for (x, y, n, sum, min, max, last_ms) in rows {
                    if n > 0 && sum.is_finite() { m.insert((x, y), Tile { n, sum, min, max, last_ms, dn: 0, dsum: 0.0, dmax: f32::NEG_INFINITY, dlast_ms: 0 }); }
                }
            }
            for (name, rows) in f.dbm {
                let Some(m) = c.data.get_mut(&name) else { continue };
                for (x, y, dn, dsum, dmax, dlast_ms) in rows {
                    if let Some(t) = m.get_mut(&(x, y)).filter(|t| dn > 0 && dn <= t.n && dsum.is_finite()) { (t.dn, t.dsum, t.dmax, t.dlast_ms) = (dn, dsum, dmax, dlast_ms); }
                }
            }
            c.data.retain(|_, m| !m.is_empty());
        }
        c
    }

    pub fn tiles(&self) -> usize { self.data.values().map(HashMap::len).sum() }

    /// Adds one sample; `dbm`: the same level in dBm when the station reported it.
    pub fn add(&mut self, source: &str, lat: f64, lon: f64, dbfs: f32, dbm: Option<f32>, at_ms: u64) -> bool {
        // A level is a negative dBFS value; anything else is a broken report.
        if !dbfs.is_finite() || !(-200.0..=20.0).contains(&dbfs) || source.is_empty() { return false; }
        let Some(t) = tile_of(lat, lon) else { return false };
        self.data.entry(source.to_string()).or_default().entry(t).and_modify(|e| e.merge(&Tile::one(dbfs, dbm, at_ms))).or_insert(Tile::one(dbfs, dbm, at_ms));
        self.dirty = true;
        if self.tiles() > MAX_TILES { self.shrink(); }
        true
    }

    /// Drops the tenth of the tiles not heard for the longest.
    fn shrink(&mut self) {
        let mut ages: Vec<u64> = self.data.values().flat_map(|m| m.values().map(|t| t.last_ms)).collect();
        if ages.is_empty() { return; }
        let k = ages.len() / 10;
        let (_, cut, _) = ages.select_nth_unstable(k);
        let cut = *cut;
        for m in self.data.values_mut() { m.retain(|_, t| t.last_ms > cut); }
        self.data.retain(|_, m| !m.is_empty());
    }

    /// A position came for `issi`. `level`: the newest level its station
    /// measured for it (dBFS, when, dBm if reported). Returns true when a sample was added.
    pub fn on_position(&mut self, issi: u32, source: Option<&str>, lat: f64, lon: f64, level: Option<(f32, u64, Option<f32>)>, now_ms: u64) -> bool {
        if tile_of(lat, lon).is_none() { return false; }
        self.last_pos.insert(issi, (lat, lon, now_ms));
        if self.last_pos.len() > 20_000 { self.last_pos.retain(|_, (_, _, at)| now_ms.saturating_sub(*at) <= AFTER_MS); }
        let (Some(source), Some((dbfs, at, dbm))) = (source, level) else { return false };
        let used = self.used_until.get(&issi).copied().unwrap_or(0);
        if at <= used || at > now_ms.saturating_add(1000) || now_ms.saturating_sub(at) > BEFORE_MS { return false; }
        self.used_until.insert(issi, at);
        self.add(source, lat, lon, dbfs, dbm, now_ms)
    }

    /// The station measured a level for `issi`. Returns true when a sample
    /// was added (the radio's position is fresh).
    pub fn on_level(&mut self, issi: u32, source: Option<&str>, dbfs: f32, dbm: Option<f32>, now_ms: u64) -> bool {
        let Some(&(lat, lon, at)) = self.last_pos.get(&issi) else { return false };
        if now_ms.saturating_sub(at) > AFTER_MS { return false; }
        let Some(source) = source else { return false };
        self.used_until.insert(issi, now_ms);
        if self.used_until.len() > 20_000 { self.used_until.retain(|_, at| now_ms.saturating_sub(*at) <= AFTER_MS); }
        self.add(source, lat, lon, dbfs, dbm, now_ms)
    }

    /// Forgets a source (a login takes its cells with it); `None`: everything.
    pub fn clear(&mut self, source: Option<&str>) -> usize {
        let before = self.tiles();
        match source {
            None => self.data.clear(),
            Some(s) => self.data.retain(|name, _| name != s && login_of(name) != s),
        }
        self.dirty = true;
        before - self.tiles()
    }

    /// Soft reset of a source (a login with its cells; `None`: everything),
    /// e.g. after work on the antenna: every tile keeps its place with one
    /// sample of its mean so far, so what is measured from now on outweighs
    /// the old after a few samples. Returns the tiles it changed.
    pub fn soften(&mut self, source: Option<&str>) -> usize {
        let mut changed = 0;
        for (_, m) in self.data.iter_mut().filter(|(name, _)| source.is_none_or(|s| name.as_str() == s || login_of(name) == s)) {
            for t in m.values_mut().filter(|t| t.n > 1) {
                let mean = (t.sum / t.n as f64) as f32;
                let mut soft = Tile::one(mean, t.dbm().map(|d| d as f32), t.last_ms);
                // The time of the newest dBm sample stays, so an old dBm mean does not come back to life.
                if soft.dn > 0 { soft.dlast_ms = t.dlast_ms; }
                *t = soft;
                changed += 1;
            }
        }
        self.dirty |= changed > 0;
        changed
    }

    pub fn sources(&self) -> Vec<SourceOut> {
        self.data.iter().map(|(name, m)| SourceOut {
            name: name.clone(),
            tiles: m.len(),
            samples: m.values().map(|t| t.n as u64).sum(),
            last_ms: m.values().map(|t| t.last_ms).max().unwrap_or(0),
        }).collect()
    }

    /// The tiles at zoom `z` (clamped), of one source (a login: all its
    /// cells) or of all (per tile the source with the strongest mean),
    /// inside `bbox` (west, south, east, north) when given.
    pub fn query(&self, z: u32, source: Option<&str>, bbox: Option<(f64, f64, f64, f64)>) -> Answer {
        let z = z.clamp(MIN_Z, TILE_Z);
        let shift = TILE_Z - z;
        let range = bbox.and_then(|(w, s, e, n)| {
            let (x0, y1) = tile_of(s.clamp(-85.0, 85.0), w.clamp(-180.0, 180.0))?;
            let (x1, y0) = tile_of(n.clamp(-85.0, 85.0), e.clamp(-180.0, 180.0))?;
            Some((x0.min(x1), y0.min(y1), x0.max(x1), y0.max(y1)))
        });
        let sources = self.sources();
        // Per tile at zoom z: per source the merged sums.
        let mut agg: HashMap<(u32, u32), Vec<(usize, Tile)>> = HashMap::new();
        for (idx, (name, m)) in self.data.iter().enumerate() {
            if source.is_some_and(|s| name != s && login_of(name) != s) { continue; }
            for (&(x, y), t) in m {
                if range.is_some_and(|(x0, y0, x1, y1)| x < x0 || x > x1 || y < y0 || y > y1) { continue; }
                let e = agg.entry((x >> shift, y >> shift)).or_default();
                match e.iter_mut().find(|(i, _)| *i == idx) {
                    Some((_, sum)) => sum.merge(t),
                    None => e.push((idx, *t)),
                }
            }
        }
        let mut tiles: Vec<_> = agg.into_iter().filter_map(|((x, y), v)| {
            // The strongest source: in dBm where both have it (comparable), else in dBFS.
            let (idx, t) = v.into_iter().max_by(|a, b| match (a.1.dbm(), b.1.dbm()) {
                (Some(x), Some(y)) => x.total_cmp(&y),
                _ => a.1.avg().total_cmp(&b.1.avg()),
            })?;
            let r1 = |v: f64| (v * 10.0).round() as f32 / 10.0;
            Some((x, y, r1(t.avg()), t.n, t.max, t.last_ms, idx, t.dbm().map(r1), t.dbm().map(|_| t.dmax)))
        }).collect();
        let cut = tiles.len() > MAX_ANSWER;
        if cut {
            tiles.sort_unstable_by(|a, b| b.5.cmp(&a.5));
            tiles.truncate(MAX_ANSWER);
        }
        tiles.sort_unstable_by_key(|t| (t.0, t.1));
        Answer { z, sources, tiles, cut, names: BTreeMap::new(), admin: None }
    }

    /// Writes the file when something changed (`force`: now, else at most
    /// every [`SAVE_EVERY_MS`]).
    pub fn flush(&mut self, now_ms: u64, force: bool) {
        if !self.dirty || (!force && now_ms.saturating_sub(self.saved_ms) < SAVE_EVERY_MS) { return; }
        self.dirty = false;
        self.saved_ms = now_ms;
        let Some(path) = self.path.clone() else { return };
        let file = FileV1 {
            v: 1,
            z: TILE_Z,
            sources: self.data.iter().map(|(name, m)| {
                let mut rows: Vec<Row> = m.iter().map(|(&(x, y), t)| (x, y, t.n, t.sum, t.min, t.max, t.last_ms)).collect();
                rows.sort_unstable_by_key(|r| (r.0, r.1));
                (name.clone(), rows)
            }).collect(),
            dbm: self.data.iter().filter_map(|(name, m)| {
                let mut rows: Vec<DbmRow> = m.iter().filter(|(_, t)| t.dn > 0).map(|(&(x, y), t)| (x, y, t.dn, t.dsum, t.dmax, t.dlast_ms)).collect();
                rows.sort_unstable_by_key(|r| (r.0, r.1));
                (!rows.is_empty()).then(|| (name.clone(), rows))
            }).collect(),
        };
        let Ok(bytes) = serde_json::to_vec(&file) else { return };
        let mut tmp = path.as_os_str().to_owned();
        tmp.push(".tmp");
        if let Err(e) = std::fs::write(&tmp, bytes).and_then(|_| std::fs::rename(&tmp, &path)) {
            tracing::warn!(path = %path.display(), error = %e, "coverage: could not write");
        }
    }
}

/// Saves the store every five minutes.
pub async fn run(state: Arc<AppState>) {
    let mut tick = tokio::time::interval(std::time::Duration::from_millis(SAVE_EVERY_MS));
    loop {
        tick.tick().await;
        let st = state.clone();
        let _ = tokio::task::spawn_blocking(move || {
            if let Ok(mut c) = st.coverage.lock() { c.flush(crate::telemetry::now_ms(), false); }
        }).await;
    }
}

/// The source `issi` counts for: the station it is registered on here
/// (`<login>/<cell>` when its cell is known), with that connection. `None`
/// for a radio on a terminal or bridge login, on another server, on a
/// station marked mobile.
async fn source_of(state: &AppState, issi: u32) -> Option<(String, ClientId)> {
    let cfg = state.coverage_cfg.read().ok()?.clone();
    let kinds = state.issi_kinds.read().map(|k| k.clone()).unwrap_or_default();
    let inner = state.inner.read().await;
    let s = inner.subscribers.get(&issi).filter(|s| s.route.path.is_empty() && s.mode == ClientMode::Basestation)?;
    let c = inner.clients.get(&s.client_id).filter(|c| c.mode == ClientMode::Basestation)?;
    let login = c.username.as_deref().filter(|u| !u.is_empty())?;
    // A login set to Terminal or Bridge is no station (see `issi_names::set_kind`).
    if matches!(kinds.get(login).map(String::as_str), Some("terminal" | "bridge")) || cfg.is_mobile(login) { return None; }
    let name = crate::dashboard::ms_cell_json(&inner, issi, s.client_id)
        .and_then(|j| j["name"].as_str().map(str::to_string))
        .filter(|n| login_of(n) == login)
        .unwrap_or_else(|| login.to_string());
    Some((name, s.client_id))
}

/// The newest level the station `client` (login `login`) measured for `issi`.
async fn level_of(state: &AppState, issi: u32, client: ClientId, login: &str) -> Option<(f32, u64, Option<f32>)> {
    let tele: Vec<String> = {
        let fleet = state.fleet.lock().unwrap_or_else(|e| e.into_inner());
        fleet.stations().into_iter().filter(|s| s.brew_login.as_deref() == Some(login)).map(|s| s.id).collect()
    };
    let mut logins = vec![login];
    logins.extend(tele.iter().map(String::as_str));
    let r = state.telemetry.read().await.ms_rssi_reading(issi, &client.to_string(), &logins)?;
    Some((r.dbfs, r.at_ms, r.dbm.map(|d| d.dbm)))
}

/// A position this server decoded for `issi` (see `router`).
pub async fn on_position(state: &Arc<AppState>, issi: u32, lat: f64, lon: f64, now_ms: u64) {
    let src = source_of(state, issi).await;
    let level = match &src {
        Some((name, client)) => level_of(state, issi, *client, login_of(name)).await,
        None => None,
    };
    if let Ok(mut c) = state.coverage.lock() { c.on_position(issi, src.as_ref().map(|(n, _)| n.as_str()), lat, lon, level, now_ms); }
}

/// A level `from` reported for `issi` (`SERVICE_RSSI`): counts when the radio
/// is registered on that connection.
pub async fn on_level(state: &Arc<AppState>, from: ClientId, issi: u32, dbfs: f32, dbm: Option<f32>, now_ms: u64) {
    // Most levels come for radios that never send a position: nothing to look up then.
    if !state.coverage.lock().map(|c| c.last_pos.contains_key(&issi)).unwrap_or(false) { return; }
    let src = source_of(state, issi).await.filter(|(_, client)| *client == from);
    if let Ok(mut c) = state.coverage.lock() { c.on_level(issi, src.as_ref().map(|(n, _)| n.as_str()), dbfs, dbm, now_ms); }
}

#[derive(Deserialize)]
pub struct Query {
    z: Option<u32>,
    source: Option<String>,
    /// `west,south,east,north`.
    b: Option<String>,
}

/// `GET /api/coverage?z=&source=&b=` (page right `map`; nothing for a guest
/// who may not see tracks).
pub async fn api_get(
    axum::extract::State(state): axum::extract::State<Arc<AppState>>,
    headers: axum::http::HeaderMap,
    axum::extract::Query(q): axum::extract::Query<Query>,
) -> axum::Json<Answer> {
    let cfg = state.coverage_cfg.read().map(|c| c.clone()).unwrap_or_default();
    if crate::map_track::track_hidden(&state, &headers) { return axum::Json(Answer::default()); }
    let bbox = q.b.as_deref().and_then(|b| {
        let v: Vec<f64> = b.split(',').filter_map(|x| x.trim().parse().ok()).collect();
        (v.len() == 4 && v.iter().all(|x| x.is_finite())).then(|| (v[0], v[1], v[2], v[3]))
    });
    let source = q.source.as_deref().filter(|s| !s.is_empty());
    let mut a = state.coverage.lock().map(|c| c.query(q.z.unwrap_or(TILE_Z), source, bbox)).unwrap_or_default();
    if crate::dashboard::access(&state, &headers).admin {
        let mut logins: std::collections::BTreeSet<String> = cfg.mobile.iter().cloned().collect();
        logins.extend(a.sources.iter().map(|s| login_of(&s.name).to_string()));
        let inner = state.inner.read().await;
        logins.extend(inner.clients.values().filter(|c| c.mode == ClientMode::Basestation && c.remote_addr.is_some()).filter_map(|c| c.username.clone()).filter(|u| !u.is_empty()));
        a.admin = Some(AdminOut { mobile: cfg.mobile.clone(), logins: logins.into_iter().collect() });
    }
    a.names = station_names(&state, a.sources.iter().map(|s| login_of(&s.name)).chain(a.admin.iter().flat_map(|ad| ad.logins.iter().map(String::as_str))));
    axum::Json(a)
}

#[derive(Deserialize)]
pub struct Clear {
    /// A station login or one `<login>/<cell>`; left out: everything.
    source: Option<String>,
    /// Soft reset: keep every tile with one sample of its mean (`Coverage::soften`).
    #[serde(default)]
    soft: bool,
}

/// `POST /api/coverage/clear` (admins) `{"source":"<login>"}`: forget what
/// was recorded for a station, or everything. With `"soft":true` the tiles
/// stay with one sample each, so new samples count from now on.
pub async fn api_clear(axum::extract::State(state): axum::extract::State<Arc<AppState>>, axum::Json(req): axum::Json<Clear>) -> axum::Json<serde_json::Value> {
    let source = req.source.filter(|s| !s.is_empty());
    let st = state.clone();
    let (src, soft) = (source.clone(), req.soft);
    let removed = tokio::task::spawn_blocking(move || {
        st.coverage.lock().map(|mut c| {
            let n = if soft { c.soften(src.as_deref()) } else { c.clear(src.as_deref()) };
            c.flush(crate::telemetry::now_ms(), true);
            n
        }).unwrap_or(0)
    }).await.unwrap_or(0);
    tracing::warn!(source = ?source, soft, tiles = removed, "coverage cleared from the dashboard");
    axum::Json(serde_json::json!({ "removed": if soft { 0 } else { removed }, "softened": if soft { removed } else { 0 } }))
}

/// The names entered for these station logins (Accounts: Info), without the ones that have none.
fn station_names<'a>(state: &AppState, logins: impl Iterator<Item = &'a str>) -> BTreeMap<String, String> {
    let Ok(locs) = state.locations.read() else { return BTreeMap::new() };
    logins.filter_map(|l| locs.get(l).map(|x| x.name.trim()).filter(|n| !n.is_empty()).map(|n| (l.to_string(), n.to_string()))).collect()
}

/// The map's coverage layer and its panel (appended to the map page).
pub const MAP_JS: &str = r##"<style>
.cov{background:#fff;color:#0d1826;border-radius:8px;padding:8px 10px;font:12.5px/1.35 system-ui,sans-serif;box-shadow:0 1px 5px rgba(0,0,0,.4);min-width:150px;max-width:280px}
.cov label{display:flex;gap:6px;align-items:center;cursor:pointer}.cov select{width:100%;margin-top:6px;font:inherit}.cov .bar{height:10px;border-radius:3px;margin-top:8px}
.cov .sc{display:flex;justify-content:space-between;font-size:11px;color:#475569}.cov .n{color:#475569;font-size:11.5px;margin-top:5px}
.cov details{margin-top:7px;border-top:1px solid #e2e8f0;padding-top:6px}.cov summary{cursor:pointer;color:#1f4fe0}.cov .st{display:flex;gap:6px;align-items:center;margin-top:4px}.cov .st span{flex:1;overflow:hidden;text-overflow:ellipsis;white-space:nowrap}
.cov-img{image-rendering:auto}
.cov-scale{position:absolute;z-index:800;top:10px;right:calc(var(--cov-w,170px) + 20px);width:max-content;min-width:230px;max-width:calc(100% - var(--cov-w,170px) - 90px);box-sizing:border-box;background:rgba(255,255,255,.93);color:#0d1826;border-radius:8px;padding:6px 9px 4px;box-shadow:0 1px 5px rgba(0,0,0,.4);font:12px/1.3 system-ui,sans-serif;pointer-events:none}
.cov-scale .bar{height:8px;border-radius:3px}.cov-scale .sc{display:flex;justify-content:space-between;gap:10px;font-size:11px;color:#334155;margin-top:2px;white-space:nowrap}
.map-menu{display:none;width:34px;height:34px;padding:0;border:0;border-radius:8px;background:#fff;color:#0d1826;box-shadow:0 1px 5px rgba(0,0,0,.4);cursor:pointer;align-items:center;justify-content:center}
@media (max-width:640px){.cov-scale{top:auto;bottom:24px;left:10px;right:10px;width:auto;max-width:none}.map-menu{display:flex}.leaflet-right.menu-shut>.cov{display:none}.cov{max-width:calc(100vw - 120px)}}
.cov .st i{color:#475569;font-size:11px}.cov button{white-space:nowrap;font:inherit;font-size:11.5px;padding:1px 7px;border:1px solid #cbd5e1;border-radius:5px;background:#f8fafc;color:#0d1826;cursor:pointer}.cov .err{color:#c62828}
</style><script>
(()=>{
const LS='brewCoverage';let st={on:false,source:'',mode:'fill'};try{Object.assign(st,JSON.parse(localStorage.getItem(LS)||'{}'));}catch(e){}
const save=()=>{try{localStorage.setItem(LS,JSON.stringify(st));}catch(e){}};
// Viridis (dark = weak, yellow = strong): readable with any colour vision.
const V=[[68,1,84],[72,40,120],[62,74,137],[49,104,142],[38,130,142],[31,158,137],[53,183,121],[109,205,89],[180,222,44],[253,231,37]];
const rgb=f=>{f=Math.min(1,Math.max(0,f))*(V.length-1);const i=Math.min(V.length-2,Math.floor(f)),t=f-i;return V[i].map((a,k)=>Math.round(a+(V[i+1][k]-a)*t));};
const col=f=>'rgb('+rgb(f).join(',')+')';
// Filled in: how far (in tiles as drawn) a value is estimated from the samples around it.
const FILL_R=12;
// The smallest a square is drawn: it has its true size (32 px at zoom 18, half per step out) down to 8 px, 4 px (precise) or 16 px (coarse).
const STEPS={fine:3,std:2,coarse:1};
const grad='linear-gradient(90deg,'+V.map(c=>'rgb('+c.join(',')+')').join(',')+')';
const lon=(x,z)=>x/2**z*360-180,lat=(y,z)=>{const n=Math.PI-2*Math.PI*y/2**z;return 180/Math.PI*Math.atan(Math.sinh(n));};
const layer=L.layerGroup(),rend=L.canvas({padding:.3});let data=null,box=null,scale=null,err='',busy=false,again=false;
// S value of a level in dBm above 30 MHz (S9 = -93 dBm, 6 dB per S unit), as rx_level::s_text.
const sTxt=d=>d>=-93?(Math.round(d+93)>=1?'S9 + '+Math.round(d+93)+' dB':'S9'):'S'+Math.max(0,9+Math.floor((d+93)/6));
const esc2=s=>String(s??'').replace(/[&<>"]/g,c=>({'&':'&amp;','<':'&lt;','>':'&gt;','"':'&quot;'}[c]));
async function load(){
 if(!st.on)return;if(busy){again=true;return;}busy=true;
 try{const b=map.getBounds().pad(.25),mz=Math.round(map.getZoom()),z=Math.min(21,Math.max(8,mz+3+Math.min(STEPS[st.detail]||2,Math.max(0,18-mz))));
  const r=await fetch('/api/coverage?z='+z+'&source='+encodeURIComponent(st.source)+'&b='+[b.getWest(),b.getSouth(),b.getEast(),b.getNorth()].map(v=>v.toFixed(5)).join(','));
  if(!r.ok)throw new Error(r.status===403||r.status===401?'Sign in to see the coverage.':'HTTP '+r.status);
  data=await r.json();err='';draw();
 }catch(e){err=e.message||String(e);panel();}
 busy=false;if(again){again=false;load();}
}
function draw(){
 layer.clearLayers();if(!st.on||!data){panel();return;}
 // A tile is in dBm (t[7], t[8]) when its station has a measuring table; one scale per view:
 // dBm when every tile shown has it (or only those are asked for), else dBFS for all.
 const A=data.tiles,nd=A.filter(t=>t[7]!=null).length,dbm=st.unit==='dbfs'?false:st.unit==='dbm'?nd>0:nd>0&&nd===A.length;
 const T=dbm?A.filter(t=>t[7]!=null):A,z=data.z,val=t=>dbm?t[7]:t[2];data.nd=nd;data.dbm=dbm;data.shown=T;
 let lo=Infinity,hi=-Infinity;T.forEach(t=>{lo=Math.min(lo,val(t));hi=Math.max(hi,val(t));});
 if(hi-lo<6){const m=(hi+lo)/2;lo=m-3;hi=m+3;}data.lo=lo;data.hi=hi;
 const pop=t=>{const [,,avg,n,max,last,si,davg,dmax]=t;const src=(data.sources[si]||{}).name||'';return (davg!=null?`<b>${davg.toFixed(1)} dBm</b> / ${sTxt(davg)} on average<br>strongest ${dmax.toFixed(1)} dBm<br><span style="color:#475569">${avg.toFixed(1)} dBFS on average, strongest ${max.toFixed(1)} dBFS</span>`:`<b>${avg.toFixed(1)} dBFS</b> on average<br>strongest ${max.toFixed(1)} dBFS`)+`<br>${n} sample${n===1?'':'s'}<br>station ${esc2(src)}<br>last ${new Date(last).toLocaleString()}`;};
 data.pop=pop;data.at={};T.forEach(t=>{data.at[t[0]+','+t[1]]=t;});
 data.est=null;
 if(st.mode!=='tiles'&&T.length){
  // One pixel per tile, scaled up by the browser, so neighbours blend into each other.
  const R=st.mode==='fill'?FILL_R:1;
  let x0=Infinity,y0=Infinity,x1=-Infinity,y1=-Infinity;T.forEach(t=>{x0=Math.min(x0,t[0]);x1=Math.max(x1,t[0]);y0=Math.min(y0,t[1]);y1=Math.max(y1,t[1]);});
  x0-=R;y0-=R;x1+=R;y1+=R;const W=x1-x0+1,H=y1-y0+1,cv=document.createElement('canvas');cv.width=W;cv.height=H;const g=cv.getContext('2d'),img=g.createImageData(W,H);
  // Between the samples: the mean of the samples around a place, the nearer the heavier
  // (inverse distance, more samples = more weight), fading out with the distance to the nearest one.
  // Only between samples: a place counts when the samples around it leave no gap of half a turn
  // or more (16 directions), so nothing is drawn beyond the outermost sample.
  const num=new Float32Array(W*H),den=new Float32Array(W*H),dmin=new Float32Array(W*H).fill(99),cnt=new Uint16Array(W*H),dir=new Uint16Array(W*H);
  T.forEach(t=>{const cx=t[0]-x0,cy=t[1]-y0,wn=Math.sqrt(t[3]);
   for(let dy=-R;dy<=R;dy++)for(let dx=-R;dx<=R;dx++){const d2=dx*dx+dy*dy;if(d2>R*R)continue;const k=(cy+dy)*W+cx+dx,w=wn/(d2*d2+.05);num[k]+=w*val(t);den[k]+=w;cnt[k]++;if(d2)dir[k]|=1<<(Math.floor((Math.atan2(-dy,-dx)+Math.PI)/(2*Math.PI)*16)&15);const d=Math.sqrt(d2);if(d<dmin[k])dmin[k]=d;}});
  T.forEach(t=>{const k=(t[1]-y0)*W+t[0]-x0;num[k]=val(t);den[k]=1;dmin[k]=0;});
  const between=m=>{m|=m<<16;for(let i=0,run=0;i<32;i++){if(m>>>i&1)run=0;else if(++run>=8)return false;}return true;};
  for(let k=0;k<W*H;k++){if(!den[k])continue;if(dmin[k]&&st.mode==='fill'&&!between(dir[k])){den[k]=0;continue;}const v=num[k]/den[k],c=rgb((v-lo)/(hi-lo));
   img.data[4*k]=c[0];img.data[4*k+1]=c[1];img.data[4*k+2]=c[2];img.data[4*k+3]=dmin[k]===0?255:st.mode==='fill'?Math.round(215*Math.max(.12,1-dmin[k]/R)):6;}
  g.putImageData(img,0,0);
  if(st.mode==='fill')data.est={x0,y0,W,H,num,den,dmin,cnt};
  L.imageOverlay(cv.toDataURL(),[[lat(y1+1,z),lon(x0,z)],[lat(y0,z),lon(x1+1,z)]],{opacity:.7,interactive:false,className:'cov-img'}).addTo(layer);
 }else T.forEach(t=>{const [x,y]=t,avg=val(t);
  L.rectangle([[lat(y+1,z),lon(x,z)],[lat(y,z),lon(x+1,z)]],{renderer:rend,stroke:false,fillColor:col((avg-lo)/(hi-lo)),fillOpacity:.62,interactive:false}).addTo(layer);});
 panel();
}
function panel(){
 if(!box)return;const d=data||{sources:[],tiles:[]},ad=d.admin;
 const logins=[...new Set(d.sources.map(s=>s.name.split('/')[0]))];
 // A station by the name entered for it, by its login only without one; a cell as "name / cell".
 const nmOf=n=>{const[l,c]=String(n).split('/'),m=(d.names||{})[l]||l;return c==null?m:m+' / cell '+c;};
 // Station first; its cells in a second list, and only when it has more than one.
 const cur=st.source.split('/')[0],cells=d.sources.filter(s=>s.name.startsWith(cur+'/')).map(s=>s.name).sort((x,y)=>x.split('/')[1]-y.split('/')[1]);
 if(data&&cur&&cells.length<2&&st.source!==cur){st.source=cur;save();}
 const opts=['<option value="">All stations (strongest)</option>'].concat(logins.map(l=>`<option value="${esc2(l)}"${cur===l?' selected':''}>${esc2(nmOf(l))}</option>`));
 if(cur&&!logins.includes(cur))opts.push(`<option value="${esc2(cur)}" selected>${esc2(nmOf(cur))}</option>`);
 const cellSel=cur&&cells.length>1?`<select id=cov-cell title="One cell of this station"><option value="${esc2(cur)}">All cells</option>${cells.map(c=>`<option value="${esc2(c)}"${st.source===c?' selected':''}>Cell ${esc2(c.split('/')[1])}</option>`).join('')}</select>`:'';
 const shown=d.shown||d.tiles,samples=shown.reduce((a,t)=>a+t[3],0),U=d.dbm?'dBm':'dBFS';
 let h=`<label><input type=checkbox id=cov-on${st.on?' checked':''}> <b>Coverage</b></label>`;
 if(st.on){
  h+=`<select id=cov-src>${opts.join('')}</select>${cellSel}<select id=cov-mode title="How the samples are drawn">${[['fill','Filled in between the samples'],['smooth','Samples only, blended'],['tiles','Samples only, squares']].map(([v,l])=>`<option value=${v}${st.mode===v?' selected':''}>${l}</option>`).join('')}</select>`
   +`<select id=cov-det title="How small a square gets when the map is zoomed out">${[['std','Detail: standard (8 px)'],['fine','Detail: precise (4 px)'],['coarse','Detail: coarse (16 px)']].map(([v,l])=>`<option value=${v}${(st.detail||'std')===v?' selected':''}>${l}</option>`).join('')}</select>`;
  if(err)h+=`<div class="n err">${esc2(err)}</div>`;
  else if(!d.tiles.length)h+=`<div class=n>${d.sources.length?'Nothing recorded in this part of the map.':'Nothing recorded yet. A sample needs a radio that sends its position and a station that reports levels (<code>feature_rssi_export</code>).'}</div>`;
  else{h+=(d.nd?`<select id=cov-unit title="A station with a measuring table (RX alignment) reports its levels in dBm too">${[['auto','Level: dBm when every tile has it'],['dbm','Level: dBm only ('+d.nd+' of '+d.tiles.length+' tiles)'],['dbfs','Level: dBFS (all tiles)']].map(([v,l])=>`<option value=${v}${(st.unit||'auto')===v?' selected':''}>${l}</option>`).join('')}</select>`:'')
   +`<div class=n>${shown.length} tile${shown.length===1?'':'s'}, ${samples} samples${d.cut?' (zoom in for all)':''}</div>`;
   if(d.nd&&!d.dbm&&(st.unit||'auto')==='auto')h+=`<div class=n>${d.nd} of ${d.tiles.length} tiles here are in dBm; shown in dBFS so that all are on one scale.</div>`;}
  if(st.mode==='fill'&&d.tiles.length)h+=`<div class=n>Between the samples the level is estimated from the samples around (the nearer, the heavier), fainter the further away. Nothing is drawn beyond the outermost sample. Click a place to see which it is.</div>`;
  h+=d.dbm?`<div class=n>Uplink level in dBm from the stations' measuring tables (at the input of the SDR, or with the correction entered at the station). Click a tile for its values.</div>`:`<div class=n>Uplink level at the station's receiver, not calibrated: compare places of one station, not stations with each other.</div>`;
  if(ad){h+=`<details id=cov-adm${st.adm?' open':''}><summary>Recorded data</summary>`
   +ad.logins.map(l=>{const s=d.sources.filter(x=>x.name.split('/')[0]===l);return `<div class=st><span title="${esc2(l)}">${esc2(nmOf(l))}</span>${ad.mobile.includes(l)?'<i title="Marked as mobile at its login (Accounts): nothing is recorded for it">mobile</i>':''}${s.length?`<button data-soft="${esc2(l)}" title="After work on the antenna: every square keeps one sample of its mean so far, so what is measured from now on counts">Soft reset</button><button data-clr="${esc2(l)}">Clear</button>`:''}</div>`;}).join('')
   +(d.sources.length?`<div class=st><span></span><button data-clr="">Clear all</button></div>`:'')+`</details>`;}
 }
 box.innerHTML=h;
 // The scale lies on the map itself (phone: along the bottom, else left of this box), so it
 // stays when the boxes are folded away; one scale per view, in the unit the tiles are drawn in.
 const has=st.on&&!err&&d.tiles.length&&d.lo!=null;
 if(has&&!scale){scale=L.DomUtil.create('div','cov-scale',map.getContainer());}
 if(scale){scale.style.display=has?'':'none';
  if(has){scale.innerHTML=`<div class=bar style="background:${grad}"></div><div class=sc><span>${d.lo.toFixed(0)} ${U} weak${d.dbm?' ('+sTxt(d.lo)+')':''}</span><span>strong ${d.hi.toFixed(0)}${d.dbm?' ('+sTxt(d.hi)+')':''}</span></div>`;
   scale.style.setProperty('--cov-w',box.offsetWidth+'px');}}
 const q=s=>box.querySelector(s);
 q('#cov-on').onchange=e=>{st.on=e.target.checked;save();if(st.on){layer.addTo(map);load();}else{map.removeLayer(layer);layer.clearLayers();panel();}};
 if(q('#cov-src'))q('#cov-src').onchange=e=>{st.source=e.target.value;save();load();};
 if(q('#cov-cell'))q('#cov-cell').onchange=e=>{st.source=e.target.value;save();load();};
 if(q('#cov-unit'))q('#cov-unit').onchange=e=>{st.unit=e.target.value;save();draw();};
 if(q('#cov-det'))q('#cov-det').onchange=e=>{st.detail=e.target.value;save();load();};
 if(q('#cov-mode'))q('#cov-mode').onchange=e=>{st.mode=e.target.value;save();draw();};
 if(q('#cov-adm'))q('#cov-adm').ontoggle=e=>{st.adm=e.target.open;save();};
 const post=async(url,body)=>{const r=await fetch(url,{method:'POST',headers:{'Content-Type':'application/json'},body:JSON.stringify(body)});if(!r.ok){err=(await r.text())||('HTTP '+r.status);panel();return;}load();};
 box.querySelectorAll('[data-soft]').forEach(b=>b.onclick=()=>{if(b.dataset.sure){post('/api/coverage/clear',{source:b.dataset.soft,soft:true});}else{b.dataset.sure=1;b.textContent='Really reset?';b.style.borderColor='#d66a00';b.style.color='#d66a00';}});
 box.querySelectorAll('[data-clr]').forEach(b=>b.onclick=()=>{const s=b.dataset.clr;
  if(b.dataset.sure){post('/api/coverage/clear',s?{source:s}:{});}else{b.dataset.sure=1;b.textContent=s?'Really clear?':'Really clear all?';b.style.borderColor='#c62828';b.style.color='#c62828';}});
}
const C=L.Control.extend({options:{position:'topright'},onAdd(){box=L.DomUtil.create('div','cov');L.DomEvent.disableClickPropagation(box);L.DomEvent.disableScrollPropagation(box);panel();return box;}});
// Phone width: the coverage box folds away behind a menu button.
const M=L.Control.extend({options:{position:'topright'},onAdd(){const b=L.DomUtil.create('button','map-menu');b.type='button';b.title='Map layers';b.setAttribute('aria-label','Map layers');b.setAttribute('aria-expanded','false');
 b.innerHTML='<svg width="18" height="18" viewBox="0 0 18 18" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round"><path d="M3 5h12M3 9h12M3 13h12"/></svg>';
 L.DomEvent.disableClickPropagation(b);b.onclick=()=>{const shut=b.parentNode.classList.toggle('menu-shut');b.setAttribute('aria-expanded',String(!shut));};return b;}});
const menu=new M();map.addControl(menu);menu.getContainer().parentNode.classList.add('menu-shut');
map.addControl(new C());
map.on('moveend',()=>{if(st.on)load();});
// A click on a tile: its values.
map.on('click',e=>{if(!st.on||!data||!data.at)return;const z=data.z,n=2**z,r=e.latlng.lat*Math.PI/180;
 const x=Math.floor((e.latlng.lng+180)/360*n),y=Math.floor((1-Math.asinh(Math.tan(r))/Math.PI)/2*n),t=data.at[x+','+y],E=data.est;
 let h='';
 if(t)h=data.pop(t);
 else if(E&&x>=E.x0&&y>=E.y0&&x<E.x0+E.W&&y<E.y0+E.H){const k=(y-E.y0)*E.W+x-E.x0;
  if(E.den[k]){const m=40075016.686*Math.cos(r)/n;h=`<b>about ${(E.num[k]/E.den[k]).toFixed(1)} ${data.dbm?'dBm</b> / '+sTxt(E.num[k]/E.den[k]):'dBFS</b>'} (estimated)<br>no sample here; from ${E.cnt[k]} tile${E.cnt[k]===1?'':'s'} with samples around<br>nearest about ${Math.round(E.dmin[k]*m/5)*5||5} m away`;}}
 if(h)L.popup().setLatLng(e.latlng).setContent(h).openOn(map);});
setInterval(()=>{if(st.on&&!document.hidden&&!(box&&box.querySelector('[data-sure]')))load();},30000);
if(st.on){layer.addTo(map);load();}
})();
</script>"##;

#[cfg(test)]
mod tests {
    use super::*;

    const VIENNA: (f64, f64) = (48.2082, 16.3738);

    #[test]
    fn a_tile_is_in_dbm_while_its_newest_sample_is() {
        let dir = std::env::temp_dir().join(format!("brew-cov-dbm-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let storage = dir.join("store");
        let mut c = Coverage::load(Some(&storage));
        let (la, lo) = VIENNA;
        c.add("bs1", la, lo, -40.0, None, 100); // before the station had a table
        c.add("bs1", la, lo, -44.0, Some(-84.0), 200);
        c.add("bs1", la, lo, -46.0, Some(-86.0), 300);
        c.add("bs2", la, lo, -20.0, Some(-95.0), 300); // stronger in dBFS, weaker in dBm
        c.add("bs3", la, lo + 0.01, -50.0, None, 300);
        let one = |c: &Coverage, s: &str| c.query(TILE_Z, Some(s), None).tiles[0];
        let t = one(&c, "bs1");
        assert_eq!((t.2, t.3, t.7, t.8), (-43.3, 3, Some(-85.0), Some(-84.0)), "dBFS over all samples, dBm over the ones that had it");
        assert_eq!((one(&c, "bs3").7, one(&c, "bs3").8), (None, None));
        let all = c.query(TILE_Z, None, None);
        let here = all.tiles.iter().find(|t| t.7.is_some()).unwrap();
        assert_eq!(all.sources[here.6].name, "bs1", "the strongest station is the one with more dBm");

        // Written and read again; a file without the dBm part reads as before.
        c.flush(1, true);
        let mut again = Coverage::load(Some(&storage));
        assert_eq!(one(&again, "bs1"), t);
        let file = { let mut s = storage.as_os_str().to_owned(); s.push(".coverage"); std::path::PathBuf::from(s) };
        let mut json: serde_json::Value = serde_json::from_slice(&std::fs::read(&file).unwrap()).unwrap();
        assert_eq!(json["sources"]["bs1"][0].as_array().unwrap().len(), 7, "the rows an older server reads are unchanged");
        json.as_object_mut().unwrap().remove("dbm");
        std::fs::write(&file, serde_json::to_vec(&json).unwrap()).unwrap();
        assert_eq!((one(&Coverage::load(Some(&storage)), "bs1").2, one(&Coverage::load(Some(&storage)), "bs1").7), (-43.3, None));

        // The receiver was changed, its table no longer applies: the tile is dBFS again.
        again.add("bs1", la, lo, -30.0, None, 400);
        assert_eq!((one(&again, "bs1").3, one(&again, "bs1").7), (4, None));
        // A soft reset keeps the dBm mean of a tile that is in dBm, and does not revive an old one.
        c.soften(Some("bs1"));
        assert_eq!((one(&c, "bs1").2, one(&c, "bs1").3, one(&c, "bs1").7), (-43.3, 1, Some(-85.0)));
        again.soften(Some("bs1"));
        assert_eq!(one(&again, "bs1").7, None);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_position_lands_in_its_tile() {
        // Slippy map tile of Vienna's centre at the stored zoom (x = (lon+180)/360*2^z).
        let (x, y) = tile_of(VIENNA.0, VIENNA.1).unwrap();
        assert_eq!(x, ((16.3738 + 180.0) / 360.0 * (1u32 << TILE_Z) as f64) as u32);
        assert!((90_800..90_950).contains(&(y >> (TILE_Z - 18))), "y = {y}");
        assert!(tile_of(0.0, 0.0).is_none(), "0/0 is no fix");
        assert!(tile_of(89.0, 10.0).is_none() && tile_of(f64::NAN, 1.0).is_none());
        // One tile width (about 13 m here) further east is the next tile.
        assert_eq!(tile_of(VIENNA.0, VIENNA.1 + 360.0 / (1u32 << TILE_Z) as f64).unwrap().0, x + 1);
    }

    #[test]
    fn samples_are_summed_per_tile_and_source() {
        let mut c = Coverage::default();
        assert!(c.add("bs1", VIENNA.0, VIENNA.1, -40.0, None, 1000));
        assert!(c.add("bs1", VIENNA.0, VIENNA.1, -50.0, None, 2000));
        assert!(c.add("bs2", VIENNA.0, VIENNA.1, -70.0, None, 3000));
        assert!(!c.add("bs1", VIENNA.0, VIENNA.1, f32::NAN, None, 1) && !c.add("bs1", VIENNA.0, VIENNA.1, 55.0, None, 1) && !c.add("", VIENNA.0, VIENNA.1, -40.0, None, 1));
        let a = c.query(TILE_Z, Some("bs1"), None);
        assert_eq!(a.tiles.len(), 1);
        let t = a.tiles[0];
        assert_eq!((t.2, t.3, t.4, t.5), (-45.0, 2, -40.0, 2000));
        // All stations: the strongest mean per tile wins, with its source.
        let all = c.query(TILE_Z, None, None);
        assert_eq!(all.tiles.len(), 1);
        assert_eq!(all.sources[all.tiles[0].6].name, "bs1");
        assert_eq!(c.query(TILE_Z, Some("bs2"), None).tiles[0].2, -70.0);
        assert!(c.query(TILE_Z, Some("nobody"), None).tiles.is_empty());
    }

    #[test]
    fn a_coarser_zoom_merges_tiles_and_a_box_cuts() {
        let mut c = Coverage::default();
        // Four neighbours of one tile of the next coarser zoom, and one far away.
        let (x, y) = tile_of(VIENNA.0, VIENNA.1).unwrap();
        let (x, y) = (x & !1, y & !1);
        for (i, (dx, dy)) in [(0, 0), (1, 0), (0, 1), (1, 1)].into_iter().enumerate() {
            c.data.entry("bs1".into()).or_default().insert((x + dx, y + dy), Tile::one(-40.0 - 10.0 * i as f32, None, 1));
        }
        assert!(c.add("bs1", 47.0, 15.0, -80.0, None, 5));
        assert_eq!(c.query(TILE_Z, None, None).tiles.len(), 5);
        let a = c.query(TILE_Z - 1, None, None);
        assert_eq!(a.tiles.len(), 2);
        let merged = a.tiles.iter().find(|t| t.3 == 4).unwrap();
        assert_eq!((merged.0, merged.1, merged.2, merged.4), (x >> 1, y >> 1, -55.0, -40.0));
        assert_eq!(c.query(3, None, None).z, MIN_Z, "zoom is clamped");
        // Only Vienna in the box.
        let b = c.query(TILE_Z, None, Some((16.0, 48.0, 16.6, 48.4)));
        assert_eq!(b.tiles.len(), 4);
    }

    #[test]
    fn a_level_and_a_position_pair_once() {
        let mut c = Coverage::default();
        let (la, lo) = VIENNA;
        // No level yet: the position is only remembered.
        assert!(!c.on_position(7, Some("bs1"), la, lo, None, 100_000));
        // The level for it comes right after: one sample.
        assert!(c.on_level(7, Some("bs1"), -42.0, None, 100_200));
        // The next position finds only that used level: nothing.
        assert!(!c.on_position(7, Some("bs1"), la, lo, Some((-42.0, 100_200, None)), 105_000));
        // A newer level measured shortly before a position counts.
        assert!(c.on_position(7, Some("bs1"), la, lo, Some((-44.0, 109_000, None)), 110_000));
        // An old level does not.
        assert!(!c.on_position(8, Some("bs1"), la, lo, Some((-44.0, 100_000, None)), 100_000 + BEFORE_MS + 1));
        // A radio that talks 30 s after its position still counts, later not.
        assert!(c.on_level(8, Some("bs1"), -50.0, None, 100_000 + BEFORE_MS + 1 + AFTER_MS));
        assert!(!c.on_level(8, Some("bs1"), -50.0, None, 100_000 + BEFORE_MS + 2 + AFTER_MS));
        // No station (terminal login, mobile station, recording off): nothing.
        assert!(!c.on_position(9, None, la, lo, Some((-40.0, 200_000, None)), 200_000));
        assert!(!c.on_level(9, None, -40.0, None, 200_100));
        // A radio that never sent a position.
        assert!(!c.on_level(10, Some("bs1"), -40.0, None, 200_100));
        let a = c.query(TILE_Z, None, None);
        assert_eq!((a.tiles.len(), a.tiles[0].3), (1, 3));
    }

    #[test]
    fn clear_takes_a_station_with_its_cells_and_the_file_survives_a_restart() {
        let dir = std::env::temp_dir().join(format!("brew-coverage-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let storage = dir.join("history.bin");
        let mut c = Coverage::load(Some(&storage));
        c.add("bs1", VIENNA.0, VIENNA.1, -40.0, None, 1);
        c.add("bs1/2", VIENNA.0, VIENNA.1 + 0.01, -45.5, None, 2);
        c.add("bs10", VIENNA.0, VIENNA.1, -60.0, None, 3);
        c.flush(10, false);
        assert!(Coverage::load(Some(&storage)).sources().is_empty(), "not written all the time");
        c.flush(SAVE_EVERY_MS, false);
        let again = Coverage::load(Some(&storage));
        assert_eq!(again.sources(), c.sources());
        assert_eq!(again.query(TILE_Z, Some("bs1"), None).tiles.len(), 2, "a login shows all its cells");
        assert_eq!(again.query(TILE_Z, Some("bs1/2"), None).tiles[0].2, -45.5);
        let mut c = again;
        assert_eq!(c.clear(Some("bs1")), 2);
        assert_eq!(c.sources().iter().map(|s| s.name.as_str()).collect::<Vec<_>>(), ["bs10"], "bs10 is another station");
        c.flush(20, true);
        assert_eq!(Coverage::load(Some(&storage)).tiles(), 1);
        assert_eq!(c.clear(None), 1);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_oldest_tiles_go_when_the_store_is_full() {
        let mut c = Coverage::default();
        let m = c.data.entry("bs1".into()).or_default();
        for i in 0..MAX_TILES as u32 { m.insert((i, 0), Tile::one(-50.0, None, i as u64)); }
        assert!(c.add("bs1", VIENNA.0, VIENNA.1, -40.0, None, u64::MAX));
        assert!(c.tiles() <= MAX_TILES - MAX_TILES / 10 + 1 && c.tiles() > MAX_TILES / 2);
        assert!(!c.data["bs1"].contains_key(&(0, 0)) && c.data["bs1"].contains_key(&tile_of(VIENNA.0, VIENNA.1).unwrap()));
    }

    /// 10 stations, 25 radios, through the router: positions as SDS, levels as
    /// `SERVICE_RSSI`. One station is mobile, one login is a terminal login, one
    /// radio never sends a position, one station reports no levels.
    #[tokio::test]
    async fn sim_10_stations_25_radios() {
        use crate::protocol::{self, ConnVersion, SUB_REGISTER};
        let state = AppState::for_test();
        let (tx, _rx) = tokio::sync::mpsc::unbounded_channel();
        let bs: Vec<uuid::Uuid> = (0..10).map(|_| uuid::Uuid::new_v4()).collect();
        let login = |n: usize| format!("{}", 1000001 + n);
        for (n, id) in bs.iter().enumerate() {
            state.inner.write().await.clients.insert(*id, crate::state::Client {
                tx: tx.clone(), mode: ClientMode::Basestation, version: ConnVersion::V0,
                version_announced: false, remote_addr: None, client_ip: None, connected_at_ms: 0, username: Some(login(n)),
            });
        }
        state.coverage_cfg.write().unwrap().mobile = vec![login(3)];
        state.issi_kinds.write().unwrap().insert(login(4), "bridge".into());
        let packet = |p: Vec<u8>, from| crate::router::handle_packet(state.clone(), from, p);
        let rssi = |issi: u32, dbfs: f32| protocol::build_service(protocol::SERVICE_RSSI, &format!(r#"{{"issi":{issi},"rssi_dbfs":{dbfs}}}"#));
        let station = |issi: u32| (issi % 10) as usize;
        // Every radio has its own place, about a kilometre apart.
        let place = |issi: u32| (48.0 + (issi % 5) as f64 * 0.01, 16.0 + (issi % 25) as f64 * 0.015);
        for round in 0..3u32 {
            for issi in 2320001..2320026u32 {
                let n = station(issi);
                if round == 0 { packet(protocol::build_subscriber_message(SUB_REGISTER, issi, &[]), bs[n]).await; }
                if issi == 2320025 { packet(rssi(issi, -30.0), bs[n]).await; continue; }
                let (lat, lon) = place(issi);
                let id = uuid::Uuid::new_v4();
                packet(protocol::build_short_transfer(&id, issi, 9), bs[n]).await;
                packet(protocol::build_sds_transfer_frame(&id, 8 * 20, format!("{lat:.5}, {lon:.5}").as_bytes()), bs[n]).await;
                // Station 7 reports nothing; another station's level for the radio must not count.
                if n != 7 { packet(rssi(issi, -40.0 - n as f32 - round as f32), bs[n]).await; }
                packet(rssi(issi, -1.0), bs[(n + 1) % 10]).await;
            }
        }
        let c = state.coverage.lock().unwrap();
        let a = c.query(TILE_Z, None, None);
        let names: Vec<&str> = a.sources.iter().map(|s| s.name.as_str()).collect();
        // Not the mobile station (3), not the bridge login (4), not the silent one (7).
        assert_eq!(names, ["1000001", "1000002", "1000003", "1000006", "1000007", "1000009", "1000010"]);
        // 24 radios with positions, on station `issi % 10`.
        let on = |n: usize| (2320001..2320025u32).filter(|i| station(*i) == n).count();
        for s in &a.sources {
            let n: usize = s.name.parse::<usize>().unwrap() - 1000001;
            assert_eq!((s.tiles, s.samples), (on(n), 3 * on(n) as u64), "{}", s.name);
        }
        for t in &a.tiles {
            let n: usize = a.sources[t.6].name.parse::<usize>().unwrap() - 1000001;
            assert_eq!((t.2, t.3, t.4), (-41.0 - n as f32, 3, -40.0 - n as f32), "mean and strongest of the three rounds");
        }
        assert_eq!(a.tiles.len(), 24 - on(3) - on(4) - on(7));
        // Far out, the radios of one station merge into one tile; nothing is lost.
        let far = c.query(8, Some("1000001"), None);
        assert_eq!((far.tiles.len(), far.tiles[0].3 as usize), (1, 3 * on(0)));
    }

    /// Soft reset after work on the antenna: the tiles stay where they are
    /// with one sample of their mean, other stations are untouched, and what
    /// is measured afterwards outweighs the old quickly.
    #[test]
    fn soft_reset_keeps_one_sample_per_tile_so_new_ones_count() {
        let mut c = Coverage::default();
        let (la, lo) = VIENNA;
        let (x, y) = tile_of(la, lo).unwrap();
        for (i, v) in [-60.0f32, -62.0, -64.0, -66.0].into_iter().enumerate() {
            c.add("bs1/0", la, lo, v, None, 100 + i as u64);
            c.add("bs2", la, lo, v, None, 100 + i as u64);
        }
        c.add("bs1/1", la, lo + 0.01, -70.0, None, 200);
        // Only tiles with more than one sample change: one of the three of bs1.
        assert_eq!(c.soften(Some("bs1")), 1);
        let t = c.data["bs1/0"][&(x, y)];
        assert_eq!((t.n, t.sum, t.min, t.max, t.last_ms), (1, -63.0, -63.0, -63.0, 103));
        assert_eq!(c.data["bs2"][&(x, y)].n, 4, "another station keeps its samples");
        assert_eq!(c.tiles(), 3, "no tile is lost");
        // Three new samples at -40: the mean is mostly new (was -63).
        for i in 0..3 { c.add("bs1/0", la, lo, -40.0, None, 300 + i); }
        let t = c.data["bs1/0"][&(x, y)];
        assert!(((t.sum / t.n as f64) + 45.75).abs() < 1e-6 && t.max == -40.0);
        assert_eq!(c.soften(None), 2, "everything: bs1/0 again and bs2");
    }

    /// The box lists a station by the name entered for it, the login only without one.
    #[test]
    fn stations_are_named_where_a_name_is_entered() {
        let mut config = crate::config::Config::default();
        config.bts_locations.insert("1000001".into(), crate::config::BtsLocationConfig { name: " Eisenstadt ".into(), lat: 47.8, lon: 16.5, icon: None });
        config.bts_locations.insert("1000002".into(), crate::config::BtsLocationConfig { name: "".into(), lat: 47.8, lon: 16.6, icon: None });
        let (state, _rx) = AppState::new(config, std::path::PathBuf::from("test.toml"));
        let names = station_names(&state, ["1000001", "1000002", "1000003"].into_iter());
        assert_eq!(names.into_iter().collect::<Vec<_>>(), [("1000001".to_string(), "Eisenstadt".to_string())]);
        assert!(MAP_JS.contains("(d.names||{})[l]||l"));
        // A drawn square shrinks with the zoom: 32 px at zoom 18 down to 4 px from zoom 15 out.
        assert!(MAP_JS.contains("mz+3+Math.min(STEPS[st.detail]||2,Math.max(0,18-mz))"));
        // Phone width: the boxes fold away behind a menu button.
        // The scale is its own element on the map, not part of the box that folds away.
        assert!(MAP_JS.contains("L.DomUtil.create('div','cov-scale',map.getContainer())") && MAP_JS.contains(".cov-scale{top:auto;bottom:24px"));
        assert!(MAP_JS.contains("map-menu") && MAP_JS.contains(".leaflet-right.menu-shut>.cov{display:none}"));
        // Cells in a list of their own, only for a station with more than one.
        assert!(MAP_JS.contains("id=cov-cell") && MAP_JS.contains("cells.length>1") && !MAP_JS.contains("d.sources.filter(s=>s.name.includes('/'))"));
    }

    #[test]
    fn settings_are_checked() {
        assert!(CoverageConfig::default().is_default());
        assert!(CoverageConfig { mobile: vec!["".into()] }.validate().is_err());
        let mut c: CoverageConfig = toml::from_str("mobile = [\"car1\"]").unwrap();
        assert!(c.is_mobile("car1") && !c.is_mobile("car10"));
        // The tick at the login: set twice is one entry, taken away it is gone.
        c.set_mobile("bus2", true).unwrap();
        c.set_mobile("bus2", true).unwrap();
        assert_eq!(c.mobile, ["bus2", "car1"]);
        c.set_mobile("car1", false).unwrap();
        assert_eq!(c.mobile, ["bus2"]);
        assert!(c.set_mobile("", true).is_err());
    }
}
