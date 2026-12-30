//! Basestation Telemetry channel: one-way BTS -> collector push of live
//! station state over a BTS-initiated WebSocket (subprotocol
//! `basestation-telemetry-v2`). See basestation-telemetry-control-api.md.
use crate::{fsnet, state::AppState};
use axum::extract::ws::{Message, WebSocket};
use futures_util::StreamExt;
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, HashMap, HashSet, VecDeque},
    sync::Arc,
    time::{SystemTime, UNIX_EPOCH},
};
use tracing::{debug, info, warn};

pub fn now_ms() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_millis() as u64
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MsGroupInfo {
    pub gssi: u32,
    pub mnemonic: Option<String>,
    pub attachment_mode: Option<u8>,
    pub is_dynamic: bool,
    pub is_attached: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DgnaStatusInfo {
    pub issi: u32,
    pub gssi: u32,
    pub attach: bool,
    pub accepted: bool,
    pub source: String,
    pub detail: String,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum HealthLevel {
    Ok,
    Degraded,
    Critical,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum HealthDomain {
    Service,
    Backhaul,
    Radios,
    Congestion,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DomainHealth {
    pub domain: HealthDomain,
    pub level: HealthLevel,
    pub detail: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HealthSnapshot {
    pub overall: HealthLevel,
    pub domains: Vec<DomainHealth>,
    pub last_action: Option<String>,
    pub uptime_secs: u64,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SysSensorKind {
    Temperature,
    Voltage,
    Current,
    Power,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SysSensor {
    pub name: String,
    pub kind: SysSensorKind,
    pub value: f32,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TxVisual {
    pub sample_rate: f32,
    pub center_freq_hz: f64,
    pub rms_dbfs: f32,
    pub peak_dbfs: f32,
    pub spectrum_db_tenths: Vec<i16>,
    pub constellation_iq: Vec<i16>,
    pub carriers: Vec<(u16, f64)>,
    pub constellation_carrier: Option<(u16, f64)>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TxQuality {
    pub papr_db: f32,
    pub evm_pct: f32,
    pub dc_offset_i: f32,
    pub dc_offset_q: f32,
    pub iq_amplitude_imbalance_db: f32,
    pub iq_phase_imbalance_deg: f32,
    pub carrier_leakage_db: f32,
    pub occupied_bandwidth_hz: f32,
    pub evm_carrier: Option<(u16, f64)>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SdrHealth {
    pub temperature_c: Option<f32>,
    pub tx_gains: Vec<(String, f32)>,
    pub rx_gains: Vec<(String, f32)>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SysHealthInfo {
    pub total_power_w: Option<f32>,
    pub sensors: Vec<SysSensor>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum TelemetryEvent {
    MsRegistration { issi: u32 },
    MsDeregistration { issi: u32 },
    MsTimeoutDrop { issi: u32 },
    MsGroupAttach { issi: u32, gssis: Vec<u32> },
    MsGroupDetach { issi: u32, gssis: Vec<u32> },
    MsGroupsSnapshot { issi: u32, gssis: Vec<u32> },
    MsGroupCatalogSnapshot { issi: u32, groups: Vec<MsGroupInfo> },
    MsRssi { issi: u32, rssi_dbfs: f32 },
    MsEnergySaving { issi: u32, mode: u8 },
    DgnaStatus(DgnaStatusInfo),

    GroupCallStarted { call_id: u16, gssi: u32, caller_issi: u32, carrier_num: u16, ts: u8, priority: u8 },
    GroupCallEnded { call_id: u16, gssi: u32 },
    IndividualCallStarted {
        call_id: u16, calling_issi: u32, called_issi: u32, simplex: bool,
        carrier_num: u16, ts: u8,
        peer_carrier_num: Option<u16>, peer_ts: Option<u8>,
        priority: u8,
    },
    IndividualCallEnded { call_id: u16 },
    CallSpeakerChanged { call_id: u16, is_group: bool, dest_addr: u32, speaker_issi: u32, carrier_num: u16, ts: u8 },
    TsVoiceActivity { carrier_num: u16, ts: u8, speaker_issi: Option<u32> },

    SdsActivity { source_issi: u32, dest_issi: u32 },
    SdsLog { direction: String, source_issi: u32, dest_issi: u32, is_group: bool, protocol_id: u8, text: String },

    TxVisual(TxVisual),
    TxQuality(TxQuality),
    SdrHealth(SdrHealth),
    SysHealth(SysHealthInfo),
    HealthSnapshot(HealthSnapshot),

    EmergencyAlarm { source_issi: u32, dest_ssi: u32 },
    EmergencyCancel { source_issi: u32 },

    BrewConnected { connected: bool, server_version: u8 },
    DapnetLog { direction: String, id: String, callsign: String, recipient: String, text: String, priority: Option<u8>, paths: Vec<String> },
    /// Multi-cell station: the MS that just registered is on this cell (0 = primary).
    MsCell { issi: u32, cell: u8 },
    /// Every cell the station runs (primary first), sent periodically.
    CellsSnapshot { site_linked: bool, cells: Vec<CellInfo> },
    /// Sent by Bost FlowStation first on every telemetry connect: its release
    /// ("v0.5.1"), release plus build hash, and upstream FlowStation version.
    StationVersion { version: String, build: String, upstream: String },
    /// Multi-cell: RF data from an additional cell's SDR (the primary's comes
    /// untagged, as `TxQuality` / `SdrHealth`).
    CellRf { cell: u8, event: CellRfEvent },
    /// The Basestation's configured position (`[telemetry]` latitude/longitude),
    /// sent periodically and only when it has one -- never (0, 0).
    SiteLocation { name: Option<String>, lat: f64, lon: f64 },
    /// Multi Network: the radio registered on (V)ASSI `issi` is `home_issi` of network
    /// `mcc`/`mnc` (`network`: its name, empty when unknown). Sent right after its registration.
    MsVisitor { issi: u32, mcc: u16, mnc: u16, home_issi: u32, network: String },
}

/// The RF events an additional cell reports inside `CellRf`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum CellRfEvent {
    /// Spectrum snapshot; newer Basestations keep it off the backhaul. Not used.
    TxVisual(serde_json::Value),
    TxQuality(TxQuality),
    SdrHealth(SdrHealth),
}

/// Latest RF metrics of one additional cell.
#[derive(Debug, Clone, Default, Serialize)]
pub struct CellRfState {
    pub tx_quality: Option<TxQuality>,
    pub sdr_health: Option<SdrHealth>,
}

/// One cell of a Basestation, from its `CellsSnapshot`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CellInfo {
    pub id: u8,
    pub primary: bool,
    pub main_carrier: u16,
    pub secondary_carrier: Option<u16>,
    pub carriers: Vec<CellCarrierInfo>,
    /// Mobile country / network code; absent from builds that predate the fields.
    #[serde(default)]
    pub mcc: Option<u16>,
    #[serde(default)]
    pub mnc: Option<u16>,
    pub colour_code: u8,
    pub location_area: u16,
    pub neighbours: u16,
    pub device: Option<String>,
    pub registered_radios: u32,
    /// ISSIs registered on this cell. `None` from FlowStation builds that
    /// predate the field; those keep the event-derived registration list.
    #[serde(default)]
    pub registered_issis: Option<Vec<u32>>,
    pub rf_state: Option<String>,
    pub rf_detail: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CellCarrierInfo {
    pub carrier_num: u16,
    pub tx_freq_hz: u32,
    pub rx_freq_hz: u32,
}

#[derive(Debug, Clone, Serialize)]
pub struct TelemetryCall {
    pub call_id: u16,
    pub is_group: bool,
    pub gssi_or_called: u32,
    pub source_issi: u32,
    pub carrier_num: u16,
    pub ts: u8,
    pub priority: u8,
    pub started_at_ms: u64,
}

/// One subscriber registration lifecycle event (register / deregister /
/// timeout-drop) on a Basestation, kept as a rolling log so the dashboard can
/// show registration activity over time rather than only the current
/// registered set (see `registrations_list`).
#[derive(Debug, Clone, Serialize)]
pub struct RegLogEntry {
    /// Identifies the entry in the stored history (`RegHistory`), so a later
    /// change (cell tagged, guest renamed) replaces it there.
    #[serde(skip)]
    pub id: u64,
    pub at_ms: u64,
    pub issi: u32,
    /// "register", "deregister", "timeout" (a silent drop after the
    /// subscriber stopped renewing its registration) or "roamed" (it
    /// registered on another Basestation, see `[roaming]`).
    pub kind: &'static str,
    /// For "roamed": the Basestation the subscriber moved to.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub roamed_to: Option<String>,
    /// For "register": the cell the radio registered on (`<login>/<cell>`
    /// and its carrier), when the Basestation reports it over Brew
    /// (`SERVICE_MS_CELL`, see `TelemetryState::tag_cell`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cell: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub carrier: Option<u16>,
}

#[derive(Debug, Clone, Serialize)]
pub struct SdsLogEntry {
    pub at_ms: u64,
    pub direction: String,
    pub source_issi: u32,
    pub dest_issi: u32,
    pub is_group: bool,
    pub protocol_id: u8,
    pub text: String,
}

/// A telemetry SDS log entry as persisted to the history store, tagged with the
/// reporting station so it can be told apart on replay.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SdsTelemetryRecord {
    pub bts: String,
    pub at_ms: u64,
    pub direction: String,
    pub source_issi: u32,
    pub dest_issi: u32,
    pub is_group: bool,
    pub protocol_id: u8,
    pub text: String,
}

impl SdsTelemetryRecord {
    fn from_entry(bts: &str, entry: &SdsLogEntry) -> Self {
        Self {
            bts: bts.to_string(),
            at_ms: entry.at_ms,
            direction: entry.direction.clone(),
            source_issi: entry.source_issi,
            dest_issi: entry.dest_issi,
            is_group: entry.is_group,
            protocol_id: entry.protocol_id,
            text: entry.text.clone(),
        }
    }
}

/// One radio's received signal strength (uplink, dBFS at the station's SDR,
/// not calibrated to dBm) as shown on the dashboard.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct RssiReading {
    pub dbfs: f32,
    pub at_ms: u64,
    /// "brew" (`SERVICE_RSSI` on the Brew connection) or "telemetry".
    pub via: &'static str,
    /// The same level in dBm, when the station has a measuring table for the
    /// radio's cell and reported it (Brew extension `rssi-dbm`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub dbm: Option<crate::rx_level::Dbm>,
    /// `dbm` as text with the S value: `-85.0 dBm / S9 + 8 dB`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub dbm_text: Option<String>,
}

/// Live, in-memory picture of one connected Basestation BTS derived from its
/// telemetry stream. Resets when the connection drops (no persistence, mirrors
/// the rest of this server's dashboard state).
#[derive(Debug, Clone, Serialize)]
pub struct TelemetryBts {
    pub id: String,
    /// Which telemetry connection this picture belongs to. A station that
    /// reconnects before its old connection is seen to end gets a new entry;
    /// the old connection must not remove it when it ends (`detach`).
    #[serde(skip)]
    pub conn: u64,
    /// Remote IP address of the Basestation's telemetry connection, e.g.
    /// "10.19.144.201". `None` if the peer address could not be determined.
    pub ip: Option<String>,
    /// Software release the Basestation reported (`StationVersion`), e.g.
    /// "v0.5.1". `None` for stations that do not announce one.
    pub version: Option<String>,
    /// Release plus build hash, e.g. "v0.5.1-3ac72f7".
    pub build: Option<String>,
    pub connected_at_ms: u64,
    pub last_event_at_ms: u64,
    pub health: Option<HealthSnapshot>,
    pub backhaul_connected: Option<bool>,
    #[serde(skip)]
    pub registrations: HashSet<u32>,
    pub registration_count: usize,
    /// Sorted list of registered subscriber ISSIs, derived from `registrations`.
    /// Exposed to the dashboard so it can show who is registered on this station
    /// (the `registrations` HashSet itself is skipped for stable JSON ordering).
    pub registrations_list: Vec<u32>,
    /// Rolling log of registration lifecycle events (register/deregister/
    /// timeout) on this station, newest first, capped like `recent_sds`.
    #[serde(skip)]
    pub recent_regs: VecDeque<RegLogEntry>,
    /// Serialized view of `recent_regs` for the dashboard.
    pub recent_regs_out: Vec<RegLogEntry>,
    /// Entries added or changed since the last `TelemetryState::flush_regs`
    /// (they go to the stored registration history).
    #[serde(skip)]
    pub reg_changed: Vec<RegLogEntry>,
    /// Multi-cell stations only: cell each registered ISSI is on (0 = primary).
    #[serde(skip)]
    pub ms_cell: HashMap<u32, u8>,
    /// Multi Network: (V)ASSI -> home ISSI of the visitor on it (`MsVisitor`), so the
    /// registration log names the radio as the rest of the server knows it.
    #[serde(skip)]
    pub visitor_home: HashMap<u32, u32>,
    /// Serialized view of `ms_cell` as sorted `[issi, cell]` pairs.
    pub ms_cell_out: Vec<(u32, u8)>,
    /// Latest `CellsSnapshot`: the station's cells, primary first (empty until one arrives).
    pub cells: Vec<CellInfo>,
    /// Position the Basestation reported (`SiteLocation`), if it has one.
    pub site_name: Option<String>,
    pub site_location: Option<(f64, f64)>,
    /// When that position was last advertised to federation peers (ms).
    #[serde(skip)]
    pub site_advertised_ms: u64,
    /// Whether the cells share the backhaul through the site switch.
    pub site_linked: Option<bool>,
    pub active_calls: HashMap<u16, TelemetryCall>,
    pub emergencies: HashSet<u32>,
    pub last_tx_quality: Option<TxQuality>,
    pub last_sdr_health: Option<SdrHealth>,
    /// Multi-cell: latest RF metrics of each additional cell, keyed by cell id
    /// (the primary's are `last_tx_quality` / `last_sdr_health`).
    pub cell_rf: BTreeMap<u8, CellRfState>,
    pub last_sys_health: Option<SysHealthInfo>,
    #[serde(skip)]
    pub recent_sds: VecDeque<SdsLogEntry>,
    pub recent_sds_out: Vec<SdsLogEntry>,
    /// Latest decoded position per subscriber ISSI, from textual position
    /// beacons seen in the SDS stream on this station. Binary LIP beacons carry
    /// no recoverable coordinates (see the `position` module), so this only
    /// contains subscribers that beacon a textual position.
    #[serde(skip)]
    pub positions: HashMap<u32, MsPosition>,
    /// Serialized view of `positions` for the dashboard/map, newest first.
    pub positions_out: Vec<MsPosition>,
    /// Position beacons that were seen but could NOT be turned into coordinates,
    /// keyed by ISSI: binary LIP with no payload on the telemetry channel, or
    /// no-fix (all-zero) reports. Lets the dashboard show "beaconing but not
    /// plottable" instead of the radio appearing silent.
    #[serde(skip)]
    pub undecoded_beacons: HashMap<u32, UndecodedBeacon>,
    /// Serialized view of `undecoded_beacons`, newest first.
    pub undecoded_beacons_out: Vec<UndecodedBeacon>,
    /// Latest transmit EVM (error vector magnitude, %) from TxQuality. Lower is
    /// better; shown as an SNR-adjacent quality indicator (not a true SNR).
    pub evm_pct: Option<f32>,
    /// Latest received signal strength (dBFS) reported for an MS via MsRssi.
    /// This is RSSI, not SNR. Retained as the station's most-recent reading.
    pub rssi_dbfs: Option<f32>,
    /// Latest RSSI (dBFS) per subscriber ISSI, so a specific call's mobile
    /// station can be shown with its own received-signal reading.
    #[serde(skip)]
    pub ms_rssi: HashMap<u32, f32>,
    /// When each `ms_rssi` reading came (ms, `now_ms`).
    #[serde(skip)]
    pub ms_rssi_at: HashMap<u32, u64>,
    /// Serialized [issi, rssi_dbfs] pairs of `ms_rssi` for the dashboard.
    pub ms_rssi_out: Vec<(u32, f32)>,
}

/// A position beacon that was observed but not decodable to coordinates.
#[derive(Debug, Clone, Serialize)]
pub struct UndecodedBeacon {
    pub issi: u32,
    pub at_ms: u64,
    pub count: u32,
    /// Why it could not be plotted (e.g. "binary LIP, no coordinates on
    /// telemetry channel").
    pub reason: String,
}

/// A decoded mobile-station position for the map.
#[derive(Debug, Clone, Serialize)]
pub struct MsPosition {
    pub issi: u32,
    pub lat: f64,
    pub lon: f64,
    pub at_ms: u64,
    /// The raw SDS text the coordinates were parsed from (for the popup).
    pub source_text: String,
}

impl TelemetryBts {
    pub(crate) fn new(id: String, ip: Option<String>) -> Self {
        Self {
            id,
            conn: 0,
            ip,
            version: None,
            build: None,
            connected_at_ms: now_ms(),
            last_event_at_ms: now_ms(),
            health: None,
            backhaul_connected: None,
            registrations: HashSet::new(),
            registration_count: 0,
            registrations_list: Vec::new(),
            recent_regs: VecDeque::new(),
            recent_regs_out: Vec::new(),
            reg_changed: Vec::new(),
            ms_cell: HashMap::new(),
            visitor_home: HashMap::new(),
            ms_cell_out: Vec::new(),
            cells: Vec::new(),
            site_name: None,
            site_location: None,
            site_advertised_ms: 0,
            site_linked: None,
            active_calls: HashMap::new(),
            emergencies: HashSet::new(),
            last_tx_quality: None,
            last_sdr_health: None,
            cell_rf: BTreeMap::new(),
            last_sys_health: None,
            recent_sds: VecDeque::new(),
            recent_sds_out: Vec::new(),
            positions: HashMap::new(),
            positions_out: Vec::new(),
            undecoded_beacons: HashMap::new(),
            undecoded_beacons_out: Vec::new(),
            evm_pct: None,
            rssi_dbfs: None,
            ms_rssi: HashMap::new(),
            ms_rssi_at: HashMap::new(),
            ms_rssi_out: Vec::new(),
        }
    }

    fn push_sds(&mut self, entry: SdsLogEntry) {
        // If the SDS body carries a textual position (APRS/decimal/Maidenhead),
        // record the latest coordinates for the sending subscriber so the map
        // can plot it. Binary LIP beacons (empty text) yield nothing here.
        if let Some(ll) = crate::position::parse_position(&entry.text) {
            self.positions.insert(entry.source_issi, MsPosition {
                issi: entry.source_issi,
                lat: ll.lat,
                lon: ll.lon,
                at_ms: entry.at_ms,
                source_text: entry.text.clone(),
            });
            self.undecoded_beacons.remove(&entry.source_issi);
            self.sync_positions();
            self.sync_undecoded();
        } else if entry.protocol_id == 10 {
            // A LIP position beacon arrived via telemetry, but with no decodable
            // coordinates (binary LIP payloads are stripped to empty text on the
            // telemetry channel; no-fix reports have no position). Track it so the
            // dashboard can show the radio is beaconing-but-not-plottable rather
            // than silent. If the same ISSI is already plotted from the Brew
            // channel, don't overwrite that — just note the beacon.
            let e = self.undecoded_beacons.entry(entry.source_issi).or_insert(UndecodedBeacon {
                issi: entry.source_issi,
                at_ms: entry.at_ms,
                count: 0,
                reason: "binary LIP / no coordinates on telemetry channel".to_string(),
            });
            e.at_ms = entry.at_ms;
            e.count = e.count.saturating_add(1);
            self.sync_undecoded();
        }
        self.recent_sds.push_front(entry);
        while self.recent_sds.len() > 50 {
            self.recent_sds.pop_back();
        }
        self.recent_sds_out = self.recent_sds.iter().cloned().collect();
    }

    /// Recomputes the serialized undecoded-beacon list (newest first).
    fn sync_undecoded(&mut self) {
        let mut list: Vec<UndecodedBeacon> = self.undecoded_beacons.values().cloned().collect();
        list.sort_unstable_by(|a, b| b.at_ms.cmp(&a.at_ms));
        self.undecoded_beacons_out = list;
    }

    /// Recomputes the serialized position list (newest first) after `positions`
    /// changes.
    fn sync_positions(&mut self) {
        let mut list: Vec<MsPosition> = self.positions.values().cloned().collect();
        list.sort_unstable_by(|a, b| b.at_ms.cmp(&a.at_ms));
        self.positions_out = list;
    }

    /// Recomputes the serialized registration view (count + sorted ISSI list)
    /// after the `registrations` set changes.
    fn sync_registrations(&mut self) {
        let regs = &self.registrations;
        self.ms_cell.retain(|issi, _| regs.contains(issi));
        let mut cells: Vec<(u32, u8)> = self.ms_cell.iter().map(|(k, v)| (*k, *v)).collect();
        cells.sort_unstable_by_key(|(k, _)| *k);
        self.ms_cell_out = cells;
        self.registration_count = self.registrations.len();
        let mut list: Vec<u32> = self.registrations.iter().copied().collect();
        list.sort_unstable();
        self.registrations_list = list;
    }

    /// Stores a `CellsSnapshot`. When every cell lists its registered ISSIs,
    /// the station's registration list (and each ISSI's cell) is resynced from
    /// it, repairing whatever registration events were missed -- e.g. radios
    /// that registered before the telemetry connection (re)started.
    fn apply_cells_snapshot(&mut self, cells: Vec<CellInfo>) {
        if cells.iter().all(|c| c.registered_issis.is_some()) {
            self.registrations.clear();
            self.ms_cell.clear();
            for c in &cells {
                for &issi in c.registered_issis.iter().flatten() {
                    self.registrations.insert(issi);
                    if cells.len() > 1 {
                        self.ms_cell.insert(issi, c.id);
                    }
                }
            }
            self.sync_registrations();
        }
        self.cells = cells;
    }

    /// Appends a registration lifecycle event to the rolling log (newest
    /// first, capped at 50 like `recent_sds`).
    fn push_reg(&mut self, issi: u32, kind: &'static str) {
        let issi = self.visitor_home.get(&issi).copied().unwrap_or(issi);
        let (cell, carrier) = self.last_cell(issi);
        self.push_reg_entry(RegLogEntry { id: next_reg_id(), at_ms: now_ms(), issi, kind, roamed_to: None, cell, carrier });
    }

    /// The cell `issi` was last logged on at this station (its newest entry with a cell):
    /// a deregistration, timeout or move away names the cell the radio left.
    fn last_cell(&self, issi: u32) -> (Option<String>, Option<u16>) {
        self.recent_regs.iter().find(|e| e.issi == issi && e.cell.is_some()).map_or((None, None), |e| (e.cell.clone(), e.carrier))
    }

    /// `MsVisitor`: later log entries of `vassi` name `home`, and so does its registration,
    /// which the Basestation reports just before.
    /// `cell`: where the server has the home ISSI (the station reports guests to Brew by
    /// their home ISSI), for a renamed registration that has no cell yet.
    fn note_visitor(&mut self, vassi: u32, home: u32, now_ms: u64, cell: Option<(String, u16)>) {
        if self.visitor_home.len() >= 4096 && !self.visitor_home.contains_key(&vassi) {
            self.visitor_home.clear();
        }
        self.visitor_home.insert(vassi, home);
        let mut changed = false;
        for e in self.recent_regs.iter_mut().filter(|e| e.issi == vassi && now_ms.saturating_sub(e.at_ms) <= VISITOR_NOTE_MS) {
            e.issi = home;
            if e.kind == "register" && e.cell.is_none() {
                if let Some((name, carrier)) = &cell {
                    e.cell = Some(name.clone());
                    e.carrier = Some(*carrier);
                }
            }
            self.reg_changed.push(e.clone());
            changed = true;
        }
        if changed {
            self.recent_regs_out = self.recent_regs.iter().cloned().collect();
        }
    }

    fn push_reg_entry(&mut self, entry: RegLogEntry) {
        self.reg_changed.push(entry.clone());
        self.recent_regs.push_front(entry);
        while self.recent_regs.len() > 50 {
            self.recent_regs.pop_back();
        }
        self.recent_regs_out = self.recent_regs.iter().cloned().collect();
    }
}

/// How far back an `MsVisitor` renames log entries of its (V)ASSI: the registration it
/// follows comes milliseconds before it.
const VISITOR_NOTE_MS: u64 = 10_000;

#[derive(Default)]
pub struct TelemetryState {
    pub stations: HashMap<String, TelemetryBts>,
    /// Basestation each ISSI most recently registered on (telemetry
    /// `MsRegistration`), used by `[roaming]` to skip a kick when the radio
    /// has already come back to the old Basestation.
    pub last_registration: HashMap<u32, String>,
    /// Positions decoded from the Brew SDS channel (LIP binary or text), keyed by
    /// subscriber ISSI. This is the primary source when Basestation cannot be
    /// modified: the raw SDS (incl. LIP payloads) is relayed over the Brew
    /// protocol and decoded here, independent of the lossy telemetry SdsLog.
    pub sds_positions: HashMap<u32, PositionFix>,
    /// SDS entries observed on any Basestation telemetry channel, newest first,
    /// persisted to the history store so this survives restarts (unlike the
    /// per-station `recent_sds`, which resets when a BTS reconnects).
    recent_sds: VecDeque<SdsTelemetryRecord>,
    /// Serialized view of `recent_sds` for the dashboard.
    pub recent_sds_out: Vec<SdsTelemetryRecord>,
    /// Mobile-station registration lifecycle events (register/deregister)
    /// observed on the Brew protocol channel directly, i.e. a `Terminal`-mode
    /// client registering/deregistering an ISSI with this server — distinct
    /// from the per-Basestation telemetry registrations in `stations`. Tagged
    /// with a synthetic "brew" station id (see `RegLogEntry`/`bts` below) so
    /// the dashboard's registration log can show both sources together.
    /// Newest first, capped like the per-station logs; not persisted.
    recent_brew_regs: VecDeque<RegLogEntry>,
    /// Serialized view of `recent_brew_regs` for the dashboard.
    pub recent_brew_regs_out: Vec<RegLogEntry>,
    /// Latest per-ISSI RSSI reported directly on the main Brew protocol
    /// channel (`CLASS_SERVICE` type `0x10`, `{"issi":N,"rssi_dbfs":F}`) --
    /// not part of this server's original protocol coverage, but sent by at
    /// least one real client (nexus-bs). Distinct from `TelemetryBts::ms_rssi`
    /// (which comes from the separate Basestation Telemetry WebSocket): this
    /// is keyed only by ISSI, with no BTS-id concept on the wire, so it isn't
    /// nested under a station the way that one is.
    pub brew_ms_rssi: HashMap<u32, f32>,
    /// The same readings per (ISSI, Brew connection as text), with the time
    /// they came (ms), so a radio is only shown with the reading of the station
    /// it is registered on now, even when the station it left still reports it.
    pub brew_ms_rssi_from: HashMap<(u32, String), (f32, u64)>,
    /// The readings of `brew_ms_rssi_from` that also came in dBm; a reading
    /// without takes the entry away again.
    pub brew_ms_dbm_from: HashMap<(u32, String), crate::rx_level::Dbm>,
    /// Each radio's groups as its station last reported them
    /// (`MsGroupCatalogSnapshot`), keyed by ISSI.
    pub ms_groups: HashMap<u32, Vec<MsGroupInfo>>,
    /// The last DGNA answer per ISSI (`DgnaStatus`) and when it came (ms).
    pub dgna_status: HashMap<u32, (DgnaStatusInfo, u64)>,
    store: Option<Arc<crate::store::Store>>,
    /// Registration log of every station and the Brew channel, kept for
    /// `[storage] keep_days` in its own file (see `RegHistory`).
    pub regs: RegHistory,
}

impl TelemetryState {
    /// Whether any Basestation currently reports an emergency alarm for `issi`
    /// (set by `EmergencyAlarm`, cleared by `EmergencyCancel` or an operator).
    /// FlowStation forwards a radio's group call to Brew at priority 0, so the
    /// alarm is how the server learns the call is an emergency.
    pub fn is_emergency(&self, issi: u32) -> bool {
        self.stations.values().any(|s| s.emergencies.contains(&issi))
    }

    #[cfg(test)]
    pub fn add_test_station(&mut self, id: &str, location: Option<(f64, f64)>, name: &str) {
        let mut bts = TelemetryBts::new(id.to_string(), None);
        bts.site_location = location;
        bts.site_name = Some(name.to_string());
        self.stations.insert(id.to_string(), bts);
    }

    /// Creates a `TelemetryState` backed by an append-only store, replaying
    /// persisted SDS telemetry history from disk.
    pub fn with_store(store: Arc<crate::store::Store>) -> Self {
        let mut recent_sds: VecDeque<SdsTelemetryRecord> = VecDeque::new();
        if let Ok(records) = crate::store::Store::replay(store.path()) {
            for rec in records {
                if let crate::store::StoredRecord::SdsTelemetry(r) = rec {
                    recent_sds.push_front(r);
                    while recent_sds.len() > 200 { recent_sds.pop_back(); }
                }
            }
        }
        let recent_sds_out = recent_sds.iter().cloned().collect();
        Self { recent_sds, recent_sds_out, store: Some(store), ..Self::default() }
    }

    fn persist(&self, rec: &crate::store::StoredRecord) {
        if let Some(store) = &self.store {
            if let Err(e) = store.append(rec) {
                tracing::error!(error = %e, "failed to persist telemetry history record");
            }
        }
    }

    /// Drops telemetry SDS log entries older than `keep_days` (0 = none), or
    /// all of them with `clear` (dashboard: Clear all SDS).
    pub fn prune_sds_history(&mut self, keep_days: u32, clear: bool) {
        if clear {
            self.recent_sds.clear();
        } else if keep_days > 0 {
            let cut = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default().as_millis() as u64
                - keep_days as u64 * 86_400_000;
            self.recent_sds.retain(|r| r.at_ms >= cut);
        }
        self.recent_sds_out = self.recent_sds.iter().cloned().collect();
    }

    /// Adds an SDS telemetry record replicated from the HA peer (already in
    /// the store) to the dashboard's recent list.
    pub fn ingest_replicated(&mut self, rec: SdsTelemetryRecord) {
        self.recent_sds.push_front(rec);
        while self.recent_sds.len() > 200 { self.recent_sds.pop_back(); }
        self.recent_sds_out = self.recent_sds.iter().cloned().collect();
    }

    /// Records an SDS telemetry entry for `bts` in the durable, cross-restart
    /// log (independent of the ephemeral per-station `recent_sds`).
    fn record_sds_telemetry(&mut self, bts: &str, entry: &SdsLogEntry) {
        let rec = SdsTelemetryRecord::from_entry(bts, entry);
        self.persist(&crate::store::StoredRecord::SdsTelemetry(rec.clone()));
        self.recent_sds.push_front(rec);
        while self.recent_sds.len() > 200 { self.recent_sds.pop_back(); }
        self.recent_sds_out = self.recent_sds.iter().cloned().collect();
    }

    pub fn snapshot(&self) -> Vec<TelemetryBts> {
        self.stations.values().cloned().collect()
    }

    /// Forgets every radio's last position (Settings -> Map, *Clear map*).
    pub fn clear_positions(&mut self) {
        self.sds_positions.clear();
        for s in self.stations.values_mut() {
            s.positions.clear();
            s.sync_positions();
        }
    }

    /// Flat list of the latest decoded MS positions across all stations, each
    /// tagged with the station that reported it, newest first. Only subscribers
    /// that beacon a *textual* position appear (see the `position` module).
    pub fn positions(&self) -> Vec<PositionFix> {
        // Merge Brew-channel SDS positions (primary) with any per-station
        // textual positions. On ISSI collision the newer fix wins.
        let mut by_issi: HashMap<u32, PositionFix> = self.sds_positions.clone();
        for s in self.stations.values() {
            for p in s.positions.values() {
                let fix = PositionFix {
                    issi: p.issi, lat: p.lat, lon: p.lon, at_ms: p.at_ms,
                    bts: s.id.clone(), source_text: p.source_text.clone(), emergency: false,
                };
                by_issi.entry(p.issi)
                    .and_modify(|e| if fix.at_ms >= e.at_ms { *e = fix.clone(); })
                    .or_insert(fix);
            }
        }
        let mut out: Vec<PositionFix> = by_issi.into_values().collect();
        out.sort_unstable_by(|a, b| b.at_ms.cmp(&a.at_ms));
        out
    }

    /// Records a position decoded from the Brew SDS channel for `issi`.
    pub fn record_sds_position(&mut self, issi: u32, lat: f64, lon: f64, at_ms: u64, source_text: String) {
        // 0/0 is "no fix": keep any earlier real position and plot nothing new.
        if lat == 0.0 && lon == 0.0 {
            return;
        }
        self.sds_positions.insert(issi, PositionFix {
            issi, lat, lon, at_ms, bts: "brew-sds".to_string(), source_text, emergency: false,
        });
        // This ISSI now has a real fix, so clear any "beaconing but not
        // plottable" markers for it across all stations.
        for s in self.stations.values_mut() {
            if s.undecoded_beacons.remove(&issi).is_some() {
                s.sync_undecoded();
            }
        }
    }

    /// Records a mobile-station registration lifecycle event seen directly on
    /// the Brew protocol channel (a `Terminal`-mode client registering or
    /// deregistering an ISSI with this server), so it appears in the same
    /// registration log as Basestation telemetry registrations. `kind` is
    /// "register" or "deregister".
    pub fn record_brew_registration(&mut self, issi: u32, kind: &'static str) {
        let entry = RegLogEntry { id: next_reg_id(), at_ms: now_ms(), issi, kind, roamed_to: None, cell: None, carrier: None };
        self.regs.upsert(RegHistRow::new("brew", &entry));
        self.recent_brew_regs.push_front(entry);
        while self.recent_brew_regs.len() > 50 {
            self.recent_brew_regs.pop_back();
        }
        self.recent_brew_regs_out = self.recent_brew_regs.iter().cloned().collect();
    }

    /// Records an RSSI report for `issi` seen directly on the main Brew
    /// protocol channel (see `brew_ms_rssi`'s doc comment).
    #[cfg(test)]
    pub fn record_brew_rssi(&mut self, issi: u32, rssi_dbfs: f32, from: String) { self.record_brew_level(issi, rssi_dbfs, None, from) }

    /// [`Self::record_brew_rssi`] with the level in dBm when the station reported it.
    pub fn record_brew_level(&mut self, issi: u32, rssi_dbfs: f32, dbm: Option<crate::rx_level::Dbm>, from: String) {
        self.brew_ms_rssi.insert(issi, rssi_dbfs);
        let now = now_ms();
        match dbm {
            Some(d) => { self.brew_ms_dbm_from.insert((issi, from.clone()), d); }
            None => { self.brew_ms_dbm_from.remove(&(issi, from.clone())); }
        }
        self.brew_ms_rssi_from.insert((issi, from), (rssi_dbfs, now));
        // Connections come and go (a new id each time): forget readings older than an hour.
        if self.brew_ms_rssi_from.len() > 4096 {
            self.brew_ms_rssi_from.retain(|_, (_, at)| now.saturating_sub(*at) < 3_600_000);
            let kept = &self.brew_ms_rssi_from;
            self.brew_ms_dbm_from.retain(|k, _| kept.contains_key(k));
        }
    }

    /// How much older a Brew reading in dBm may be than a telemetry reading in dBFS only and still
    /// be the one shown (the station sends both every 2 s).
    pub const DBM_KEPT_MS: u64 = 10_000;

    /// The newest RSSI of `issi` reported by the station it is registered on
    /// now: on its Brew connection `client` (`SERVICE_RSSI`), or by a
    /// telemetry login in `logins` (`MsRssi`). Readings of a station the radio
    /// left are never returned.
    pub fn ms_rssi_reading(&self, issi: u32, client: &str, logins: &[&str]) -> Option<RssiReading> {
        let key = (issi, client.to_string());
        let dbm = self.brew_ms_dbm_from.get(&key).copied();
        let brew = self.brew_ms_rssi_from.get(&key)
            .map(|(dbfs, at)| RssiReading { dbfs: *dbfs, at_ms: *at, via: "brew", dbm, dbm_text: dbm.map(|d| d.text()) });
        let tele = logins.iter().filter_map(|l| self.stations.get(*l)).filter_map(|b| {
            Some(RssiReading { dbfs: *b.ms_rssi.get(&issi)?, at_ms: *b.ms_rssi_at.get(&issi)?, via: "telemetry", dbm: None, dbm_text: None })
        });
        let newest = brew.clone().into_iter().chain(tele).max_by_key(|r| r.at_ms);
        // A station with Brew and a telemetry login reports every radio on both, but only the Brew
        // report carries the level in dBm. A telemetry report a moment younger must not turn it
        // back into dBFS: the Brew reading wins while it is no more than `DBM_KEPT_MS` older.
        match (brew, newest) {
            (Some(b), Some(n)) if b.dbm.is_some() && n.dbm.is_none() && n.at_ms.saturating_sub(b.at_ms) <= Self::DBM_KEPT_MS => Some(b),
            (_, n) => n,
        }
    }

    /// `issi` just registered on `new_bts`: drops it from every other
    /// Basestation that still lists it, logs it there as "roamed", and returns
    /// those stations' ids so the caller can kick it on them.
    pub fn take_roamed(&mut self, issi: u32, new_bts: &str) -> Vec<String> {
        let mut old = Vec::new();
        for (id, bts) in self.stations.iter_mut() {
            if id == new_bts || !bts.registrations.remove(&issi) { continue; }
            bts.ms_cell.remove(&issi);
            bts.sync_registrations();
            let (cell, carrier) = bts.last_cell(issi);
            bts.push_reg_entry(RegLogEntry { id: next_reg_id(), at_ms: now_ms(), issi, kind: "roamed", roamed_to: Some(new_bts.to_string()), cell, carrier });
            old.push(id.clone());
        }
        self.flush_regs();
        old.sort_unstable();
        old
    }

    /// Flat, newest-first list of registration lifecycle events across every
    /// Basestation's telemetry channel *and* the Brew protocol channel
    /// directly (tagged with the synthetic station id "brew"), for the
    /// `/registrations` dashboard page. Capped to the most recent 100 entries.
    /// A Basestation reported `issi` on cell `name` (`carrier`) over Brew at
    /// `now_ms`: the radio's newest registration in the log, if it is that
    /// recent and has no cell yet, gets it. Telemetry and Brew are separate
    /// connections, so the report can come before or after the telemetry
    /// registration; `MsRegistration` covers the other order with
    /// `carriers::recent_cell`.
    pub fn tag_cell(&mut self, issi: u32, name: &str, carrier: u16, now_ms: u64) {
        // A guest's registration may still carry its (V)ASSI until `MsVisitor` renames it.
        let newest = self.stations.values_mut()
            .filter_map(|b| {
                let i = b.recent_regs.iter().position(|e| e.issi == issi || b.visitor_home.get(&e.issi) == Some(&issi))?;
                Some((b.recent_regs[i].at_ms, b, i))
            })
            .max_by_key(|(at, _, _)| *at);
        let Some((at, bts, i)) = newest else { return };
        let entry = &mut bts.recent_regs[i];
        if entry.kind != "register" || entry.cell.is_some() || now_ms.saturating_sub(at) > crate::carriers::CELL_MATCH_MS { return; }
        entry.cell = Some(name.to_string());
        entry.carrier = Some(carrier);
        let changed = entry.clone();
        bts.reg_changed.push(changed);
        bts.recent_regs_out = bts.recent_regs.iter().cloned().collect();
        self.flush_regs();
    }

    /// Moves the entries the stations added or changed into the stored history.
    pub fn flush_regs(&mut self) {
        let mut rows = Vec::new();
        for (id, b) in self.stations.iter_mut() {
            rows.extend(b.reg_changed.drain(..).map(|e| RegHistRow::new(id, &e)));
        }
        for r in rows { self.regs.upsert(r); }
    }

    pub fn registration_log(&self) -> Vec<RegLogRow> {
        // The stored history, with what the stations have not handed over yet on top.
        let mut pending: HashMap<u64, RegLogRow> = HashMap::new();
        for (id, b) in &self.stations {
            for e in &b.reg_changed { pending.insert(e.id, RegLogRow { bts: id.clone(), entry: e.clone() }); }
        }
        let mut out: Vec<RegLogRow> = self.regs.rows.iter().take(REG_LOG_SERVED)
            .map(|r| pending.remove(&r.id).unwrap_or_else(|| r.row()))
            .collect();
        out.extend(pending.into_values());
        out.sort_unstable_by(|a, b| b.entry.at_ms.cmp(&a.entry.at_ms));
        out.truncate(REG_LOG_SERVED);
        out
    }
}

/// One row of the combined registration log served to the dashboard: a
/// registration lifecycle event tagged with the station that reported it
/// ("brew" for events seen directly on the Brew protocol channel, rather than
/// via a Basestation's telemetry channel).
#[derive(Debug, Clone, Serialize)]
pub struct RegLogRow {
    pub bts: String,
    #[serde(flatten)]
    pub entry: RegLogEntry,
}

/// At most this many registration log rows go to the dashboard.
pub const REG_LOG_SERVED: usize = 2000;
/// At most this many registration log entries are kept (besides `keep_days`).
const REG_HISTORY_MAX: usize = 50_000;

fn next_reg_id() -> u64 {
    use std::sync::atomic::{AtomicU64, Ordering};
    static SEQ: AtomicU64 = AtomicU64::new(0);
    now_ms() * 1000 + SEQ.fetch_add(1, Ordering::Relaxed) % 1000
}

/// One registration log entry as stored (`<storage path>.registrations`, one
/// JSON object per line; a later line with the same `id` replaces it).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RegHistRow {
    pub id: u64,
    pub bts: String,
    pub at_ms: u64,
    pub issi: u32,
    pub kind: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub roamed_to: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cell: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub carrier: Option<u16>,
}

impl RegHistRow {
    fn new(bts: &str, e: &RegLogEntry) -> Self {
        Self { id: e.id, bts: bts.to_string(), at_ms: e.at_ms, issi: e.issi, kind: e.kind.to_string(), roamed_to: e.roamed_to.clone(), cell: e.cell.clone(), carrier: e.carrier }
    }
    fn row(&self) -> RegLogRow {
        let kind = match self.kind.as_str() { "deregister" => "deregister", "timeout" => "timeout", "roamed" => "roamed", _ => "register" };
        RegLogRow { bts: self.bts.clone(), entry: RegLogEntry { id: self.id, at_ms: self.at_ms, issi: self.issi, kind, roamed_to: self.roamed_to.clone(), cell: self.cell.clone(), carrier: self.carrier } }
    }
}

/// The registration log of the Radios page across restarts: newest first in
/// memory, appended to its own file (not the history store, so an older
/// server reading that store is not affected). Trimmed to `[storage]
/// keep_days` with the hourly retention, emptied by an admin's Clear.
#[derive(Debug, Default)]
pub struct RegHistory {
    path: Option<std::path::PathBuf>,
    rows: VecDeque<RegHistRow>,
}

impl RegHistory {
    pub fn path_for(storage: &std::path::Path) -> std::path::PathBuf {
        let mut p = storage.as_os_str().to_owned();
        p.push(".registrations");
        p.into()
    }

    pub fn open(path: std::path::PathBuf) -> Self {
        let mut h = Self { path: None, rows: VecDeque::new() };
        if let Ok(text) = std::fs::read_to_string(&path) {
            for line in text.lines() {
                if let Ok(r) = serde_json::from_str::<RegHistRow>(line) { h.put(r); }
            }
        }
        info!(path = %path.display(), entries = h.rows.len(), "registration log loaded");
        h.path = Some(path);
        h
    }

    fn put(&mut self, r: RegHistRow) {
        // A change comes seconds after the entry: look among the newest only.
        if let Some(x) = self.rows.iter_mut().take(1000).find(|x| x.id == r.id) {
            *x = r;
            return;
        }
        let at = self.rows.iter().position(|x| x.at_ms <= r.at_ms).unwrap_or(self.rows.len());
        self.rows.insert(at, r);
        self.rows.truncate(REG_HISTORY_MAX);
    }

    pub fn upsert(&mut self, r: RegHistRow) {
        if let Some(p) = &self.path {
            use std::io::Write;
            let line = serde_json::to_string(&r).unwrap_or_default();
            let res = std::fs::OpenOptions::new().create(true).append(true).open(p).and_then(|mut f| writeln!(f, "{line}"));
            if let Err(e) = res { warn!(error = %e, "cannot write the registration log"); }
        }
        self.put(r);
    }

    /// Drops entries older than `keep_days` (0 = no age limit), or all of them
    /// with `clear`, and rewrites the file.
    pub fn prune(&mut self, keep_days: u32, clear: bool, now_ms: u64) -> usize {
        let before = self.rows.len();
        if clear {
            self.rows.clear();
        } else if keep_days > 0 {
            let cut = now_ms.saturating_sub(keep_days as u64 * 86_400_000);
            self.rows.retain(|r| r.at_ms >= cut);
        }
        if let Some(p) = &self.path {
            let mut text = String::new();
            for r in self.rows.iter().rev() {
                text.push_str(&serde_json::to_string(r).unwrap_or_default());
                text.push('\n');
            }
            let tmp = p.with_extension("registrations.tmp");
            if let Err(e) = std::fs::write(&tmp, text).and_then(|_| std::fs::rename(&tmp, p)) {
                warn!(error = %e, "cannot rewrite the registration log");
            }
        }
        before - self.rows.len()
    }
}

/// A position fix as served to the map, including which station reported it.
#[derive(Debug, Clone, Serialize)]
pub struct PositionFix {
    pub issi: u32,
    pub lat: f64,
    pub lon: f64,
    pub at_ms: u64,
    pub bts: String,
    pub source_text: String,
    /// The radio has an active emergency (alarm or emergency call): the map draws it red.
    /// Set when served (`dashboard::positions_snapshot`), false here.
    pub emergency: bool,
}

pub async fn run(state: Arc<AppState>) -> anyhow::Result<()> {
    if !state.config.telemetry.enabled {
        return Ok(());
    }
    let cfg = fsnet::ListenerConfig {
        name: "telemetry",
        listen: state.service_bind(state.config.telemetry.listen),
        subprotocol: "bluestation-telemetry-v2",
        users: state.logins.telemetry.clone(),
        tls: state.config.telemetry.tls.clone(),
        trusted_proxy_ips: state.config.proxy.trusted_ips.clone(),
        extensions: None,
    };
    fsnet::serve(cfg, move |socket, identity, peer| {
        let state = state.clone();
        async move { session(state, socket, identity, peer).await }
    })
    .await
}

async fn session(state: Arc<AppState>, socket: WebSocket, identity: Option<String>, peer: Option<std::net::IpAddr>) {
    let id = identity.unwrap_or_else(|| format!("telemetry-{}", uuid::Uuid::new_v4().simple()));
    let ip = peer.map(|p| p.to_string());
    let conn = attach(&state, &id, ip.clone()).await;
    info!(bts = %id, ip = ip.as_deref().unwrap_or("unknown"), "Basestation telemetry connected");

    let (_tx, mut ws_rx) = socket.split();
    while let Some(item) = ws_rx.next().await {
        match item {
            Ok(Message::Binary(data)) => handle_event(&state, &id, &data).await,
            Ok(Message::Text(_)) => warn!(bts = %id, "unexpected text frame on telemetry channel, ignoring"),
            Ok(Message::Ping(_)) | Ok(Message::Pong(_)) => {}
            Ok(Message::Close(_)) => break,
            Err(e) => { warn!(bts = %id, error = %e, "telemetry WebSocket receive error"); break; }
        }
    }

    if detach(&state, &id, conn).await {
        info!(bts = %id, "Basestation telemetry disconnected");
    } else {
        info!(bts = %id, "old Basestation telemetry connection ended, the station is connected again already");
    }
}

/// A new telemetry connection of station `id`: a fresh picture, replacing the
/// one of an older connection. Returns the connection's number for `detach`.
async fn attach(state: &Arc<AppState>, id: &str, ip: Option<String>) -> u64 {
    use std::sync::atomic::{AtomicU64, Ordering};
    static CONN: AtomicU64 = AtomicU64::new(1);
    let conn = CONN.fetch_add(1, Ordering::Relaxed);
    let mut bts = TelemetryBts::new(id.to_string(), ip);
    bts.conn = conn;
    state.telemetry.write().await.stations.insert(id.to_string(), bts);
    conn
}

/// Telemetry connection `conn` of station `id` ended. The station's picture
/// goes only when it still belongs to this connection: after a heartbeat
/// timeout the station is back within seconds, while the server sees the old
/// connection end much later, and that must not take the new one's picture
/// (the server would then ignore the station's telemetry until its next
/// reconnect). Returns whether the station is gone.
async fn detach(state: &Arc<AppState>, id: &str, conn: u64) -> bool {
    let removed = {
        let mut t = state.telemetry.write().await;
        if t.stations.get(id).is_some_and(|b| b.conn == conn) { t.stations.remove(id) } else { return false }
    };
    if removed.is_some_and(|b| b.site_location.is_some()) {
        crate::fedroute::advertise_bts(state, id, "", 0.0, 0.0, false).await;
    }
    state.monitor.emit("telemetry_disconnected", serde_json::json!({"id": id}));
    true
}

async fn handle_event(state: &Arc<AppState>, id: &str, data: &[u8]) {
    let event: TelemetryEvent = match serde_json::from_slice(data) {
        Ok(e) => e,
        // A newer Basestation may send event types this server does not know
        // yet; skip those quietly instead of warning on every message.
        Err(e) if e.to_string().starts_with("unknown variant") => {
            debug!(bts = %id, error = %e, "skipping unknown telemetry event");
            return;
        }
        Err(e) => {
            warn!(bts = %id, error = %e, bytes = data.len(), "dropping malformed telemetry event");
            return;
        }
    };
    debug!(bts = %id, ?event, "telemetry event");

    // The cell the radio's station reported over Brew just now, for the
    // registration log (read before the telemetry lock is taken).
    let reported_cell = match event {
        TelemetryEvent::MsRegistration { issi } => crate::carriers::recent_cell(&*state.inner.read().await, issi, now_ms()),
        TelemetryEvent::MsVisitor { home_issi, .. } => crate::carriers::recent_cell(&*state.inner.read().await, home_issi, now_ms()),
        _ => None,
    };

    let mut t = state.telemetry.write().await;
    if !t.stations.contains_key(id) { return; }
    // A radio's groups and the answer to a DGNA, kept per ISSI for the
    // dashboard's Routing page (whichever station reported them last).
    match &event {
        TelemetryEvent::MsGroupCatalogSnapshot { issi, groups } => { t.ms_groups.insert(*issi, groups.clone()); }
        TelemetryEvent::DgnaStatus(status) => { t.dgna_status.insert(status.issi, (status.clone(), now_ms())); }
        _ => {}
    }
    let Some(bts) = t.stations.get_mut(id) else { return };
    bts.last_event_at_ms = now_ms();

    // Only state-changing events wake the live dashboard socket; high-rate
    // instrumentation (TxQuality ~1/s, SdrHealth ~5s, SysHealth ~2s, TxVisual
    // ~5/s) is still recorded below but picked up by the existing 2s poll.
    let notify = !matches!(event, TelemetryEvent::TxVisual(_) | TelemetryEvent::TxQuality(_)
        | TelemetryEvent::SdrHealth(_) | TelemetryEvent::SysHealth(_)
        | TelemetryEvent::MsRssi { .. } | TelemetryEvent::TsVoiceActivity { .. }
        | TelemetryEvent::CellsSnapshot { .. } | TelemetryEvent::CellRf { .. });

    let mut sds_entry: Option<SdsLogEntry> = None;
    let mut ms_rssi: Option<(u32, f32)> = None;
    // Set when a (changed or due) station position must go out to federation peers.
    let mut advertise: Option<(String, f64, f64)> = None;
    // Set when an emergency alarm just came up for an ISSI.
    let mut alarm_raised: Option<u32> = None;
    // Set when an MS just registered here (for `[roaming]`).
    let mut registered: Option<u32> = None;
    match event {
        TelemetryEvent::SiteLocation { name, lat, lon } => {
            if crate::fedroute::valid_position(lat, lon) {
                let name = name.unwrap_or_default();
                let now = now_ms();
                let changed = bts.site_location != Some((lat, lon)) || bts.site_name.as_deref() != Some(name.as_str());
                if changed || now.saturating_sub(bts.site_advertised_ms) >= crate::fedroute::BTS_REFRESH_MS {
                    bts.site_advertised_ms = now;
                    advertise = Some((name.clone(), lat, lon));
                }
                bts.site_name = Some(name);
                bts.site_location = Some((lat, lon));
            }
        }
        TelemetryEvent::MsRegistration { issi } => {
            bts.registrations.insert(issi); bts.sync_registrations();
            let (cell, carrier) = reported_cell.map_or((None, None), |(name, carrier)| (Some(name), Some(carrier)));
            bts.push_reg_entry(RegLogEntry { id: next_reg_id(), at_ms: now_ms(), issi, kind: "register", roamed_to: None, cell, carrier });
            registered = Some(issi);
        }
        TelemetryEvent::MsDeregistration { issi } => {
            let was_registered = bts.registrations.remove(&issi);
            bts.sync_registrations();
            // Already logged as "roamed" when it moved away and got kicked
            // here (`[roaming]`): the Basestation confirming that is not a
            // second deregistration.
            if was_registered || !state.config.roaming.kick_old_issi {
                bts.push_reg(issi, "deregister");
            }
        }
        TelemetryEvent::MsCell { issi, cell } => {
            if bts.registrations.contains(&issi) {
                bts.ms_cell.insert(issi, cell); bts.sync_registrations();
            }
        }
        TelemetryEvent::CellsSnapshot { site_linked, cells } => {
            bts.site_linked = Some(site_linked);
            bts.apply_cells_snapshot(cells);
        }
        TelemetryEvent::MsTimeoutDrop { issi } => {
            bts.registrations.remove(&issi); bts.sync_registrations();
            bts.push_reg(issi, "timeout");
        }
        TelemetryEvent::MsVisitor { issi, home_issi, .. } => bts.note_visitor(issi, home_issi, now_ms(), reported_cell.clone()),
        TelemetryEvent::GroupCallStarted { call_id, gssi, caller_issi, carrier_num, ts, priority } => {
            bts.active_calls.insert(call_id, TelemetryCall {
                call_id, is_group: true, gssi_or_called: gssi, source_issi: caller_issi,
                carrier_num, ts, priority, started_at_ms: now_ms(),
            });
        }
        TelemetryEvent::GroupCallEnded { call_id, .. } => { bts.active_calls.remove(&call_id); }
        TelemetryEvent::IndividualCallStarted { call_id, calling_issi, called_issi, carrier_num, ts, priority, .. } => {
            bts.active_calls.insert(call_id, TelemetryCall {
                call_id, is_group: false, gssi_or_called: called_issi, source_issi: calling_issi,
                carrier_num, ts, priority, started_at_ms: now_ms(),
            });
        }
        TelemetryEvent::IndividualCallEnded { call_id } => { bts.active_calls.remove(&call_id); }
        TelemetryEvent::SdsLog { direction, source_issi, dest_issi, is_group, protocol_id, text } => {
            info!(bts = %id, channel = "telemetry", source_issi, dest_issi, is_group, protocol_id,
                lip = (protocol_id == 10), has_text = !text.trim().is_empty(),
                "SDS ({direction})");
            let entry = SdsLogEntry { at_ms: now_ms(), direction, source_issi, dest_issi, is_group, protocol_id, text };
            bts.push_sds(entry.clone());
            sds_entry = Some(entry);
        }
        TelemetryEvent::TxQuality(q) => { bts.evm_pct = Some(q.evm_pct); bts.last_tx_quality = Some(q); }
        TelemetryEvent::SdrHealth(h) => bts.last_sdr_health = Some(h),
        TelemetryEvent::CellRf { cell, event } => {
            let rf = bts.cell_rf.entry(cell).or_default();
            match event {
                CellRfEvent::TxQuality(q) => rf.tx_quality = Some(q),
                CellRfEvent::SdrHealth(h) => rf.sdr_health = Some(h),
                CellRfEvent::TxVisual(_) => {}
            }
        }
        TelemetryEvent::SysHealth(h) => bts.last_sys_health = Some(h),
        TelemetryEvent::HealthSnapshot(h) => bts.health = Some(h),
        TelemetryEvent::EmergencyAlarm { source_issi, .. } => {
            if bts.emergencies.insert(source_issi) { alarm_raised = Some(source_issi); }
        }
        TelemetryEvent::EmergencyCancel { source_issi } => { bts.emergencies.remove(&source_issi); }
        TelemetryEvent::BrewConnected { connected, .. } => bts.backhaul_connected = Some(connected),
        TelemetryEvent::StationVersion { version, build, .. } => {
            info!(bts = %id, %version, %build, "Basestation version");
            bts.version = Some(version);
            bts.build = Some(build);
        }
        TelemetryEvent::MsRssi { issi, rssi_dbfs } => {
            ms_rssi = Some((issi, rssi_dbfs));
            bts.rssi_dbfs = Some(rssi_dbfs);
            bts.ms_rssi.insert(issi, rssi_dbfs);
            bts.ms_rssi_at.insert(issi, now_ms());
            let mut v: Vec<(u32, f32)> = bts.ms_rssi.iter().map(|(k, val)| (*k, *val)).collect();
            v.sort_unstable_by_key(|(k, _)| *k);
            bts.ms_rssi_out = v;
        }
        _ => {}
    }
    let mut ms_advert: Option<(u32, f64, f64, u64)> = None;
    if let Some(entry) = sds_entry {
        t.record_sds_telemetry(id, &entry);
        // A textual position just decoded for this subscriber, to relay to peers.
        ms_advert = t.stations.get(id)
            .and_then(|b| b.positions.get(&entry.source_issi))
            .filter(|p| p.at_ms == entry.at_ms)
            .map(|p| (p.issi, p.lat, p.lon, p.at_ms));
    }
    t.flush_regs();
    // `[roaming] kick_old_issi`: the radio left whatever other Basestation
    // still lists it (radios never deregister from the cell they leave).
    if let Some(issi) = registered {
        t.last_registration.insert(issi, id.to_string());
    }
    let roamed: Vec<(u32, String)> = match registered {
        Some(issi) if state.config.roaming.kick_old_issi => {
            t.take_roamed(issi, id).into_iter().map(|old| (issi, old)).collect()
        }
        _ => Vec::new(),
    };
    drop(t);
    if let Some((issi, rssi_dbfs)) = ms_rssi {
        state.monitor.note_rssi(issi, rssi_dbfs).await;
    }
    // `[allowlist] kick_unknown`: a radio that is not admitted to the network
    // has still registered on the cell (the Basestation's own checks are
    // local); it is already silent here, so this only clears it off the cell.
    if let Some(issi) = registered.filter(|&issi| state.config.allowlist.kick_unknown && state.allowlist_refuses(issi)) {
        warn!(issi, bts = %id, "registration of an ISSI not on the allowlist: kicking it off the Basestation");
        let state = state.clone();
        let bts = id.to_string();
        tokio::spawn(async move {
            let delay = state.config.allowlist.kick_delay_ms;
            if delay > 0 {
                tokio::time::sleep(std::time::Duration::from_millis(delay)).await;
            }
            // Added to the list in the meantime: leave it alone.
            if !state.allowlist_refuses(issi) {
                return;
            }
            match crate::control::send_command(&state, &bts, crate::control::ControlCommand::KickMs { issi }).await {
                Ok(Some(crate::control::ControlResponse::KickMsResponse { success: false, .. })) =>
                    warn!(issi, bts = %bts, "allowlist: Basestation refused the kick"),
                Ok(_) => {}
                Err(e) => warn!(issi, bts = %bts, error = ?e, "allowlist: could not kick the radio"),
            }
        });
    }
    for (issi, old) in roamed {
        info!(issi, from = %old, to = %id, "subscriber roamed to other BS, kicking old registration");
        let state = state.clone();
        tokio::spawn(async move {
            let delay = state.config.roaming.kick_delay_ms;
            if delay > 0 {
                tokio::time::sleep(std::time::Duration::from_millis(delay)).await;
            }
            // Handed over (announced cell change, see `handover`): the new
            // registration came with the handover, and the old Basestation
            // lets the radio go by itself. A kick could only hit it there if
            // the handover fails and the radio stays.
            let guard = crate::handover::kick_guard(&state.config);
            if state.inner.read().await.handovers.recently_handed_over(issi, std::time::Instant::now(), guard) {
                info!(issi, bts = %old, "roaming: radio was handed over, kick skipped");
                return;
            }
            // Roamed back in the meantime: the old Basestation now holds the
            // radio's current registration, which must not be kicked.
            if state.telemetry.read().await.last_registration.get(&issi).is_some_and(|bts| *bts == old) {
                info!(issi, bts = %old, "roaming: radio came back to the old BS, kick skipped");
                return;
            }
            match crate::control::send_command(&state, &old, crate::control::ControlCommand::KickMs { issi }).await {
                Ok(Some(crate::control::ControlResponse::KickMsResponse { success: false, .. })) =>
                    warn!(issi, bts = %old, "roaming: old Basestation refused the kick"),
                Ok(_) => {}
                Err(e) => warn!(issi, bts = %old, error = ?e, "roaming: could not kick old registration"),
            }
        });
    }
    if let Some(issi) = alarm_raised {
        // A call this ISSI already has running becomes an emergency call too.
        crate::router::emergency_raised(state, issi).await;
    }
    if let Some((issi, lat, lon, at_ms)) = ms_advert {
        // The map's track: a LIP the station decoded itself and only reports
        // here (it never crosses the Brew channel when it stays local).
        crate::map_track::record_local(state, issi, lat, lon, at_ms).await;
        crate::fedroute::advertise_ms(state, issi, lat, lon, at_ms, id).await;
    }
    if let Some((name, lat, lon)) = advertise {
        crate::fedroute::advertise_bts(state, id, &name, lat, lon, true).await;
    }
    if notify {
        state.monitor.emit("telemetry", serde_json::json!({"id": id}));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sds(source_issi: u32, protocol_id: u8, text: &str, at_ms: u64) -> SdsLogEntry {
        SdsLogEntry {
            at_ms,
            direction: "rx".to_string(),
            source_issi,
            dest_issi: 0,
            is_group: false,
            protocol_id,
            text: text.to_string(),
        }
    }

    #[test]
    fn textual_position_beacon_is_stored() {
        let mut bts = TelemetryBts::new("bts-1".to_string(), None);
        bts.push_sds(sds(1001, 3, "44.4353, 26.1092", 100));
        assert_eq!(bts.positions.len(), 1);
        let p = &bts.positions[&1001];
        assert!((p.lat - 44.4353).abs() < 0.01 && (p.lon - 26.1092).abs() < 0.01);
        assert_eq!(bts.positions_out.len(), 1);
    }

    #[test]
    fn empty_lip_beacon_stores_no_position() {
        let mut bts = TelemetryBts::new("bts-1".to_string(), None);
        // PID 10 with empty text (the binary-LIP case) yields no coordinates.
        bts.push_sds(sds(1001, 10, "", 100));
        assert!(bts.positions.is_empty());
        assert!(bts.positions_out.is_empty());
    }

    #[test]
    fn latest_position_replaces_older_for_same_issi() {
        let mut bts = TelemetryBts::new("bts-1".to_string(), None);
        bts.push_sds(sds(1001, 3, "44.00, 26.00", 100));
        bts.push_sds(sds(1001, 3, "45.00, 27.00", 200));
        assert_eq!(bts.positions.len(), 1);
        let p = &bts.positions[&1001];
        assert!((p.lat - 45.0).abs() < 0.01, "should keep newest");
        assert_eq!(p.at_ms, 200);
    }

    #[test]
    fn positions_across_stations_are_aggregated_and_tagged() {
        let mut state = TelemetryState::default();
        let mut a = TelemetryBts::new("BTS-A".to_string(), None);
        a.push_sds(sds(1, 3, "44.0, 26.0", 100));
        let mut b = TelemetryBts::new("BTS-B".to_string(), None);
        b.push_sds(sds(2, 3, "45.0, 27.0", 200));
        state.stations.insert("BTS-A".to_string(), a);
        state.stations.insert("BTS-B".to_string(), b);
        let fixes = state.positions();
        assert_eq!(fixes.len(), 2);
        // newest first
        assert_eq!(fixes[0].issi, 2);
        assert_eq!(fixes[0].bts, "BTS-B");
        assert!(fixes.iter().any(|f| f.issi == 1 && f.bts == "BTS-A"));
    }

    #[test]
    fn sync_registrations_sorts_and_counts() {
        let mut bts = TelemetryBts::new("bts-1".to_string(), None);
        bts.registrations.insert(300);
        bts.registrations.insert(100);
        bts.registrations.insert(200);
        bts.sync_registrations();
        assert_eq!(bts.registration_count, 3);
        assert_eq!(bts.registrations_list, vec![100, 200, 300]);
    }

    #[test]
    fn site_location_event_parses() {
        let e: TelemetryEvent = serde_json::from_str(r#"{"SiteLocation":{"name":"Hill","lat":37.9,"lon":23.7}}"#).unwrap();
        assert!(matches!(e, TelemetryEvent::SiteLocation { lat, .. } if (lat - 37.9).abs() < 1e-9));
        let e: TelemetryEvent = serde_json::from_str(r#"{"SiteLocation":{"name":null,"lat":1.0,"lon":2.0}}"#).unwrap();
        assert!(matches!(e, TelemetryEvent::SiteLocation { name: None, .. }));
    }

    #[test]
    fn sync_registrations_after_removal() {
        let mut bts = TelemetryBts::new("bts-1".to_string(), None);
        for issi in [10u32, 20, 30] { bts.registrations.insert(issi); }
        bts.sync_registrations();
        bts.registrations.remove(&20);
        bts.sync_registrations();
        assert_eq!(bts.registration_count, 2);
        assert_eq!(bts.registrations_list, vec![10, 30]);
    }

    #[test]
    fn ms_cell_tracks_registered_issis_only() {
        let mut bts = TelemetryBts::new("bts-1".to_string(), None);
        bts.registrations.insert(7);
        bts.ms_cell.insert(7, 1);
        bts.ms_cell.insert(8, 0);
        bts.sync_registrations();
        assert_eq!(bts.ms_cell_out, vec![(7, 1)], "cell of an unregistered ISSI is dropped");
        bts.registrations.remove(&7);
        bts.sync_registrations();
        assert!(bts.ms_cell_out.is_empty());
    }

    #[test]
    fn cells_snapshot_decodes() {
        let json = r#"{"CellsSnapshot":{"site_linked":true,"cells":[{"id":0,"primary":true,"main_carrier":1521,
            "secondary_carrier":null,"carriers":[{"carrier_num":1521,"tx_freq_hz":438025000,"rx_freq_hz":433025000}],
            "colour_code":1,"location_area":2,"neighbours":1,"device":"driver=plutosdr","registered_radios":3,
            "rf_state":"online","rf_detail":"ok"}]}}"#;
        let e: TelemetryEvent = serde_json::from_str(json).unwrap();
        let TelemetryEvent::CellsSnapshot { site_linked, cells } = e else { panic!("expected CellsSnapshot") };
        assert!(site_linked);
        assert_eq!(cells[0].carriers[0].tx_freq_hz, 438_025_000);
        assert_eq!(cells[0].rf_state.as_deref(), Some("online"));
    }

    fn cell(id: u8, issis: Option<Vec<u32>>) -> CellInfo {
        CellInfo { mcc: Some(202), mnc: Some(1),
            id, primary: id == 0, main_carrier: 1, secondary_carrier: None, carriers: Vec::new(),
            colour_code: 1, location_area: 1, neighbours: 0, device: None,
            registered_radios: issis.as_ref().map_or(0, |v| v.len() as u32),
            registered_issis: issis, rf_state: None, rf_detail: None,
        }
    }

    #[test]
    fn cells_snapshot_resyncs_registrations() {
        let mut bts = TelemetryBts::new("bts-1".to_string(), None);
        bts.registrations.insert(99); // stale: deregistered while telemetry was down
        bts.apply_cells_snapshot(vec![cell(0, Some(vec![1, 2])), cell(1, Some(vec![3]))]);
        assert_eq!(bts.registrations_list, vec![1, 2, 3]);
        assert_eq!(bts.registration_count, 3);
        assert_eq!(bts.ms_cell_out, vec![(1, 0), (2, 0), (3, 1)]);
    }

    #[test]
    fn cells_snapshot_without_issis_keeps_event_registrations() {
        let mut bts = TelemetryBts::new("bts-1".to_string(), None);
        bts.registrations.insert(7);
        bts.sync_registrations();
        bts.apply_cells_snapshot(vec![cell(0, None)]);
        assert_eq!(bts.registrations_list, vec![7]);
        assert_eq!(bts.cells.len(), 1);
    }

    #[test]
    fn ms_cell_event_decodes() {
        let e: TelemetryEvent = serde_json::from_str(r#"{"MsCell":{"issi":7,"cell":1}}"#).unwrap();
        assert!(matches!(e, TelemetryEvent::MsCell { issi: 7, cell: 1 }));
    }

    #[test]
    fn push_reg_logs_events_newest_first_and_capped() {
        let mut bts = TelemetryBts::new("bts-1".to_string(), None);
        bts.push_reg(1001, "register");
        bts.push_reg(1002, "register");
        bts.push_reg(1001, "deregister");
        assert_eq!(bts.recent_regs_out.len(), 3);
        assert_eq!(bts.recent_regs_out[0].issi, 1001);
        assert_eq!(bts.recent_regs_out[0].kind, "deregister");
        assert_eq!(bts.recent_regs_out[2].kind, "register");
        for i in 0..60 {
            bts.push_reg(i, "register");
        }
        assert_eq!(bts.recent_regs_out.len(), 50, "log capped at 50 entries");
    }

    #[test]
    fn registration_events_recorded_via_handle_event_path() {
        // Exercises the same transitions handle_event applies, directly on the
        // TelemetryBts state, to confirm registrations and the event log agree.
        let mut bts = TelemetryBts::new("bts-1".to_string(), None);
        bts.registrations.insert(2001);
        bts.sync_registrations();
        bts.push_reg(2001, "register");
        bts.registrations.remove(&2001);
        bts.sync_registrations();
        bts.push_reg(2001, "timeout");
        assert!(bts.registrations_list.is_empty());
        assert_eq!(bts.recent_regs_out.len(), 2);
        assert_eq!(bts.recent_regs_out[0].kind, "timeout");
        assert_eq!(bts.recent_regs_out[1].kind, "register");
    }

    #[test]
    fn registrations_list_serialized_in_snapshot() {
        let mut bts = TelemetryBts::new("bts-1".to_string(), None);
        bts.registrations.insert(4242);
        bts.sync_registrations();
        let json = serde_json::to_string(&bts).unwrap();
        assert!(json.contains("registrations_list"), "list must be serialized");
        assert!(json.contains("4242"));
        // the raw HashSet field stays skipped
        assert!(!json.contains("\"registrations\":"), "raw set must be skipped");
    }
}

#[cfg(test)]
mod ip_snr_tests {
    use super::*;

    #[test]
    fn bts_serializes_ip_evm_rssi() {
        let mut bts = TelemetryBts::new("100000002".to_string(), Some("10.19.144.201".to_string()));
        bts.evm_pct = Some(1.25);
        bts.rssi_dbfs = Some(-3.3);
        let json = serde_json::to_string(&bts).unwrap();
        assert!(json.contains("10.19.144.201"), "ip serialized");
        assert!(json.contains("\"evm_pct\":1.25"), "evm serialized");
        assert!(json.contains("\"rssi_dbfs\":-3.3"), "rssi serialized");
    }

    #[test]
    fn ms_rssi_per_issi_serializes() {
        let mut bts = TelemetryBts::new("bts-1".to_string(), None);
        // simulate two MsRssi events
        bts.ms_rssi.insert(90, -3.3);
        bts.ms_rssi.insert(100, -8.8);
        let mut v: Vec<(u32,f32)> = bts.ms_rssi.iter().map(|(k,val)|(*k,*val)).collect();
        v.sort_unstable_by_key(|(k,_)|*k);
        bts.ms_rssi_out = v;
        let json = serde_json::to_string(&bts).unwrap();
        assert!(json.contains("ms_rssi_out"));
        assert!(json.contains("90") && json.contains("-3.3"));
        assert!(json.contains("100") && json.contains("-8.8"));
    }

    #[test]
    fn bts_ip_optional() {
        let bts = TelemetryBts::new("bts-x".to_string(), None);
        let json = serde_json::to_string(&bts).unwrap();
        assert!(json.contains("\"ip\":null"));
    }
}

#[cfg(test)]
mod sds_persist_tests {
    use super::*;
    use std::sync::Arc;

    fn entry(source_issi: u32, text: &str) -> SdsLogEntry {
        SdsLogEntry {
            at_ms: now_ms(),
            direction: "rx".to_string(),
            source_issi,
            dest_issi: 0,
            is_group: false,
            protocol_id: 3,
            text: text.to_string(),
        }
    }

    #[test]
    fn sds_telemetry_survives_restart_via_store() {
        let path = std::env::temp_dir().join(format!("brew-telemetry-test-{}.bin", uuid::Uuid::new_v4().simple()));
        {
            let store = Arc::new(crate::store::Store::open(&path).unwrap());
            let mut t = TelemetryState::with_store(store);
            t.record_sds_telemetry("bts-1", &entry(1001, "hello"));
            assert_eq!(t.recent_sds_out.len(), 1);
        }
        // A new TelemetryState over the same file must replay the history.
        {
            let store = Arc::new(crate::store::Store::open(&path).unwrap());
            let t = TelemetryState::with_store(store);
            assert_eq!(t.recent_sds_out.len(), 1, "sds telemetry restored");
            assert_eq!(t.recent_sds_out[0].bts, "bts-1");
            assert_eq!(t.recent_sds_out[0].source_issi, 1001);
            assert_eq!(t.recent_sds_out[0].text, "hello");
        }
        std::fs::remove_file(&path).ok();
    }

    #[test]
    fn recent_sds_out_is_newest_first_and_capped() {
        let mut t = TelemetryState::default();
        for i in 0..205u32 {
            t.record_sds_telemetry("bts-1", &entry(i, "x"));
        }
        assert_eq!(t.recent_sds_out.len(), 200, "capped at 200");
        assert_eq!(t.recent_sds_out[0].source_issi, 204, "newest first");
    }
}

#[cfg(test)]
mod registration_log_tests {
    use super::*;

    #[test]
    fn record_brew_registration_logs_newest_first_and_capped() {
        let mut t = TelemetryState::default();
        t.record_brew_registration(1001, "register");
        t.record_brew_registration(1002, "register");
        t.record_brew_registration(1001, "deregister");
        assert_eq!(t.recent_brew_regs_out.len(), 3);
        assert_eq!(t.recent_brew_regs_out[0].issi, 1001);
        assert_eq!(t.recent_brew_regs_out[0].kind, "deregister");
        for i in 0..60 {
            t.record_brew_registration(i, "register");
        }
        assert_eq!(t.recent_brew_regs_out.len(), 50, "log capped at 50 entries");
    }

    #[test]
    fn record_brew_rssi_keeps_latest_per_issi() {
        let mut t = TelemetryState::default();
        t.record_brew_rssi(4013, -12.5, "c1".into());
        t.record_brew_rssi(4013, -8.0, "c1".into());
        t.record_brew_rssi(5551, -20.0, "c1".into());
        assert_eq!(t.brew_ms_rssi.get(&4013), Some(&-8.0));
        assert_eq!(t.brew_ms_rssi.get(&5551), Some(&-20.0));
    }

    /// A radio's RSSI on the dashboard comes only from the station it is registered on now (its
    /// Brew connection or that station's telemetry login), the newest of both.
    #[test]
    fn ms_rssi_reading_only_from_current_station() {
        let mut t = TelemetryState::default();
        t.record_brew_rssi(2320972, -40.0, "conn-bs1".into());
        assert_eq!(t.ms_rssi_reading(2320972, "conn-bs2", &["1000002"]), None, "left station's reading not shown");
        let r = t.ms_rssi_reading(2320972, "conn-bs1", &[]).unwrap();
        assert_eq!((r.dbfs, r.via), (-40.0, "brew"));
        let mut bts = TelemetryBts::new("1000002".into(), None);
        bts.ms_rssi.insert(2320972, -25.0);
        bts.ms_rssi_at.insert(2320972, now_ms() + 1000);
        t.stations.insert("1000002".into(), bts);
        let r = t.ms_rssi_reading(2320972, "conn-bs2", &["1000002"]).unwrap();
        assert_eq!((r.dbfs, r.via), (-25.0, "telemetry"));
        assert_eq!(t.ms_rssi_reading(2320972, "conn-bs1", &["1000002"]).unwrap().dbfs, -25.0, "newest wins");
        assert_eq!(t.ms_rssi_reading(4013, "conn-bs1", &["1000002"]), None);
    }

    /// A station on Brew and telemetry: the Brew reading in dBm stays shown although the
    /// telemetry reading (dBFS only) of the same burst came a moment later; an old one does not.
    #[test]
    fn ms_rssi_reading_keeps_dbm_over_a_younger_telemetry_reading() {
        let mut t = TelemetryState::default();
        let dbm = crate::rx_level::Dbm::of(Some(-16.4), false, false, false);
        t.record_brew_level(2228351, -17.7, dbm, "conn-bs2".into());
        let mut bts = TelemetryBts::new("8101001".into(), None);
        bts.ms_rssi.insert(2228351, -17.5);
        bts.ms_rssi_at.insert(2228351, now_ms() + 500);
        t.stations.insert("8101001".into(), bts);
        let r = t.ms_rssi_reading(2228351, "conn-bs2", &["8101001"]).unwrap();
        assert_eq!((r.via, r.dbm.map(|d| d.dbm)), ("brew", Some(-16.4)), "dBm kept");
        t.stations.get_mut("8101001").unwrap().ms_rssi_at.insert(2228351, now_ms() + TelemetryState::DBM_KEPT_MS + 5_000);
        let r = t.ms_rssi_reading(2228351, "conn-bs2", &["8101001"]).unwrap();
        assert_eq!((r.via, r.dbm), ("telemetry", None), "a much newer telemetry reading wins");
        // Without dBm on Brew the newest wins, as before.
        t.record_brew_level(2228351, -17.7, None, "conn-bs2".into());
        t.stations.get_mut("8101001").unwrap().ms_rssi_at.insert(2228351, now_ms() + 500);
        assert_eq!(t.ms_rssi_reading(2228351, "conn-bs2", &["8101001"]).unwrap().via, "telemetry");
    }

    #[test]
    fn registration_log_merges_and_tags_brew_and_basestation_events() {
        let mut t = TelemetryState::default();
        t.stations.insert("bts-1".to_string(), TelemetryBts::new("bts-1".to_string(), None));
        t.stations.get_mut("bts-1").unwrap().push_reg(2001, "register");
        // Ensure a distinct, later timestamp so ordering is deterministic
        // rather than relying on both events landing in the same millisecond.
        std::thread::sleep(std::time::Duration::from_millis(2));
        t.record_brew_registration(3001, "register");

        let log = t.registration_log();
        assert_eq!(log.len(), 2);
        // Newest first: the Brew-channel event was recorded after the
        // Basestation one, so it must sort first.
        assert_eq!(log[0].bts, "brew");
        assert_eq!(log[0].entry.issi, 3001);
        assert_eq!(log[1].bts, "bts-1");
        assert_eq!(log[1].entry.issi, 2001);
    }

    #[test]
    fn registration_log_keeps_more_than_a_station_holds_and_caps_what_it_serves() {
        let mut t = TelemetryState::default();
        for i in 0..60u32 {
            t.record_brew_registration(i, "register");
        }
        t.stations.insert("bts-1".to_string(), TelemetryBts::new("bts-1".to_string(), None));
        for i in 0..60u32 {
            t.stations.get_mut("bts-1").unwrap().push_reg(i, "register");
        }
        assert_eq!(t.registration_log().len(), 120, "unflushed entries count too");
        t.flush_regs();
        assert_eq!(t.registration_log().len(), 120, "a station keeps 50, the history all of them");
        for i in 0..REG_LOG_SERVED as u32 { t.record_brew_registration(i, "deregister"); }
        assert_eq!(t.registration_log().len(), REG_LOG_SERVED);
    }

    /// The log survives a restart, a later change (cell, guest renamed)
    /// replaces its entry, retention drops what is older than keep_days and
    /// Clear empties it, the file included.
    #[test]
    fn registration_history_is_stored_updated_trimmed_and_cleared() {
        let dir = std::env::temp_dir().join(format!("brew-reghist-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = RegHistory::path_for(&dir.join("history.bin"));
        let _ = std::fs::remove_file(&path);
        let mut t = TelemetryState { regs: RegHistory::open(path.clone()), ..TelemetryState::default() };
        t.stations.insert("bts-2".to_string(), TelemetryBts::new("bts-2".to_string(), None));
        let bts = t.stations.get_mut("bts-2").unwrap();
        bts.push_reg(15_728_641, "register");
        let now = bts.recent_regs[0].at_ms;
        t.flush_regs();
        let bts = t.stations.get_mut("bts-2").unwrap();
        bts.note_visitor(15_728_641, 2_320_972, now, Some(("1000002/0".into(), 1530)));
        t.flush_regs();
        let old = RegLogEntry { id: 1, at_ms: now - 8 * 86_400_000, issi: 9, kind: "timeout", roamed_to: None, cell: None, carrier: None };
        t.regs.upsert(RegHistRow::new("bts-2", &old));

        let back = RegHistory::open(path.clone());
        let rows: Vec<_> = back.rows.iter().map(|r| (r.issi, r.kind.as_str(), r.cell.as_deref())).collect();
        assert_eq!(rows, vec![(2_320_972, "register", Some("1000002/0")), (9, "timeout", None)], "renamed in place, newest first");

        let mut back = back;
        assert_eq!(back.prune(7, false, now), 1, "older than 7 days");
        assert_eq!(RegHistory::open(path.clone()).rows.len(), 1, "the file is rewritten");
        assert_eq!(back.prune(7, true, now), 1);
        assert!(RegHistory::open(path.clone()).rows.is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }
}

#[cfg(test)]
mod version_tests {
    use super::*;

    #[test]
    fn station_version_parses_and_serializes() {
        let ev: TelemetryEvent = serde_json::from_str(
            r#"{"StationVersion":{"version":"v0.5.1","build":"v0.5.1-3ac72f7","upstream":"0.1.0"}}"#,
        ).unwrap();
        let TelemetryEvent::StationVersion { version, build, .. } = ev else { panic!("wrong variant") };
        let mut bts = TelemetryBts::new("bts".into(), None);
        bts.version = Some(version);
        bts.build = Some(build);
        let json = serde_json::to_string(&bts).unwrap();
        assert!(json.contains("\"version\":\"v0.5.1\""));
        assert!(json.contains("\"build\":\"v0.5.1-3ac72f7\""));
    }

    #[test]
    fn cell_rf_parses() {
        let ev: TelemetryEvent = serde_json::from_str(
            r#"{"CellRf":{"cell":1,"event":{"SdrHealth":{"temperature_c":41.0,"tx_gains":[],"rx_gains":[]}}}}"#,
        ).unwrap();
        let TelemetryEvent::CellRf { cell: 1, event: CellRfEvent::SdrHealth(h) } = ev else { panic!("wrong event") };
        assert_eq!(h.temperature_c, Some(41.0));
    }
}

#[cfg(test)]
mod roaming_tests {
    use super::*;

    fn with_station(t: &mut TelemetryState, id: &str, issis: &[u32]) {
        let mut bts = TelemetryBts::new(id.to_string(), None);
        for &i in issis { bts.registrations.insert(i); }
        bts.sync_registrations();
        t.stations.insert(id.to_string(), bts);
    }

    #[test]
    fn take_roamed_drops_issi_from_other_stations_only() {
        let mut t = TelemetryState::default();
        with_station(&mut t, "1000001", &[2320972]);
        with_station(&mut t, "1000002", &[2320972, 2320001]);
        with_station(&mut t, "1000003", &[2320001]);
        let old = t.take_roamed(2320972, "1000001");
        assert_eq!(old, vec!["1000002".to_string()]);
        assert_eq!(t.stations["1000001"].registrations_list, vec![2320972], "new station keeps it");
        assert_eq!(t.stations["1000002"].registrations_list, vec![2320001], "other ISSIs untouched");
        let e = &t.stations["1000002"].recent_regs_out[0];
        assert_eq!((e.issi, e.kind, e.roamed_to.as_deref()), (2320972, "roamed", Some("1000001")));
        assert!(t.stations["1000003"].recent_regs_out.is_empty());
    }

    #[test]
    fn take_roamed_without_other_holder_is_noop() {
        let mut t = TelemetryState::default();
        with_station(&mut t, "1000001", &[7]);
        assert!(t.take_roamed(7, "1000001").is_empty());
        assert!(t.stations["1000001"].recent_regs_out.is_empty());
    }

    #[test]
    fn roamed_entry_serializes_target_and_plain_entries_do_not() {
        let roamed = RegLogEntry { id: next_reg_id(), at_ms: 1, issi: 7, kind: "roamed", roamed_to: Some("1000001".into()), cell: None, carrier: None };
        assert!(serde_json::to_string(&roamed).unwrap().contains("\"roamed_to\":\"1000001\""));
        let plain = RegLogEntry { id: next_reg_id(), at_ms: 1, issi: 7, kind: "register", roamed_to: None, cell: None, carrier: None };
        assert!(!serde_json::to_string(&plain).unwrap().contains("roamed_to"));
    }

    /// Field 2026-11-22: a radio whose LIP the station decoded and reported only over
    /// telemetry ("LIP position: ...") got no track; an app over Brew did.
    #[tokio::test]
    async fn a_position_reported_over_telemetry_goes_into_the_track() {
        let mut config = crate::config::Config::default();
        config.storage.enabled = false;
        let (state, _rx) = AppState::new(config, std::path::PathBuf::from("test.toml"));
        let state = Arc::new(state);
        state.telemetry.write().await.stations.insert("1000002".into(), TelemetryBts::new("1000002".into(), None));
        let sds = |text: &str| serde_json::to_vec(&serde_json::json!({"SdsLog": {"direction": "uplink", "source_issi": 2_320_972, "dest_issi": 2_320_999,
            "is_group": false, "protocol_id": 10, "text": text}})).unwrap();
        handle_event(&state, "1000002", &sds("LIP position: 47.945817, 16.732950")).await;
        tokio::time::sleep(std::time::Duration::from_millis(5)).await;
        handle_event(&state, "1000002", &sds("LIP position: 47.946100, 16.733100")).await;
        let t = state.tracks.lock().unwrap().track(2_320_972);
        assert_eq!(t.len(), 2, "both reports in the track");
        assert!((t[1].lat - 47.9461).abs() < 1e-9);
    }

    /// A station is back after a heartbeat timeout before the server sees its
    /// old connection end (field log 2026-12-05: new connection 23:01:19 UTC,
    /// old one reset 23:01:49): the late end of the old connection leaves the
    /// new connection's picture alone and the station's telemetry keeps counting.
    #[tokio::test]
    async fn a_late_end_of_the_old_connection_keeps_the_reconnected_station() {
        let mut config = crate::config::Config::default();
        config.storage.enabled = false;
        let (state, _rx) = AppState::new(config, std::path::PathBuf::from("test.toml"));
        let state = Arc::new(state);
        let msg = |v: serde_json::Value| serde_json::to_vec(&v).unwrap();
        let old = attach(&state, "1000001", None).await;
        let new = attach(&state, "1000001", None).await;
        assert_ne!(old, new);
        handle_event(&state, "1000001", &msg(serde_json::json!({"MsRegistration": {"issi": 2_320_972}}))).await;

        assert!(!detach(&state, "1000001", old).await, "the old connection's end is not the station's end");
        assert!(state.telemetry.read().await.stations.contains_key("1000001"), "the station is still listed");
        handle_event(&state, "1000001", &msg(serde_json::json!({"MsRegistration": {"issi": 2_320_973}}))).await;
        assert_eq!(state.telemetry.read().await.stations["1000001"].registrations.len(), 2, "its telemetry still counts");

        assert!(detach(&state, "1000001", new).await, "the live connection's end removes it");
        assert!(!state.telemetry.read().await.stations.contains_key("1000001"));
        assert!(!detach(&state, "1000001", new).await, "nothing left to remove");
    }

    /// A station with Brew and a telemetry login (FlowStation sends every level on both: on Brew
    /// with dBm, on the telemetry link in dBFS only, with a one-point reference as extra fields
    /// this server does not read): the call log keeps the mean in dBm, whichever link is first.
    #[tokio::test]
    async fn a_station_on_brew_and_telemetry_keeps_dbm_in_the_call_log() {
        use crate::protocol;
        let state = AppState::for_test();
        let (tx, _brew_rx) = tokio::sync::mpsc::unbounded_channel();
        let bs = uuid::Uuid::new_v4();
        state.inner.write().await.clients.insert(bs, crate::state::Client { tx, mode: crate::state::ClientMode::Basestation, version: protocol::ConnVersion::V0, version_announced: true, remote_addr: None, client_ip: None, connected_at_ms: 0, username: Some("8100001".into()) });
        attach(&state, "8100001", None).await;
        let brew = |issi: u32, dbfs: f32, dbm: f32| protocol::build_service(protocol::SERVICE_RSSI, &format!(r#"{{"issi":{issi},"rssi_dbfs":{dbfs:.1},"rssi_dbm":{dbm:.1}}}"#));
        let tele = |issi: u32, dbfs: f32| serde_json::to_vec(&serde_json::json!({"MsRssi": {"issi": issi, "rssi_dbfs": dbfs, "rssi_dbm": dbfs - 50.0, "rssi_dbm_mode": "one-point-reference", "rssi_offset_db": -50.0}})).unwrap();
        for issi in [2_228_282u32, 2_228_604] {
            crate::router::handle_packet(state.clone(), bs, protocol::build_subscriber_message(protocol::SUB_REGISTER, issi, &[7701])).await;
        }
        // Brew first.
        let a = uuid::Uuid::new_v4();
        crate::router::handle_packet(state.clone(), bs, brew(2_228_282, -16.0, -76.0)).await;
        handle_event(&state, "8100001", &tele(2_228_282, -16.0)).await;
        crate::router::handle_packet(state.clone(), bs, protocol::build_group_tx(&a, 2_228_282, 7701, 0)).await;
        handle_event(&state, "8100001", &tele(2_228_282, -18.0)).await;
        crate::router::handle_packet(state.clone(), bs, brew(2_228_282, -18.0, -78.0)).await;
        crate::router::handle_packet(state.clone(), bs, protocol::build_call_cause(protocol::CALL_GROUP_IDLE, &a, 0)).await;
        // Telemetry first.
        let b = uuid::Uuid::new_v4();
        handle_event(&state, "8100001", &tele(2_228_604, -12.0)).await;
        crate::router::handle_packet(state.clone(), bs, brew(2_228_604, -12.0, -72.0)).await;
        crate::router::handle_packet(state.clone(), bs, protocol::build_group_tx(&b, 2_228_604, 7701, 0)).await;
        crate::router::handle_packet(state.clone(), bs, protocol::build_call_cause(protocol::CALL_GROUP_IDLE, &b, 0)).await;

        let snap = state.monitor.snapshot(0, 0, 0).await;
        let tag = |u: uuid::Uuid| { let n = &snap.recent_calls.iter().find(|c| c.uuid == u).expect("call in the log").nets; (n.rssi_dbfs, n.rssi_dbm) };
        assert_eq!(tag(a), (Some(-17.0), Some(-77.0)));
        assert_eq!(tag(b), (Some(-12.0), Some(-72.0)));
        // The radio list is as before: the Brew reading in dBm.
        assert_eq!(state.telemetry.read().await.stations["8100001"].ms_rssi.get(&2_228_282), Some(&-18.0), "the telemetry reading is still kept for the station");
    }

    /// A visitor's (V)ASSI is drawn under its home ISSI on the map, with its track.
    #[tokio::test]
    async fn a_visitor_is_drawn_under_its_home_issi() {
        let mut config = crate::config::Config::default();
        config.storage.enabled = false;
        let (state, _rx) = AppState::new(config, std::path::PathBuf::from("test.toml"));
        let state = Arc::new(state);
        state.telemetry.write().await.stations.insert("1000002".into(), TelemetryBts::new("1000002".into(), None));
        let msg = |v: serde_json::Value| serde_json::to_vec(&v).unwrap();
        handle_event(&state, "1000002", &msg(serde_json::json!({"MsRegistration": {"issi": 15_728_641}}))).await;
        handle_event(&state, "1000002", &msg(serde_json::json!({"MsVisitor": {"issi": 15_728_641, "mcc": 901, "mnc": 9999, "home_issi": 2_320_972, "network": ""}}))).await;
        handle_event(&state, "1000002", &msg(serde_json::json!({"SdsLog": {"direction": "uplink", "source_issi": 15_728_641, "dest_issi": 2_320_999,
            "is_group": false, "protocol_id": 10, "text": "LIP position: 47.946181, 16.733240"}}))).await;
        let snap = crate::map_track::api_snapshot(axum::extract::State(state.clone()), axum::http::HeaderMap::new()).await.0;
        assert!(snap.radios.iter().all(|r| r.issi != 15_728_641), "no own marker for the VASSI");
        let r = snap.radios.iter().find(|r| r.issi == 2_320_972).expect("home ISSI on the map");
        assert_eq!((r.vassi, r.fix.as_ref().map(|f| f.issi), r.online, r.points), (Some(15_728_641), Some(2_320_972), true, 1));
        assert_eq!(state.tracks.lock().unwrap().len(15_728_641), 0, "track under the home ISSI");
    }

    #[tokio::test]
    async fn a_visitor_is_logged_with_its_home_issi() {
        // Field 2026-11-15: the log showed the MTP's (V)ASSIs 15728641 / 15728649 next to
        // its ISSI 2320972. The JSON is what FlowStation sends.
        let mut config = crate::config::Config::default();
        config.storage.enabled = false;
        let (state, _rx) = AppState::new(config, std::path::PathBuf::from("test.toml"));
        let state = Arc::new(state);
        state.telemetry.write().await.stations.insert("1000002".into(), TelemetryBts::new("1000002".into(), None));
        let msg = |v: serde_json::Value| serde_json::to_vec(&v).unwrap();
        handle_event(&state, "1000002", &msg(serde_json::json!({"MsRegistration": {"issi": 15_728_641}}))).await;
        handle_event(&state, "1000002", &msg(serde_json::json!({"MsVisitor": {"issi": 15_728_641, "mcc": 901, "mnc": 9999, "home_issi": 2_320_972, "network": ""}}))).await;
        handle_event(&state, "1000002", &msg(serde_json::json!({"MsTimeoutDrop": {"issi": 15_728_641}}))).await;
        handle_event(&state, "1000002", &msg(serde_json::json!({"MsRegistration": {"issi": 2_320_001}}))).await;
        let log = state.telemetry.read().await.registration_log();
        let rows: Vec<(u32, &str)> = log.iter().map(|r| (r.entry.issi, r.entry.kind)).collect();
        assert_eq!(rows.len(), 3);
        for row in [(2_320_972, "register"), (2_320_972, "timeout"), (2_320_001, "register")] {
            assert!(rows.contains(&row), "{row:?} missing in {rows:?}");
        }
    }
}

/// Load simulation for `[roaming] kick_old_issi`: 10 Basestations, 50 radios
/// roaming between them. Each fake Basestation answers a `KickMs` like
/// FlowStation does (KickMsResponse + an MsDeregistration on its telemetry).
/// Run with `cargo test roaming_sim -- --nocapture` for the numbers.
#[cfg(test)]
mod roaming_sim_tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Mutex;

    const STATIONS: usize = 10;
    const RADIOS: usize = 50;
    const ISSI_BASE: u32 = 2_320_000;
    /// Scaled-down `kick_delay_ms` so the simulation stays fast.
    const SIM_KICK_DELAY_MS: u64 = 20;

    fn ev(kind: &str, issi: u32) -> Vec<u8> {
        serde_json::to_vec(&serde_json::json!({ kind: { "issi": issi } })).unwrap()
    }

    fn bts_id(i: usize) -> String { format!("10000{:02}", i + 1) }

    /// Small deterministic PRNG so every run sees the same roaming pattern.
    struct Lcg(u64);
    impl Lcg {
        fn next(&mut self, n: usize) -> usize {
            self.0 = self.0.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            ((self.0 >> 33) as usize) % n
        }
    }

    #[derive(Debug, Default)]
    struct Report {
        /// Only shown when an assertion prints the report.
        #[allow(dead_code)]
        moves: usize,
        kicks: usize,
        /// Kicks that did not go to the station the radio left (`None`: not checked).
        wrong_kicks: Option<usize>,
        /// Registrations listed beyond one per radio (stale entries).
        stale: usize,
        /// Radios not listed on the Basestation they are actually on.
        misplaced: usize,
        /// Visible "roamed" log rows (each station keeps its last 50 rows).
        roamed_log_entries: usize,
        duplicate_deregister_entries: usize,
    }

    struct Sim {
        state: Arc<AppState>,
        kicks: Arc<Mutex<Vec<(String, u32)>>>,
        done: Arc<AtomicUsize>,
        loc: Vec<usize>,
        /// Each station's Brew connection (announcing `handover-v1` and
        /// carrier `SIM_CARRIER_BASE + i`), for the handover cases.
        brew: Vec<(crate::state::ClientId, tokio::sync::mpsc::UnboundedReceiver<Vec<u8>>)>,
    }

    const SIM_CARRIER_BASE: u16 = 1500;
    /// Scaled-down `[handover] timeout_ms`.
    const SIM_HO_TIMEOUT_MS: u64 = 200;

    impl Sim {
        async fn new(kick_old_issi: bool) -> Self {
            Self::with_config(kick_old_issi, |_| {}).await
        }

        async fn with_config(kick_old_issi: bool, tweak: impl FnOnce(&mut crate::config::Config)) -> Self {
            let mut config = crate::config::Config::default();
            config.storage.enabled = false;
            config.roaming.kick_old_issi = kick_old_issi;
            config.roaming.kick_delay_ms = SIM_KICK_DELAY_MS;
            config.handover.timeout_ms = SIM_HO_TIMEOUT_MS;
            tweak(&mut config);
            let (state, _rx) = AppState::new(config, std::path::PathBuf::from("test.toml"));
            let state = Arc::new(state);
            let kicks = Arc::new(Mutex::new(Vec::new()));
            let done = Arc::new(AtomicUsize::new(0));
            for i in 0..STATIONS {
                let id = bts_id(i);
                state.telemetry.write().await.stations.insert(id.clone(), TelemetryBts::new(id.clone(), None));
                let mut rx = crate::control::attach_test_session(&state, &id).await;
                let (state, kicks, done) = (state.clone(), kicks.clone(), done.clone());
                tokio::spawn(async move {
                    while let Some(frame) = rx.recv().await {
                        let v: serde_json::Value = serde_json::from_slice(&frame).unwrap();
                        let issi = v["KickMs"]["issi"].as_u64().expect("only KickMs expected") as u32;
                        kicks.lock().unwrap().push((id.clone(), issi));
                        let resp = serde_json::to_vec(&crate::control::ControlResponse::KickMsResponse { issi, success: true }).unwrap();
                        crate::control::deliver_test_response(&state, &id, &resp).await;
                        handle_event(&state, &id, &ev("MsDeregistration", issi)).await;
                        done.fetch_add(1, Ordering::SeqCst);
                    }
                });
            }
            let mut brew = Vec::new();
            for i in 0..STATIONS {
                let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
                let id = uuid::Uuid::new_v4();
                state.inner.write().await.clients.insert(id, crate::state::Client {
                    tx, mode: crate::state::ClientMode::Basestation, version: crate::protocol::ConnVersion::V0,
                    version_announced: false, remote_addr: None, client_ip: None, connected_at_ms: 0, username: Some(bts_id(i)),
                });
                let info = format!(r#"{{"mcc":232,"mnc":5,"cells":[{{"carrier":{},"carrier_ext":268,"location_area":{}}}],"capabilities":["handover-v1"]}}"#,
                    SIM_CARRIER_BASE + i as u16, i + 1);
                crate::router::handle_packet(state.clone(), id, crate::protocol::build_service(crate::protocol::SERVICE_BTS_INFO, &info)).await;
                brew.push((id, rx));
            }
            Self { state, kicks, done, loc: vec![usize::MAX; RADIOS], brew }
        }

        /// The handover messages station `s` got over Brew, as (type, JSON).
        fn brew_services(&mut self, s: usize) -> Vec<(u8, serde_json::Value)> {
            std::iter::from_fn(|| self.brew[s].1.try_recv().ok())
                .filter_map(|p| match crate::protocol::parse_with_version(&p, crate::protocol::ConnVersion::V0) {
                    Ok((crate::protocol::BrewMessage::Service(m), _)) => Some((m.service_type, serde_json::from_str(&m.json_data).unwrap())),
                    _ => None,
                })
                .collect()
        }

        /// Radio `r` asks its station to hand it over to station `s` (or to a
        /// carrier nobody serves, with `s == None`). Returns the id the
        /// target got it under, and the result the serving station got
        /// straight away (no target).
        async fn request_handover(&mut self, r: usize, s: Option<usize>) -> (Option<u32>, Option<u64>) {
            let from = self.loc[r];
            let carrier = s.map_or(SIM_CARRIER_BASE + 100, |s| SIM_CARRIER_BASE + s as u16);
            let req = crate::protocol::build_service(crate::protocol::SERVICE_HO_FORWARD_REG, &format!(
                r#"{{"transaction_id":{r},"issi":{},"target_carrier":{carrier},"target_carrier_ext":268,"sdu":"00","sdu_len_bits":8}}"#, ISSI_BASE + r as u32));
            crate::router::handle_packet(self.state.clone(), self.brew[from].0, req).await;
            let forwarded = s.and_then(|s| self.brew_services(s).into_iter()
                .find(|(t, v)| *t == crate::protocol::SERVICE_HO_FORWARD_REG && v["issi"].as_u64() == Some(u64::from(ISSI_BASE + r as u32))))
                .map(|(_, v)| v["transaction_id"].as_u64().unwrap() as u32);
            let answered = self.brew_services(from).into_iter().find(|(t, _)| *t == crate::protocol::SERVICE_HO_RESULT).map(|(_, v)| v["status"].as_u64().unwrap());
            (forwarded, answered)
        }

        /// Station `s` answers handover `tid` of radio `r` with `status`.
        async fn answer_handover(&mut self, s: usize, r: usize, tid: u32, status: u8) -> Option<u64> {
            let res = crate::protocol::build_service(crate::protocol::SERVICE_HO_RESULT, &format!(
                r#"{{"transaction_id":{tid},"issi":{},"status":{status}}}"#, ISSI_BASE + r as u32));
            crate::router::handle_packet(self.state.clone(), self.brew[s].0, res).await;
            let from = self.loc[r];
            self.brew_services(from).into_iter().find(|(t, _)| *t == crate::protocol::SERVICE_HO_RESULT).map(|(_, v)| v["status"].as_u64().unwrap())
        }

        /// A successful handover of radio `r` to station `s`: the target
        /// registers it (and reports that over telemetry) before it answers.
        async fn hand_over(&mut self, r: usize, s: usize) {
            let (tid, answered) = self.request_handover(r, Some(s)).await;
            assert_eq!(answered, None, "forwarded, not answered by the server");
            let tid = tid.expect("target got the request");
            handle_event(&self.state, &bts_id(s), &ev("MsRegistration", ISSI_BASE + r as u32)).await;
            assert_eq!(self.answer_handover(s, r, tid, 0).await, Some(0), "serving station got the result");
            self.loc[r] = s;
        }

        /// Radio `r` registers on station `s`. With `settle`, waits until every
        /// kick this caused has been answered (cells far apart in time).
        async fn register(&mut self, r: usize, s: usize, settle: bool) {
            let before = self.kicks.lock().unwrap().len();
            let holders = {
                let t = self.state.telemetry.read().await;
                t.stations.iter().filter(|(id, b)| **id != bts_id(s) && b.registrations.contains(&(ISSI_BASE + r as u32))).count()
            };
            handle_event(&self.state, &bts_id(s), &ev("MsRegistration", ISSI_BASE + r as u32)).await;
            self.loc[r] = s;
            if settle && self.state.config.roaming.kick_old_issi {
                self.wait_done(before + holders).await;
            }
        }

        async fn wait_done(&self, n: usize) {
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
            while self.done.load(Ordering::SeqCst) < n {
                assert!(std::time::Instant::now() < deadline, "kicks not answered in time");
                tokio::time::sleep(std::time::Duration::from_millis(1)).await;
            }
        }

        /// Waits until the kick count stops changing and every kick is answered.
        async fn quiesce(&self) {
            loop {
                let k = self.kicks.lock().unwrap().len();
                self.wait_done(k).await;
                tokio::time::sleep(std::time::Duration::from_millis(50)).await;
                if self.kicks.lock().unwrap().len() == k { break; }
            }
        }

        async fn report(&self, moves: usize, expected_kicks: Option<&[(String, u32)]>) -> Report {
            let t = self.state.telemetry.read().await;
            let kicks = self.kicks.lock().unwrap().clone();
            let wrong_kicks = expected_kicks.map(|want| {
                let (mut want, mut got) = (want.to_vec(), kicks.clone());
                want.sort(); got.sort();
                got.iter().filter(|k| !want.contains(k)).count() + want.iter().filter(|k| !got.contains(k)).count()
            });
            let listed: usize = t.stations.values().map(|b| b.registrations.len()).sum();
            let misplaced = (0..RADIOS).filter(|&r| !t.stations[&bts_id(self.loc[r])].registrations.contains(&(ISSI_BASE + r as u32))).count();
            let entries: Vec<&RegLogEntry> = t.stations.values().flat_map(|b| b.recent_regs.iter()).collect();
            Report {
                moves,
                kicks: kicks.len(),
                wrong_kicks,
                stale: listed.saturating_sub(RADIOS - misplaced),
                misplaced,
                roamed_log_entries: entries.iter().filter(|e| e.kind == "roamed").count(),
                duplicate_deregister_entries: entries.iter().filter(|e| e.kind == "deregister").count(),
            }
        }
    }

    /// Normal roaming: radios move one at a time, each kick is answered
    /// before the next move (realistic: re-registering takes seconds, the
    /// kick milliseconds).
    async fn run_settled(kick: bool, moves: usize) -> Report {
        let mut sim = Sim::new(kick).await;
        let mut rng = Lcg(0x5EB_A571A);
        for r in 0..RADIOS { sim.register(r, rng.next(STATIONS), true).await; }
        let mut expected = Vec::new();
        for _ in 0..moves {
            let r = rng.next(RADIOS);
            let mut s = rng.next(STATIONS);
            if s == sim.loc[r] { s = (s + 1) % STATIONS; }
            expected.push((bts_id(sim.loc[r]), ISSI_BASE + r as u32));
            sim.register(r, s, true).await;
        }
        sim.quiesce().await;
        sim.report(moves, Some(if kick { &expected[..] } else { &[] })).await
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn roaming_sim_10_stations_50_radios_with_kick() {
        let rep = run_settled(true, 1000).await;
        println!("kick_old_issi=1, settled: {rep:?}");
        assert_eq!(rep.kicks, 1000, "one kick per move");
        assert_eq!(rep.wrong_kicks, Some(0), "every kick went to the station the radio left");
        assert_eq!(rep.stale, 0, "no radio listed twice");
        assert_eq!(rep.misplaced, 0, "every radio listed where it is");
        assert_eq!(rep.duplicate_deregister_entries, 0, "kick confirmations not logged twice");
        assert!(rep.roamed_log_entries > 0);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn roaming_sim_10_stations_50_radios_without_kick() {
        let rep = run_settled(false, 1000).await;
        println!("kick_old_issi=0, settled: {rep:?}");
        assert_eq!(rep.kicks, 0, "switch off: nothing is kicked");
        assert_eq!(rep.roamed_log_entries, 0);
        assert!(rep.stale > 0, "without the kick old registrations pile up (old behaviour)");
    }

    /// Worst case: ping-pong (A -> B -> A back to back) fired without any
    /// pause, faster than `kick_delay_ms`. The kick to A must be skipped
    /// (the radio is back there), the kick to B must still happen.
    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn roaming_sim_burst_and_ping_pong() {
        let mut sim = Sim::new(true).await;
        let mut rng = Lcg(0xB0B);
        for r in 0..RADIOS { sim.register(r, rng.next(STATIONS), true).await; }
        let mut moves = 0;
        // 10 rounds; in each round every radio ping-pongs once, all 50 back
        // to back, then the network gets time to settle before the next round.
        for _ in 0..10 {
            for r in 0..RADIOS {
                let a = sim.loc[r];
                let b = (a + 1 + rng.next(STATIONS - 1)) % STATIONS;
                sim.register(r, b, false).await;
                sim.register(r, a, false).await;
                moves += 2;
            }
            tokio::time::sleep(std::time::Duration::from_millis(3 * SIM_KICK_DELAY_MS)).await;
            sim.quiesce().await;
        }
        sim.quiesce().await;
        let rep = sim.report(moves, None).await;
        println!("kick_old_issi=1, burst + ping-pong: {rep:?}");
        assert_eq!(rep.misplaced, 0, "no radio kicked off the cell it is on");
        assert_eq!(rep.stale, 0, "no radio listed twice");
        assert_eq!(rep.duplicate_deregister_entries, 0);
        assert_eq!(rep.kicks, moves / 2, "only the B side of each ping-pong is kicked");
    }

    fn other_station(rng: &mut Lcg, at: usize) -> usize {
        (at + 1 + rng.next(STATIONS - 1)) % STATIONS
    }

    /// Mixed traffic: in each round every radio moves once, every other one
    /// by handover. A handed-over radio is never kicked (its old station
    /// lets it go itself); every unannounced move still kicks the old one.
    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn roaming_sim_handovers_are_not_kicked() {
        let mut sim = Sim::new(true).await;
        let mut rng = Lcg(0x4A_0D0);
        for r in 0..RADIOS { sim.register(r, rng.next(STATIONS), true).await; }
        let mut expected = Vec::new();
        let (mut handovers, mut moves) = (0, 0);
        for round in 0..4 {
            for r in 0..RADIOS {
                let to = other_station(&mut rng, sim.loc[r]);
                if (r + round) % 2 == 0 {
                    sim.hand_over(r, to).await;
                    handovers += 1;
                } else {
                    expected.push((bts_id(sim.loc[r]), ISSI_BASE + r as u32));
                    sim.register(r, to, true).await;
                }
                moves += 1;
            }
            // Past the guard before a radio moves again.
            tokio::time::sleep(std::time::Duration::from_millis(SIM_KICK_DELAY_MS + SIM_HO_TIMEOUT_MS + 50)).await;
            sim.quiesce().await;
        }
        let rep = sim.report(moves, Some(&expected)).await;
        println!("kick_old_issi=1, {handovers} handovers among {moves} moves: {rep:?}");
        assert_eq!(rep.kicks, moves - handovers, "one kick per unannounced move, none per handover");
        assert_eq!(rep.wrong_kicks, Some(0));
        assert_eq!(rep.misplaced, 0);
        assert_eq!(rep.stale, 0, "the old station's dashboard entry still goes");
        assert_eq!(sim.state.inner.read().await.handovers.pending_count(), 0);
    }

    /// The target does not answer: the serving station hears "timeout",
    /// the radio moves without preparation, and the old registration is
    /// kicked as usual.
    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn roaming_sim_handover_timeout_falls_back_to_the_kick() {
        let mut sim = Sim::new(true).await;
        sim.register(0, 0, true).await;
        let (tid, answered) = sim.request_handover(0, Some(1)).await;
        assert!(tid.is_some() && answered.is_none());
        tokio::time::sleep(std::time::Duration::from_millis(SIM_HO_TIMEOUT_MS + 100)).await;
        let got = sim.brew_services(0);
        assert_eq!(got.iter().map(|(_, v)| v["status"].as_u64().unwrap()).collect::<Vec<_>>(), vec![3], "timeout");
        sim.register(0, 1, true).await;
        sim.quiesce().await;
        assert_eq!(sim.kicks.lock().unwrap().clone(), vec![(bts_id(0), ISSI_BASE)]);
    }

    /// The target is offline (no station serves the carrier): "no target"
    /// at once, and the unannounced move that follows kicks as usual.
    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn roaming_sim_handover_target_offline() {
        let mut sim = Sim::new(true).await;
        sim.register(0, 0, true).await;
        assert_eq!(sim.request_handover(0, None).await, (None, Some(2)));
        // A station that went away: its carrier is gone with it.
        let gone = sim.brew[2].0;
        sim.state.cleanup_client(gone).await;
        assert_eq!(sim.request_handover(0, Some(2)).await, (None, Some(2)));
        sim.register(0, 1, true).await;
        sim.quiesce().await;
        assert_eq!(sim.kicks.lock().unwrap().clone(), vec![(bts_id(0), ISSI_BASE)]);
        assert_eq!(sim.state.inner.read().await.handovers.pending_count(), 0);
    }

    /// Ping-pong at the cell border: handed over A -> B, then straight back
    /// to A without preparation. The fresh registration on A is never
    /// kicked, and the radio stays listed where it is.
    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn roaming_sim_handover_ping_pong() {
        let mut sim = Sim::new(true).await;
        for r in 0..RADIOS { sim.register(r, r % STATIONS, true).await; }
        for r in 0..RADIOS {
            let a = sim.loc[r];
            sim.hand_over(r, (a + 1) % STATIONS).await;
            sim.register(r, a, false).await;
        }
        tokio::time::sleep(std::time::Duration::from_millis(3 * SIM_KICK_DELAY_MS + SIM_HO_TIMEOUT_MS)).await;
        sim.quiesce().await;
        let rep = sim.report(2 * RADIOS, None).await;
        println!("kick_old_issi=1, handover + ping-pong back: {rep:?}");
        let kicked_home = sim.kicks.lock().unwrap().iter().filter(|(bts, issi)| *bts == bts_id(sim.loc[(*issi - ISSI_BASE) as usize])).count();
        assert_eq!(kicked_home, 0, "no fresh registration kicked");
        assert_eq!(rep.misplaced, 0);
        assert_eq!(rep.stale, 0);
    }
}

#[cfg(test)]
mod registration_cell_tests {
    use super::*;
    use crate::protocol::{self, ConnVersion, SUB_REGISTER};

    /// A Basestation with Brew login `1000002` serving carrier 1530, with its
    /// telemetry station `bts-2`.
    async fn station() -> (Arc<AppState>, crate::state::ClientId) {
        let state = AppState::for_test();
        let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
        std::mem::forget(rx);
        let id = uuid::Uuid::new_v4();
        state.inner.write().await.clients.insert(id, crate::state::Client {
            tx, mode: crate::state::ClientMode::Basestation, version: ConnVersion::V0,
            version_announced: false, remote_addr: None, client_ip: None, connected_at_ms: 0, username: Some("1000002".into()),
        });
        crate::router::handle_packet(state.clone(), id, protocol::build_service(protocol::SERVICE_BTS_INFO,
            r#"{"mcc":232,"mnc":5,"cells":[{"carrier":1530,"carrier_ext":268,"location_area":1}]}"#)).await;
        state.telemetry.write().await.stations.insert("bts-2".into(), TelemetryBts::new("bts-2".into(), None));
        (state, id)
    }

    async fn brew_register(state: &Arc<AppState>, id: crate::state::ClientId, issi: u32) {
        crate::router::handle_packet(state.clone(), id, protocol::build_subscriber_message(SUB_REGISTER, issi, &[])).await;
        crate::router::handle_packet(state.clone(), id, protocol::build_service(protocol::SERVICE_MS_CELL,
            &format!(r#"{{"issi":{issi},"carrier":1530,"carrier_ext":268}}"#))).await;
    }

    async fn telemetry_register(state: &Arc<AppState>, issi: u32) {
        let ev = serde_json::to_vec(&serde_json::json!({ "MsRegistration": { "issi": issi } })).unwrap();
        handle_event(state, "bts-2", &ev).await;
    }

    async fn logged(state: &Arc<AppState>) -> Vec<(u32, &'static str, Option<String>, Option<u16>)> {
        state.telemetry.read().await.registration_log().into_iter()
            .map(|r| (r.entry.issi, r.entry.kind, r.entry.cell, r.entry.carrier)).collect()
    }

    #[tokio::test]
    async fn cell_reported_after_the_telemetry_registration() {
        let (state, id) = station().await;
        telemetry_register(&state, 7).await;
        assert_eq!(logged(&state).await, vec![(7, "register", None, None)]);
        brew_register(&state, id, 7).await;
        assert_eq!(logged(&state).await, vec![(7, "register", Some("1000002/0".into()), Some(1530))]);
    }

    #[tokio::test]
    async fn cell_reported_before_the_telemetry_registration() {
        let (state, id) = station().await;
        brew_register(&state, id, 7).await;
        telemetry_register(&state, 7).await;
        assert_eq!(logged(&state).await, vec![(7, "register", Some("1000002/0".into()), Some(1530))]);
    }

    #[test]
    fn deregistration_timeout_and_move_away_keep_the_cell_the_radio_left() {
        let mut t = TelemetryState::default();
        t.stations.insert("bts-2".into(), TelemetryBts::new("bts-2".into(), None));
        let bts = t.stations.get_mut("bts-2").unwrap();
        bts.registrations.insert(7);
        bts.push_reg(7, "register");
        let at = bts.recent_regs[0].at_ms;
        t.tag_cell(7, "1000002/1", 1528, at);
        let bts = t.stations.get_mut("bts-2").unwrap();
        bts.push_reg(7, "timeout");
        bts.push_reg(7, "register");
        bts.push_reg(7, "deregister");
        bts.push_reg(9, "deregister");
        t.stations.get_mut("bts-2").unwrap().registrations.insert(7);
        t.take_roamed(7, "bts-3");
        let log = t.registration_log();
        let cell = |issi: u32, kind: &str| log.iter().find(|r| r.entry.issi == issi && r.entry.kind == kind).and_then(|r| r.entry.cell.clone());
        assert_eq!(cell(7, "timeout").as_deref(), Some("1000002/1"));
        assert_eq!(cell(7, "deregister").as_deref(), Some("1000002/1"));
        assert_eq!(cell(7, "roamed").as_deref(), Some("1000002/1"));
        assert_eq!(cell(9, "deregister"), None, "no cell known, none made up");
    }

    #[test]
    fn a_guest_registration_gets_the_cell_reported_for_its_home_issi() {
        let mut t = TelemetryState::default();
        t.stations.insert("bts-2".into(), TelemetryBts::new("bts-2".into(), None));
        let bts = t.stations.get_mut("bts-2").unwrap();
        // Cell reported (by home ISSI) before the telemetry renamed the entry.
        bts.push_reg(15_728_641, "register");
        let now = bts.recent_regs[0].at_ms;
        bts.note_visitor(15_728_641, 2_320_972, now, Some(("1000002/0".into(), 1530)));
        assert_eq!(t.registration_log()[0].entry.cell.as_deref(), Some("1000002/0"));
        // Cell reported after the rename, or for an entry still under the (V)ASSI.
        let bts = t.stations.get_mut("bts-2").unwrap();
        bts.push_reg(15_728_649, "register");
        bts.visitor_home.insert(15_728_649, 2_320_973);
        let at = bts.recent_regs[0].at_ms;
        t.tag_cell(2_320_973, "1000002/1", 1528, at);
        assert_eq!(t.registration_log()[0].entry.cell.as_deref(), Some("1000002/1"));
    }

    #[test]
    fn only_a_recent_registration_without_a_cell_is_tagged() {
        let mut t = TelemetryState::default();
        t.stations.insert("bts-2".into(), TelemetryBts::new("bts-2".into(), None));
        let bts = t.stations.get_mut("bts-2").unwrap();
        bts.push_reg(7, "register");
        bts.push_reg(8, "register");
        bts.push_reg(8, "deregister");
        let at = t.stations["bts-2"].recent_regs[0].at_ms;
        t.tag_cell(7, "1000002/0", 1530, at + crate::carriers::CELL_MATCH_MS + 1);
        t.tag_cell(8, "1000002/0", 1530, at);
        assert!(t.registration_log().iter().all(|r| r.entry.cell.is_none()), "too late, or the newest entry is no registration");
        t.tag_cell(7, "1000002/0", 1530, at);
        t.tag_cell(7, "other/1", 1532, at);
        let log = t.registration_log();
        let seven: Vec<_> = log.iter().filter(|r| r.entry.issi == 7).collect();
        assert_eq!(seven[0].entry.cell.as_deref(), Some("1000002/0"), "the first report wins");
    }
}
