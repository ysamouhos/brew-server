//! Pre-coded status messages (`status-msg`, `[status]`).
//!
//! A radio sends a status with U-STATUS (ETSI TS 100 392-2 V3.10.1 clause
//! 14.7.2.7): a 16 bit number whose meaning the network agrees on (clause
//! 14.8.34, table 14.72). Over Brew it travels as an SDS of 16 bits, which a
//! Basestation cannot tell from 16 bits of user data and sends on as short
//! data. With the extension `status-msg` a Basestation names such an SDS as a
//! status first (`SERVICE_STATUS_MSG`), and this server does the same towards
//! the Basestations that named the capability, so it goes out as D-STATUS
//! (clause 14.7.1.11) there.
//!
//! What a number means is this server's list (`[status] list`): name and
//! colour. The numbers a network may give a meaning to
//! are 0x8000 to 0xEFFF (TCCA TTR 001-01 V7.0.0 clause 11.2, table 11).
//!
//! The same table reserves 0xFE00 "General status acknowledgement" and the
//! error codes 0xFE01 to 0xFE08 (0xFE09 to 0xFE1F for more of them). A
//! Basestation with its own switch on answers the sender of a status with
//! them; this server does it, with `[status] ack`, for what ends here: a
//! status to one of its own addresses, to a group, an emergency request
//! (clause 11.3.4) and a status nobody can take (0xFE05 "Destination not
//! reachable"). Such an answer is itself a status and is never answered.

use crate::state::{AppState, ClientId, ClientMode, Inner};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// Name of the extension in `X-Brew-Extensions` and in a Basestation's capabilities.
pub const CAPABILITY: &str = crate::protocol::EXT_STATUS_MSG;

/// "General status acknowledgement" (TTR 001-01 table 11).
pub const ACK: u16 = 0xFE00;
/// "Destination not reachable" (same table).
pub const NOT_REACHABLE: u16 = 0xFE05;
/// "Emergency" (TS 100 392-2 table 14.72).
pub const EMERGENCY: u16 = 0;
/// "Call back request" and "Urgent call back request" (TTR 001-01 table 11).
pub const CALLBACK: u16 = 0xFEFF;
pub const CALLBACK_URGENT: u16 = 0xFEFC;

/// First and last number a network gives its own meaning to (TTR 001-01 table 11).
pub const USER_MIN: u16 = 0x8000;
pub const USER_MAX: u16 = 0xEFFF;

/// Pseudo connection a status sent from the dashboard enters the router with.
pub const STATUS_CLIENT: ClientId = uuid::Uuid::from_u128(0x7374_6174_7573_4000_8000_0000_0000_0001);

/// How long a `SERVICE_STATUS_MSG` waits for its SDS.
const MARK_TTL: Duration = Duration::from_secs(30);
const HISTORY_MAX: usize = 500;
const SENT_MAX: usize = 100;

/// The answers of the network to a status: acknowledgement and error codes.
pub fn is_answer(value: u16) -> bool { (0xFE00..=0xFE1F).contains(&value) }

/// An SDS-TL short report (TS 100 392-2 table 14.72, clause 29.4.2.3): not a status.
fn is_sds_tl(value: u16) -> bool { (0x7C00..=0x7FFF).contains(&value) }

/// Whether an SDS payload is a status: 16 bits and not an SDS-TL short
/// report (the report of a text SDS goes where the text went).
pub fn is_status(length_bits: u16, data: &[u8]) -> bool {
    length_bits == 16 && data.len() >= 2 && !is_sds_tl(u16::from_be_bytes([data[0], data[1]]))
}

/// What the reserved numbers mean, for the display (TS 100 392-2 table 14.72,
/// TTR 001-01 table 11).
pub fn reserved_name(value: u16) -> Option<&'static str> {
    Some(match value {
        EMERGENCY => "Emergency",
        0x0001 => "Base station fallback",
        ACK => "Acknowledged",
        0xFE01 => "Not acknowledged",
        0xFE02 => "Not authorised",
        0xFE03 => "Unrecognised address",
        0xFE04 => "Destination does not exist",
        NOT_REACHABLE => "Destination not reachable",
        0xFE06 => "Destination not authorised",
        0xFE07 => "Destination busy",
        0xFE08 => "Status value out of range",
        0xFE09..=0xFE1F => "Error",
        0xFEF0 => "Transmit inhibit on",
        0xFEF1 => "Transmit inhibit off",
        CALLBACK_URGENT => "Urgent call back request",
        CALLBACK => "Call back request",
        _ => return None,
    })
}

/// A status a Basestation or this server named, until its SDS comes.
#[derive(Debug, Clone, Copy)]
pub struct Mark {
    pub status: u16,
    /// The sender got its answer already.
    pub acked: bool,
    /// Dispatch means it as the new status of who gets it (only this
    /// server's own sender may say so).
    pub assign: bool,
    pub at: Instant,
}

/// A status a radio sent.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Seen {
    pub issi: u32,
    pub to: u32,
    pub value: u16,
    pub at_ms: u64,
    /// Named as a status by its Basestation (`status-msg`); false: 16 bits
    /// from a station without the extension, taken for a status.
    pub marked: bool,
    /// Not sent by the radio: dispatch sent it from here, to the radio
    /// (which acknowledged it) or to a group an app is on. `to` is then
    /// the sender it came from.
    #[serde(default)]
    pub assigned: bool,
}

/// How far a status sent from the dashboard got.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SentState {
    /// Handed to the Basestation(s). All there is to know when the station
    /// does not answer (its `[status] ack` is off) and for a group.
    Handed,
    /// The radio acknowledged it on layer 2 (the station answered 0xFE00).
    Acknowledged,
    /// The station answered with an error code.
    Failed,
}

/// A status sent from the dashboard.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Sent {
    pub to: u32,
    pub value: u16,
    pub at_ms: u64,
    pub by: Option<String>,
    pub stations: usize,
    /// Apps (Terminal logins that accepted `status-msg`) it was handed to.
    #[serde(default)]
    pub apps: usize,
    /// Radios of those apps it became the status of at once (a status to a
    /// group, which nobody answers).
    #[serde(default)]
    pub assigned: usize,
    pub state: SentState,
    /// The answer of the station, once it came.
    pub answer: Option<u16>,
}

#[derive(Default, Serialize, Deserialize)]
struct Data {
    #[serde(default)]
    last: HashMap<u32, Seen>,
    #[serde(default)]
    history: VecDeque<Seen>,
    #[serde(default)]
    sent: VecDeque<Sent>,
}

/// What the radios last said and what was sent to them. Kept in
/// `<storage>.status` so the last status of a radio outlives a restart.
#[derive(Default)]
pub struct Book {
    path: Option<PathBuf>,
    data: Data,
}

impl Book {
    pub fn load(storage: Option<&Path>) -> Self {
        let path = storage.map(|p| {
            let mut s = p.as_os_str().to_owned();
            s.push(".status");
            PathBuf::from(s)
        });
        let data = path.as_deref().and_then(|p| std::fs::read(p).ok())
            .and_then(|b| serde_json::from_slice(&b).map_err(|e| tracing::warn!(error = %e, "status file unreadable, starting empty")).ok())
            .unwrap_or_default();
        Self { path, data }
    }

    fn save(&self) {
        let Some(path) = &self.path else { return };
        match serde_json::to_string(&self.data) {
            Ok(text) => { if let Err(e) = crate::config::Config::save_atomic(path, &text) { tracing::warn!(error = %e, "writing the status file failed"); } }
            Err(e) => tracing::warn!(error = %e, "status file not written"),
        }
    }

    /// Notes a status. Only a status of the network's own range is how the
    /// radio is now; an emergency or a call back request is an event and
    /// leaves the last status as it was.
    fn seen(&mut self, s: Seen) {
        if (USER_MIN..=USER_MAX).contains(&s.value) { self.data.last.insert(s.issi, s.clone()); }
        self.data.history.push_back(s);
        while self.data.history.len() > HISTORY_MAX { self.data.history.pop_front(); }
        self.save();
    }

    fn sent(&mut self, s: Sent) {
        self.data.sent.push_back(s);
        while self.data.sent.len() > SENT_MAX { self.data.sent.pop_front(); }
        self.save();
    }

    /// The answer `code` of radio `issi`'s station (or of an app itself) to
    /// the newest status sent to it that has none yet. False when there is
    /// none. An acknowledged status of the network's own range is from then
    /// on how the radio is: dispatch assigned it (`sender`) and the radio took
    /// it, so it becomes the radio's last status and goes into the history.
    fn answered(&mut self, issi: u32, code: u16, sender: u32, now_ms: u64) -> bool {
        let Some(s) = self.data.sent.iter_mut().rev().find(|s| s.to == issi && s.answer.is_none()) else { return false };
        s.answer = Some(code);
        s.state = if code == ACK { SentState::Acknowledged } else { SentState::Failed };
        let value = s.value;
        if code == ACK && (USER_MIN..=USER_MAX).contains(&value) {
            // Saves as well.
            self.seen(Seen { issi, to: sender, value, at_ms: now_ms, marked: true, assigned: true });
        } else {
            self.save();
        }
        true
    }

    #[cfg(test)]
    pub fn last(&self, issi: u32) -> Option<&Seen> { self.data.last.get(&issi) }

    /// Forgets the last status of one radio (dispatch reset it); the history stays.
    pub fn reset(&mut self, issi: u32) -> bool {
        let had = self.data.last.remove(&issi).is_some();
        if had { self.save(); }
        had
    }

    /// Forgets the history and what was sent; with `last` also the last status of every radio.
    pub fn clear(&mut self, last: bool) {
        self.data.history.clear();
        self.data.sent.clear();
        if last { self.data.last.clear(); }
        self.save();
    }
}

/// A Basestation that named the capability, or an app (Terminal login) that
/// accepted the extension.
fn capable(inner: &Inner, id: ClientId) -> bool {
    match inner.clients.get(&id).map(|c| c.mode) {
        Some(ClientMode::Basestation) => inner.carriers.info(id).is_some_and(|i| i.capabilities.iter().any(|c| c == CAPABILITY)),
        Some(ClientMode::Terminal) => inner.status_terminals.contains(&id),
        _ => false,
    }
}

/// `assign` is only written when set, so the message stays as it was for
/// every other status.
fn marker(id: &uuid::Uuid, status: u16, acked: bool, assign: bool) -> Vec<u8> {
    let mut m = serde_json::json!({"uuid": id.to_string(), "status": status, "acked": acked});
    if assign { m["assign"] = serde_json::Value::Bool(true); }
    crate::protocol::build_service(crate::protocol::SERVICE_STATUS_MSG, &m.to_string())
}

/// A status dispatch may assign: one of the network's own numbers (TTR
/// 001-01 table 11, 0x8000 to 0xEFFF), not an emergency or a call back request.
fn assignable(value: u16) -> bool { (0x8000..=0xEFFF).contains(&value) }

/// An address this server takes statuses for: the sender of its own statuses
/// and the dispatch addresses of `[status]`. Such an SDS has no station to go
/// to and is not kept for a radio that will never register.
pub fn is_own_address(state: &AppState, issi: u32) -> bool {
    issi != 0 && state.status_cfg.read().is_ok_and(|c| c.sender_issi == issi || c.dispatch_issis.contains(&issi))
}

/// Whether the SDS `id` was named as a status (then it is not kept for a
/// radio that is away: a status says how things are now).
pub fn is_marked(inner: &Inner, id: &uuid::Uuid) -> bool { inner.status_marks.contains_key(id) }

/// `SERVICE_STATUS_MSG`: the SDS with that session, coming next, is a status.
/// Taken from a Basestation, from this server's own sender and from an app
/// (Terminal login) that accepted the extension. An app accepts it by sending
/// the message with an empty object once after its login; from then on it
/// gets the message in front of every status for it.
pub async fn handle_marker(state: &Arc<AppState>, source: ClientId, json: &str) {
    #[derive(Deserialize)]
    struct Msg { uuid: uuid::Uuid, status: u16, #[serde(default)] acked: bool, #[serde(default)] assign: bool }
    let mut inner = state.inner.write().await;
    let mode = inner.clients.get(&source).map(|c| c.mode);
    if mode == Some(ClientMode::Terminal) && serde_json::from_str::<serde_json::Value>(json.trim()).is_ok_and(|v| v.as_object().is_some_and(|o| !o.contains_key("uuid"))) {
        if inner.status_terminals.insert(source) { tracing::info!(%source, "app accepted status-msg"); }
        // The list, also to an app that asks again.
        if let Some(c) = inner.clients.get(&source) { let _ = c.tx.send(list_message(state)); }
        return;
    }
    let known = source == STATUS_CLIENT || mode == Some(ClientMode::Basestation) || inner.status_terminals.contains(&source);
    if !known {
        tracing::debug!(%source, "SERVICE_STATUS_MSG from a login that may not name a status ignored");
        return;
    }
    match serde_json::from_str::<Msg>(json.trim()) {
        Ok(m) => {
            let now = Instant::now();
            inner.status_marks.retain(|_, mark| now.duration_since(mark.at) < MARK_TTL);
            // Only the dashboard assigns: the field of anybody else is dropped.
            inner.status_marks.insert(m.uuid, Mark { status: m.status, acked: m.acked, assign: m.assign && source == STATUS_CLIENT, at: now });
        }
        Err(e) => tracing::warn!(%source, error = %e, json, "malformed status service message"),
    }
}

/// `SERVICE_STATUS_LIST`: what the status numbers mean in this network and
/// the addresses that take a status, for an app to offer and to show.
fn list_message(state: &AppState) -> Vec<u8> {
    let cfg = state.status_cfg.read().map(|c| c.clone()).unwrap_or_default();
    let list: Vec<serde_json::Value> = cfg.list.iter().map(|e| serde_json::json!({"value": e.value, "name": e.name, "color": e.color})).collect();
    let mut dispatch = cfg.dispatch_issis.clone();
    if cfg.sender_issi != 0 && !dispatch.contains(&cfg.sender_issi) { dispatch.push(cfg.sender_issi); }
    crate::protocol::build_service(crate::protocol::SERVICE_STATUS_LIST, &serde_json::json!({"list": list, "dispatch": dispatch}).to_string())
}

/// The list or the addresses changed: every app that accepted the extension
/// gets the new list.
pub async fn list_changed(state: &Arc<AppState>) {
    let msg = list_message(state);
    let inner = state.inner.read().await;
    for id in &inner.status_terminals {
        if let Some(c) = inner.clients.get(id) { let _ = c.tx.send(msg.clone()); }
    }
}

/// For the SDS `id` on its way to `targets`: the message that names it as a
/// status and the targets that understand it (they get it before the header).
pub fn marker_for(inner: &Inner, id: &uuid::Uuid, targets: impl IntoIterator<Item = ClientId>) -> Option<(Vec<u8>, HashSet<ClientId>)> {
    let mark = inner.status_marks.get(id)?;
    let to: HashSet<ClientId> = targets.into_iter().filter(|t| capable(inner, *t)).collect();
    (!to.is_empty()).then(|| (marker(id, mark.status, mark.acked, mark.assign), to))
}

/// The payload of an SDS was routed. `delivered`: it went to at least one
/// connection; `stored`: the SMS Center keeps it. Notes a status and
/// answers the sender where that is this server's part.
pub async fn on_sds(state: &Arc<AppState>, source: ClientId, id: uuid::Uuid, source_issi: u32, destination: u32, length_bits: u16, data: &[u8], delivered: bool, stored: bool) {
    let (mark, source_capable, to_group) = {
        let mut inner = state.inner.write().await;
        (inner.status_marks.remove(&id), capable(&inner, source), inner.group_clients.contains_key(&destination))
    };
    if length_bits != 16 || data.len() < 2 || source_issi == 0 { return; }
    let value = mark.map_or(u16::from_be_bytes([data[0], data[1]]), |m| m.status);
    if is_sds_tl(value) { return; }
    let cfg = state.status_cfg.read().map(|c| c.clone()).unwrap_or_default();
    let now = crate::telemetry::now_ms();
    let own = cfg.sender_issi == destination || cfg.dispatch_issis.contains(&destination);

    // The answer of a station to a status this server sent.
    if is_answer(value) {
        if own {
            let taken = state.status.lock().is_ok_and(|mut b| b.answered(source_issi, value, destination, now));
            tracing::info!(uuid = %id, issi = source_issi, code = format!("0x{value:04X}"), taken, "status: answer of the radio's station");
        }
        return;
    }
    // This server's own status on its way out is not something a radio said.
    if source == STATUS_CLIENT { return; }

    let name = cfg.name_of(value);
    tracing::info!(uuid = %id, issi = source_issi, destination, status = format!("0x{value:04X}"), name = name.as_deref().unwrap_or("-"), marked = mark.is_some(), "status from a radio");
    if let Ok(mut b) = state.status.lock() {
        b.seen(Seen { issi: source_issi, to: destination, value, at_ms: now, marked: mark.is_some(), assigned: false });
    }

    // The answer, where the status ends here. Only towards a station that
    // sends it out as D-STATUS, and never a second one.
    if !cfg.ack || !source_capable || mark.is_some_and(|m| m.acked) { return; }
    let code = if own || to_group || value == EMERGENCY {
        ACK
    } else if !delivered && !stored {
        NOT_REACHABLE
    } else {
        // On its way to a station: that one answers when the radio took it.
        return;
    };
    let answer = uuid::Uuid::new_v4();
    let tx = state.inner.read().await.clients.get(&source).map(|c| c.tx.clone());
    if let Some(tx) = tx {
        tracing::info!(uuid = %id, issi = source_issi, destination, code = format!("0x{code:04X}"), "status answered");
        let _ = tx.send(marker(&answer, code, false, false));
        let _ = tx.send(crate::protocol::build_short_transfer(&answer, destination, source_issi));
        let _ = tx.send(crate::protocol::build_sds_transfer_frame(&answer, 16, &code.to_be_bytes()));
    }
}

/// Why a status cannot be sent from the dashboard.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SendError {
    NoSender,
    BadValue,
    NotRegistered,
    /// Registered, but no station there sends a status as D-STATUS.
    NotCapable,
}

impl SendError {
    pub fn text(self) -> &'static str {
        match self {
            Self::NoSender => "set the sender ISSI first (Settings on the Status page)",
            Self::BadValue => "this number is an answer of the network or an SDS-TL report and cannot be sent as a status",
            Self::NotRegistered => "no radio or group with this number is registered at a Basestation",
            Self::NotCapable => "its Basestation does not send a status as D-STATUS yet (needs the status-msg extension, FlowStation v0.7.5)",
        }
    }
}

/// Where a status sent from the dashboard went.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct SendResult {
    /// Basestations that send it as D-STATUS.
    pub stations: usize,
    /// Apps that accepted `status-msg`.
    pub apps: usize,
    /// Radios of those apps it is the status of from now on (group only).
    pub assigned: usize,
}

/// Sends status `value` to radio or group `to`, from `[status] sender_issi`.
/// It takes the way of any SDS (blacklist, links); the stations that named
/// `status-msg` send it as D-STATUS.
///
/// One of the network's own numbers is meant as the new status of who gets
/// it (`assign` in the message). A radio takes it with its answer 0xFE00.
/// Nobody answers a status to a group (TTR 001-01 clause 11.3), so for the
/// apps on that group the server notes it at once; a radio at a Basestation
/// keeps its own.
pub async fn send(state: &Arc<AppState>, to: u32, value: u16, by: Option<String>) -> Result<SendResult, SendError> {
    let sender = state.status_cfg.read().map(|c| c.sender_issi).unwrap_or(0);
    if sender == 0 { return Err(SendError::NoSender); }
    if is_answer(value) || is_sds_tl(value) { return Err(SendError::BadValue); }
    let assign = assignable(value);
    let (res, app_radios) = {
        let inner = state.inner.read().await;
        let mut targets: HashSet<ClientId> = inner.subscribers.get(&to).map(|s| s.client_id).into_iter().collect();
        let group = inner.group_clients.get(&to);
        if let Some(g) = group { targets.extend(g.iter().copied()); }
        if targets.is_empty() { return Err(SendError::NotRegistered); }
        let able: Vec<ClientId> = targets.iter().copied().filter(|t| capable(&inner, *t)).collect();
        let apps = able.iter().filter(|t| inner.clients.get(t).is_some_and(|c| c.mode == ClientMode::Terminal)).count();
        // The radios of those apps that are on the group.
        let mut radios: Vec<u32> = if assign && group.is_some() {
            inner.subscribers.iter().filter(|(_, s)| s.mode == ClientMode::Terminal && s.groups.contains(&to) && inner.status_terminals.contains(&s.client_id)).map(|(issi, _)| *issi).collect()
        } else {
            Vec::new()
        };
        radios.sort_unstable();
        (SendResult { stations: able.len() - apps, apps, assigned: radios.len() }, radios)
    };
    if res.stations + res.apps == 0 { return Err(SendError::NotCapable); }
    let id = uuid::Uuid::new_v4();
    tracing::info!(uuid = %id, to, status = format!("0x{value:04X}"), by = by.as_deref().unwrap_or("-"), stations = res.stations, apps = res.apps, assigned = res.assigned, "status sent from the dashboard");
    let now = crate::telemetry::now_ms();
    if let Ok(mut b) = state.status.lock() {
        b.sent(Sent { to, value, at_ms: now, by, stations: res.stations, apps: res.apps, assigned: res.assigned, state: SentState::Handed, answer: None });
    }
    crate::router::handle_packet(state.clone(), STATUS_CLIENT, marker(&id, value, false, assign)).await;
    crate::router::handle_packet(state.clone(), STATUS_CLIENT, crate::protocol::build_short_transfer(&id, sender, to)).await;
    crate::router::handle_packet(state.clone(), STATUS_CLIENT, crate::protocol::build_sds_transfer_frame(&id, 16, &value.to_be_bytes())).await;
    if !app_radios.is_empty() {
        if let Ok(mut b) = state.status.lock() {
            for issi in app_radios { b.seen(Seen { issi, to: sender, value, at_ms: now, marked: true, assigned: true }); }
        }
    }
    Ok(res)
}

/// The Status page.
pub async fn snapshot(state: &Arc<AppState>) -> serde_json::Value {
    let cfg = state.status_cfg.read().map(|c| c.clone()).unwrap_or_default();
    let stations = {
        let inner = state.inner.read().await;
        let all: Vec<ClientId> = inner.clients.iter().filter(|(_, c)| c.mode == ClientMode::Basestation).map(|(id, _)| *id).collect();
        (all.iter().filter(|id| capable(&inner, **id)).count(), all.len())
    };
    let named = |s: &Seen| serde_json::json!({"issi": s.issi, "to": s.to, "value": s.value, "at_ms": s.at_ms, "marked": s.marked, "assigned": s.assigned,
        "name": cfg.name_of(s.value), "color": cfg.entry(s.value).map(|e| e.color)});
    let b = state.status.lock().unwrap_or_else(|e| e.into_inner());
    let mut last: Vec<&Seen> = b.data.last.values().collect();
    last.sort_by(|a, b| b.at_ms.cmp(&a.at_ms).then(a.issi.cmp(&b.issi)));
    serde_json::json!({
        "settings": {"ack": cfg.ack, "sender_issi": cfg.sender_issi, "dispatch_issis": cfg.dispatch_issis},
        "list": cfg.list,
        "last": last.into_iter().map(named).collect::<Vec<_>>(),
        "history": b.data.history.iter().rev().map(named).collect::<Vec<_>>(),
        "sent": b.data.sent.iter().rev().map(|s| serde_json::json!({"to": s.to, "value": s.value, "at_ms": s.at_ms, "by": s.by, "stations": s.stations, "apps": s.apps, "assigned": s.assigned,
            "state": s.state, "answer": s.answer, "answer_name": s.answer.and_then(reserved_name), "name": cfg.name_of(s.value)})).collect::<Vec<_>>(),
        "stations_capable": stations.0,
        "stations": stations.1,
        "user_min": USER_MIN,
        "user_max": USER_MAX,
    })
}

/// The last status of every radio, for the map: ISSI → `{value, name, color, at_ms}`.
pub fn last_by_issi(state: &AppState) -> HashMap<u32, serde_json::Value> {
    let cfg = state.status_cfg.read().map(|c| c.clone()).unwrap_or_default();
    let b = state.status.lock().unwrap_or_else(|e| e.into_inner());
    b.data.last.values().map(|s| (s.issi, serde_json::json!({"value": s.value, "name": cfg.name_of(s.value), "color": cfg.entry(s.value).map(|e| e.color), "at_ms": s.at_ms}))).collect()
}

/// The list as CSV: `number,name,colour`, the number in hex as the
/// codeplug tools show it.
pub fn to_csv(list: &[crate::config::StatusEntry]) -> String {
    let mut out = String::from("number,name,colour\n");
    for e in list {
        let name = if e.name.contains([',', '"', '\n']) { format!("\"{}\"", e.name.replace('"', "\"\"")) } else { e.name.clone() };
        out.push_str(&format!("0x{:04X},{},{}\n", e.value, name, e.color.as_str()));
    }
    out
}

/// One CSV line into its fields (quotes doubled inside quoted fields).
fn csv_fields(line: &str) -> Vec<String> {
    let (mut out, mut cur, mut quoted) = (Vec::new(), String::new(), false);
    let mut chars = line.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '"' if quoted && chars.peek() == Some(&'"') => { cur.push('"'); chars.next(); }
            '"' => quoted = !quoted,
            ',' | ';' if !quoted => out.push(std::mem::take(&mut cur)),
            _ => cur.push(c),
        }
    }
    out.push(cur);
    out.into_iter().map(|f| f.trim().to_string()).collect()
}

/// Reads a list from CSV (`,` or `;`; a header line is skipped; the number in
/// hex with `0x` or decimal; the colour may be missing).
pub fn from_csv(text: &str) -> Result<Vec<crate::config::StatusEntry>, String> {
    let mut out = Vec::new();
    for (n, line) in text.lines().enumerate() {
        let line = line.trim().trim_start_matches('\u{feff}');
        if line.is_empty() { continue; }
        let f = csv_fields(line);
        let number = f[0].to_ascii_lowercase();
        let value = match number.strip_prefix("0x") {
            Some(hex) => u16::from_str_radix(hex, 16).ok(),
            None => number.parse::<u16>().ok(),
        };
        let Some(value) = value else {
            if n == 0 { continue; }
            return Err(format!("line {}: {:?} is not a status number", n + 1, f[0]));
        };
        let name = f.get(1).cloned().unwrap_or_default();
        let color = match f.get(2).map(|c| c.to_ascii_lowercase()).as_deref() {
            None | Some("") => crate::config::StatusColor::None,
            Some(c) => crate::config::StatusColor::parse(c).ok_or_else(|| format!("line {}: colour {c:?} (none, green, blue, yellow, red)", n + 1))?,
        };
        out.push(crate::config::StatusEntry { value, name, color });
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::{StatusColor, StatusConfig, StatusEntry};

    #[test]
    fn csv_round_trip_and_what_a_codeplug_export_looks_like() {
        let list = vec![
            StatusEntry { value: 0x8001, name: "Available".into(), color: StatusColor::Green },
            StatusEntry { value: 0x8002, name: "On scene, \"A\"".into(), color: StatusColor::Red },
        ];
        let csv = to_csv(&list);
        assert_eq!(csv, "number,name,colour\n0x8001,Available,green\n0x8002,\"On scene, \"\"A\"\"\",red\n");
        assert_eq!(from_csv(&csv).unwrap(), list);
        // Decimal numbers, semicolons, no header, colour missing.
        assert_eq!(from_csv("32769;Available\n32770;En route;blue;ja\n").unwrap(), vec![
            StatusEntry { value: 0x8001, name: "Available".into(), color: StatusColor::None },
            StatusEntry { value: 0x8002, name: "En route".into(), color: StatusColor::Blue },
        ]);
        assert!(from_csv("number,name\nabc,x\n").unwrap_err().contains("line 2"));
        assert!(from_csv("0x8001,x,pink\n").unwrap_err().contains("colour"));
    }

    #[test]
    fn list_takes_only_the_numbers_a_network_may_name() {
        let entry = |value, name: &str| StatusEntry { value, name: name.into(), color: StatusColor::None };
        let ok = StatusConfig { list: vec![entry(0x8000, "a"), entry(0xEFFF, "b")], ..Default::default() };
        assert!(ok.validate().is_ok());
        for bad in [0x0000, 0x7C00, 0x7FFF, 0xF000, 0xFE00, 0xFEFF] {
            let c = StatusConfig { list: vec![entry(bad, "x")], ..Default::default() };
            assert!(c.validate().is_err(), "0x{bad:04X} is reserved");
        }
        assert!(StatusConfig { list: vec![entry(0x8001, "a"), entry(0x8001, "b")], ..Default::default() }.validate().is_err(), "a number once");
        assert!(StatusConfig { list: vec![entry(0x8001, "")], ..Default::default() }.validate().is_err(), "a name");
        assert!(StatusConfig { sender_issi: 0x100_0000, ..Default::default() }.validate().is_err());
        assert_eq!(ok.name_of(0x8000).as_deref(), Some("a"));
        assert_eq!(ok.name_of(0).as_deref(), Some("Emergency"));
        assert_eq!(ok.name_of(0xFEFF).as_deref(), Some("Call back request"));
        assert_eq!(ok.name_of(0x9000), None);
    }

    use crate::protocol::{self, BrewMessage, CallPayload, SUB_REGISTER};
    use crate::router::handle_packet;
    use crate::protocol::ConnVersion;
    use crate::state::Client;
    use tokio::sync::mpsc;

    type Rx = mpsc::UnboundedReceiver<Vec<u8>>;

    async fn connect(state: &AppState, mode: ClientMode) -> (ClientId, Rx) {
        let (tx, rx) = mpsc::unbounded_channel();
        let id = uuid::Uuid::new_v4();
        state.inner.write().await.clients.insert(id, Client { tx, mode, version: ConnVersion::V0, version_announced: true, remote_addr: None, client_ip: None, connected_at_ms: 0, username: None });
        (id, rx)
    }

    /// What a connection got, in order: `M value acked` for a status marker,
    /// `H source destination` for an SDS header, `F bits hex` for its payload.
    fn got(rx: &mut Rx) -> Vec<String> {
        std::iter::from_fn(|| rx.try_recv().ok()).filter_map(|raw| match protocol::parse(&raw) {
            Ok(BrewMessage::Service(s)) if s.service_type == protocol::SERVICE_STATUS_MSG => {
                let v: serde_json::Value = serde_json::from_str(s.json_data.trim()).unwrap();
                Some(format!("M {:04X} {}{}", v["status"].as_u64().unwrap(), v["acked"].as_bool().unwrap(), if v["assign"] == true { " assign" } else { "" }))
            }
            Ok(BrewMessage::CallControl(cc)) => match cc.payload {
                CallPayload::ShortTransfer { source, destination } => Some(format!("H {source} {destination}")),
                _ => None,
            },
            Ok(BrewMessage::Frame(f)) if f.frame_type == protocol::FRAME_SDS_TRANSFER => {
                Some(format!("F {} {}", f.length_bits, f.data.iter().map(|b| format!("{b:02X}")).collect::<String>()))
            }
            _ => None,
        }).collect()
    }

    /// Ten Basestations (0 to 7 with `status-msg`, 8 and 9 without) with 25
    /// radios 7000 to 7024, radio n on station n % 10. Group 500 has radios
    /// on stations 1, 2 and 8.
    async fn network() -> (Arc<AppState>, Vec<ClientId>, Vec<Rx>) {
        let state = AppState::for_test();
        let (mut ids, mut rxs) = (Vec::new(), Vec::new());
        for n in 0..10u16 {
            let (id, rx) = connect(&state, ClientMode::Basestation).await;
            let caps: &[&str] = if n < 8 { &["handover-v1", CAPABILITY] } else { &["handover-v1"] };
            handle_packet(state.clone(), id, protocol::build_service(protocol::SERVICE_BTS_INFO, &serde_json::json!({
                "mcc": 232, "mnc": 5, "capabilities": caps, "cells": [{"carrier": 1500 + n, "carrier_ext": 268, "location_area": n + 1}],
            }).to_string())).await;
            ids.push(id);
            rxs.push(rx);
        }
        for n in 0..25u32 {
            handle_packet(state.clone(), ids[(n % 10) as usize], protocol::build_subscriber_message(SUB_REGISTER, 7000 + n, &[])).await;
            if matches!(n, 1 | 2 | 8) {
                handle_packet(state.clone(), ids[(n % 10) as usize], protocol::build_subscriber_message(protocol::SUB_AFFILIATE, 7000 + n, &[500])).await;
            }
        }
        for rx in &mut rxs { got(rx); }
        (state, ids, rxs)
    }

    /// A status as a Basestation with the extension sends it (`mark`: the
    /// `acked` of its marker), or as 16 bits without a marker.
    async fn status(state: &Arc<AppState>, from: ClientId, src: u32, dst: u32, value: u16, mark: Option<bool>) {
        let id = uuid::Uuid::new_v4();
        if let Some(acked) = mark { handle_packet(state.clone(), from, marker(&id, value, acked, false)).await; }
        handle_packet(state.clone(), from, protocol::build_short_transfer(&id, src, dst)).await;
        handle_packet(state.clone(), from, protocol::build_sds_transfer_frame(&id, 16, &value.to_be_bytes())).await;
    }

    fn set(state: &AppState, f: impl FnOnce(&mut StatusConfig)) { f(&mut state.status_cfg.write().unwrap()); }

    /// A status stays a status towards the stations that know the extension,
    /// and is plain 16 bits for the others, as before. The server notes what
    /// the radio said. With `[status] ack` off it answers nothing.
    #[tokio::test]
    async fn status_is_named_to_the_stations_that_know_it() {
        let (state, st, mut rx) = network().await;
        set(&state, |c| c.ack = false);
        set(&state, |c| c.list = vec![StatusEntry { value: 0x8001, name: "Available".into(), color: StatusColor::Green }]);
        status(&state, st[0], 7000, 7001, 0x8001, Some(false)).await;
        assert_eq!(got(&mut rx[1]), ["M 8001 false", "H 7000 7001", "F 16 8001"]);
        status(&state, st[0], 7000, 7008, 0x8001, Some(false)).await;
        assert_eq!(got(&mut rx[8]), ["H 7000 7008", "F 16 8001"], "a station without the extension gets the SDS alone");
        // The marker of the station that answered the sender travels on as it is.
        status(&state, st[0], 7000, 7002, 0, Some(true)).await;
        assert_eq!(got(&mut rx[2]), ["M 0000 true", "H 7000 7002", "F 16 0000"]);
        // 16 bits from a station without the extension: passed on as before, shown as a status.
        status(&state, st[9], 7009, 7001, 0x8001, None).await;
        assert_eq!(got(&mut rx[1]), ["H 7009 7001", "F 16 8001"]);
        // To a group: every other station with members, each in its way.
        status(&state, st[0], 7000, 500, 0x8001, Some(false)).await;
        assert_eq!(got(&mut rx[1]), ["M 8001 false", "H 7000 500", "F 16 8001"]);
        assert_eq!(got(&mut rx[2]), ["M 8001 false", "H 7000 500", "F 16 8001"]);
        assert_eq!(got(&mut rx[8]), ["H 7000 500", "F 16 8001"]);
        assert!(got(&mut rx[0]).is_empty() && got(&mut rx[9]).is_empty(), "nothing goes back while [status] ack is off");

        let snap = snapshot(&state).await;
        assert_eq!((snap["stations_capable"].as_u64(), snap["stations"].as_u64()), (Some(8), Some(10)));
        let last = snap["last"].as_array().unwrap();
        assert_eq!(last.len(), 2, "the emergency request is in the history only");
        let of = |issi: u64| last.iter().find(|l| l["issi"] == issi).unwrap().clone();
        assert_eq!((of(7000)["value"].as_u64(), of(7000)["name"].as_str(), of(7000)["color"].as_str(), of(7000)["marked"].as_bool()), (Some(0x8001), Some("Available"), Some("green"), Some(true)));
        assert_eq!(of(7009)["marked"], false);
        assert_eq!(snap["history"].as_array().unwrap().len(), 5);
        assert_eq!(snap["history"][2]["name"], "Emergency", "newest first; a reserved number has its name");
        assert!(state.inner.read().await.status_marks.is_empty(), "every marker was used up");
    }

    /// A marker from an app login is not taken, a marker in front of anything
    /// but 16 bits names no status, and an SDS-TL short report is not a status.
    #[tokio::test]
    async fn only_a_station_names_a_status_and_only_16_bits_are_one() {
        let (state, st, mut rx) = network().await;
        let (app, _app_rx) = connect(&state, ClientMode::Terminal).await;
        status(&state, app, 7000, 7001, 0x8001, Some(false)).await;
        assert_eq!(got(&mut rx[1]), ["H 7000 7001", "F 16 8001"]);
        let id = uuid::Uuid::new_v4();
        handle_packet(state.clone(), st[0], marker(&id, 0x8001, false, false)).await;
        handle_packet(state.clone(), st[0], protocol::build_short_transfer(&id, 7000, 7001)).await;
        handle_packet(state.clone(), st[0], protocol::build_sds_transfer_frame(&id, 48, &[0x82, 0x00, 0x01, 0x01, b'h', b'i'])).await;
        status(&state, st[0], 7000, 7001, 0x7C01, None).await;
        handle_packet(state.clone(), st[0], protocol::build_service(protocol::SERVICE_STATUS_MSG, "{\"uuid\":7}")).await;
        let snap = snapshot(&state).await;
        let history: Vec<u64> = snap["history"].as_array().unwrap().iter().map(|h| h["value"].as_u64().unwrap()).collect();
        assert_eq!(history, [0x8001], "only the 16 bits the app's radio sent count as a status");
        assert!(state.inner.read().await.status_marks.is_empty());
    }

    /// An app (Terminal login) that accepted the extension with `{}` gets a
    /// status named like a station does and may name its own; an app that
    /// did not accept gets the 16 bits alone, as before.
    #[tokio::test]
    async fn an_app_that_accepted_gets_and_names_a_status() {
        let (state, st, mut rx) = network().await;
        let (app, mut app_rx) = connect(&state, ClientMode::Terminal).await;
        let (old, mut old_rx) = connect(&state, ClientMode::Terminal).await;
        for (id, issi) in [(app, 7100u32), (old, 7101)] {
            handle_packet(state.clone(), id, protocol::build_subscriber_message(SUB_REGISTER, issi, &[])).await;
        }
        handle_packet(state.clone(), app, protocol::build_service(protocol::SERVICE_STATUS_MSG, "{}")).await;
        for rx in &mut rx { got(rx); }
        got(&mut app_rx); got(&mut old_rx);

        status(&state, st[0], 7000, 7100, 0x8001, Some(false)).await;
        assert_eq!(got(&mut app_rx), ["M 8001 false", "H 7000 7100", "F 16 8001"]);
        status(&state, st[0], 7000, 7101, 0x8001, Some(false)).await;
        assert_eq!(got(&mut old_rx), ["H 7000 7101", "F 16 8001"]);

        status(&state, app, 7100, 7001, 0x8002, Some(false)).await;
        assert_eq!(got(&mut rx[1]), ["M 8002 false", "H 7100 7001", "F 16 8002"], "the radio's station sends it as D-STATUS");
        status(&state, old, 7101, 7001, 0x8002, Some(false)).await;
        assert_eq!(got(&mut rx[1]), ["H 7101 7001", "F 16 8002"], "an app that did not accept names nothing");

        // The app is answered like a station, and may be sent a status from the dashboard.
        set(&state, |c| { c.ack = true; c.sender_issi = 9000; });
        status(&state, app, 7100, 9000, 0x8001, Some(false)).await;
        assert_eq!(got(&mut app_rx), ["M FE00 false", "H 9000 7100", "F 16 FE00"]);
        assert_eq!(send(&state, 7100, 0x8003, None).await, Ok(SendResult { stations: 0, apps: 1, assigned: 0 }));
        assert_eq!(got(&mut app_rx), ["M 8003 false assign", "H 9000 7100", "F 16 8003"]);
        assert_eq!(send(&state, 7101, 0x8003, None).await, Err(SendError::NotCapable));

        // The list reaches the app on its accept and on every change, never an app that did not accept.
        set(&state, |c| c.list = vec![StatusEntry { value: 0x8001, name: "Available".into(), color: StatusColor::Green }]);
        list_changed(&state).await;
        let lists = |rx: &mut Rx| -> Vec<serde_json::Value> {
            std::iter::from_fn(|| rx.try_recv().ok()).filter_map(|raw| match protocol::parse(&raw) {
                Ok(BrewMessage::Service(s)) if s.service_type == protocol::SERVICE_STATUS_LIST => serde_json::from_str(s.json_data.trim()).ok(),
                _ => None,
            }).collect()
        };
        assert_eq!(lists(&mut app_rx), [serde_json::json!({"list": [{"value": 0x8001, "name": "Available", "color": "green"}], "dispatch": [9000]})]);
        handle_packet(state.clone(), app, protocol::build_service(protocol::SERVICE_STATUS_MSG, "{}")).await;
        assert_eq!(lists(&mut app_rx).len(), 1, "asking again brings the list again");
        assert!(lists(&mut old_rx).is_empty());
        assert!(lists(&mut rx[0]).is_empty(), "a station gets no list");

        state.cleanup_client(app).await;
        assert!(state.inner.read().await.status_terminals.is_empty());
    }

    /// `[status] ack`: the server answers what ends here. A status to one of
    /// its own addresses, to a group and an emergency request get 0xFE00
    /// from the called address (TTR 001-01 clause 11.3), a status nobody can
    /// take gets 0xFE05. Never twice, never for an answer, never towards a
    /// station that would send the answer as short data, and never for a
    /// status on its way to a radio (its station answers).
    #[tokio::test]
    async fn server_answers_what_ends_here() {
        let (state, st, mut rx) = network().await;
        set(&state, |c| { c.ack = true; c.dispatch_issis = vec![9000]; });
        status(&state, st[0], 7000, 9000, 0x8001, Some(false)).await;
        assert_eq!(got(&mut rx[0]), ["M FE00 false", "H 9000 7000", "F 16 FE00"]);
        status(&state, st[0], 7000, 500, 0x8001, Some(false)).await;
        assert_eq!(got(&mut rx[0]), ["M FE00 false", "H 500 7000", "F 16 FE00"]);
        status(&state, st[0], 7000, 8, 0, Some(false)).await;
        assert_eq!(got(&mut rx[0]), ["M FE00 false", "H 8 7000", "F 16 FE00"], "an emergency request shall be acknowledged");
        status(&state, st[0], 7000, 7999, 0x8001, Some(false)).await;
        assert_eq!(got(&mut rx[0]), ["M FE05 false", "H 7999 7000", "F 16 FE05"]);

        for rx in &mut rx { got(rx); }
        status(&state, st[0], 7000, 500, 0x8001, Some(true)).await;
        status(&state, st[0], 7000, 8, 0, Some(true)).await;
        assert!(got(&mut rx[0]).is_empty(), "its own cell answered already");
        status(&state, st[0], 7000, 7001, 0x8001, Some(false)).await;
        assert!(got(&mut rx[0]).is_empty(), "on its way to a radio: that station answers");
        status(&state, st[0], 7000, 7999, 0xFE05, Some(false)).await;
        status(&state, st[0], 7000, 9000, 0xFE00, Some(false)).await;
        assert!(got(&mut rx[0]).is_empty(), "an answer is never answered");
        status(&state, st[9], 7009, 9000, 0x8001, None).await;
        status(&state, st[9], 7009, 7999, 0x8001, None).await;
        assert!(got(&mut rx[9]).is_empty(), "a station without the extension would send the answer as short data");
        assert!(state.sms_center.snapshot().messages.is_empty());
    }

    /// A status for an own address or a radio that is away is not kept by the
    /// Status page: it says how things are now.
    #[tokio::test]
    async fn a_status_is_not_stored_for_later() {
        let mut c = crate::config::Config::default();
        c.storage.enabled = false;
        c.sms_center.enabled = true;
        c.sms_center.only_known_destinations = false;
        let file = std::env::temp_dir().join(format!("brew-status-test-{}.json", uuid::Uuid::new_v4()));
        c.sms_center.path = file.to_string_lossy().into_owned().into();
        c.status.dispatch_issis = vec![9000];
        let state = Arc::new(AppState::new(c, "test.toml".into()).0);
        let (st, mut rx) = connect(&state, ClientMode::Basestation).await;
        handle_packet(state.clone(), st, protocol::build_service(protocol::SERVICE_BTS_INFO, &serde_json::json!({
            "mcc": 232, "mnc": 5, "capabilities": [CAPABILITY], "cells": [{"carrier": 1500, "carrier_ext": 268, "location_area": 1}],
        }).to_string())).await;
        handle_packet(state.clone(), st, protocol::build_subscriber_message(SUB_REGISTER, 7000, &[])).await;
        status(&state, st, 7000, 9000, 0x8001, Some(false)).await;
        status(&state, st, 7000, 9000, 0x8001, None).await;
        status(&state, st, 7000, 7999, 0x8001, Some(false)).await;
        assert!(state.sms_center.snapshot().messages.is_empty());
        // 16 bits nobody named a status, to a radio that is away, are kept as before.
        status(&state, st, 7000, 7999, 0x8001, None).await;
        assert_eq!(state.sms_center.snapshot().messages.len(), 1);
        let _ = std::fs::remove_file(&file);
        got(&mut rx);
    }

    /// A status sent from the dashboard goes out as a status from the sender
    /// ISSI; the answer of the radio's station (0xFE00 once the radio
    /// acknowledged it on layer 2, an error code otherwise) is matched to it
    /// and is not taken for something the radio said. Once acknowledged it is
    /// the status of the radio.
    #[tokio::test]
    async fn status_from_the_dashboard_and_the_answer_of_the_station() {
        let (state, st, mut rx) = network().await;
        assert_eq!(send(&state, 7001, 0x8002, None).await, Err(SendError::NoSender));
        set(&state, |c| c.sender_issi = 9000);
        assert_eq!(send(&state, 7001, 0xFE00, None).await, Err(SendError::BadValue));
        assert_eq!(send(&state, 123, 0x8002, None).await, Err(SendError::NotRegistered));
        assert_eq!(send(&state, 7008, 0x8002, None).await, Err(SendError::NotCapable));
        let to = |stations| Ok(SendResult { stations, apps: 0, assigned: 0 });
        assert_eq!(send(&state, 7001, 0x8002, Some("dispatch".into())).await, to(1));
        assert_eq!(got(&mut rx[1]), ["M 8002 false assign", "H 9000 7001", "F 16 8002"]);
        assert_eq!(send(&state, 7003, 0x8002, None).await, to(1));
        assert_eq!(send(&state, 500, 0x8003, None).await, to(2), "a group: the stations with members that know the extension");
        assert_eq!(got(&mut rx[2]), ["M 8003 false assign", "H 9000 500", "F 16 8003"]);
        assert_eq!(got(&mut rx[8]), ["H 9000 500", "F 16 8003"]);

        for rx in &mut rx { got(rx); }
        status(&state, st[1], 7001, 9000, ACK, Some(false)).await;
        status(&state, st[3], 7003, 9000, NOT_REACHABLE, Some(false)).await;
        let snap = snapshot(&state).await;
        let sent = snap["sent"].as_array().unwrap();
        let line = |n: usize| (sent[n]["to"].as_u64().unwrap(), sent[n]["state"].as_str().unwrap().to_string(), sent[n]["answer_name"].as_str().map(str::to_string));
        assert_eq!(line(0), (500, "handed".into(), None));
        assert_eq!(line(1), (7003, "failed".into(), Some("Destination not reachable".into())));
        assert_eq!(line(2), (7001, "acknowledged".into(), Some("Acknowledged".into())));
        assert_eq!(sent[2]["by"], "dispatch");
        // The acknowledged one is the radio's status from now on; the failed one and the group change nothing.
        let last = snap["last"].as_array().unwrap();
        assert_eq!(last.len(), 1);
        assert_eq!((last[0]["issi"].as_u64(), last[0]["value"].as_u64(), last[0]["to"].as_u64(), last[0]["assigned"].as_bool()), (Some(7001), Some(0x8002), Some(9000), Some(true)));
        assert_eq!(snap["history"].as_array().unwrap().len(), 1);
        assert_eq!(last_by_issi(&state).get(&7001).and_then(|s| s["value"].as_u64()), Some(0x8002), "the map shows it");
        assert_eq!((got(&mut rx[1]), got(&mut rx[3])), (Vec::<String>::new(), Vec::<String>::new()));
    }

    /// A status from the dashboard to a group is the status of the apps on
    /// that group at once: nobody answers a group status. Radios at a
    /// Basestation keep theirs, and so does an app that did not accept the
    /// extension or is not on the group. Only the dashboard can assign.
    #[tokio::test]
    async fn a_group_status_from_the_dashboard_is_the_status_of_the_apps_on_the_group() {
        let (state, st, mut rx) = network().await;
        set(&state, |c| c.sender_issi = 9000);
        let mut apps = Vec::new();
        for (issi, group, accepts) in [(7100u32, Some(500u32), true), (7101, Some(500), true), (7102, None, true), (7103, Some(500), false)] {
            let (id, rx) = connect(&state, ClientMode::Terminal).await;
            handle_packet(state.clone(), id, protocol::build_subscriber_message(SUB_REGISTER, issi, &[])).await;
            if let Some(g) = group { handle_packet(state.clone(), id, protocol::build_subscriber_message(protocol::SUB_AFFILIATE, issi, &[g])).await; }
            if accepts { handle_packet(state.clone(), id, protocol::build_service(protocol::SERVICE_STATUS_MSG, "{}")).await; }
            apps.push((id, rx));
        }
        for rx in &mut rx { got(rx); }
        for (_, rx) in &mut apps { got(rx); }

        assert_eq!(send(&state, 500, 0x8003, Some("dispatch".into())).await, Ok(SendResult { stations: 2, apps: 2, assigned: 2 }));
        assert_eq!(got(&mut apps[0].1), ["M 8003 false assign", "H 9000 500", "F 16 8003"]);
        assert_eq!(got(&mut apps[1].1), ["M 8003 false assign", "H 9000 500", "F 16 8003"]);
        assert!(got(&mut apps[2].1).is_empty(), "not on the group");
        assert_eq!(got(&mut apps[3].1), ["H 9000 500", "F 16 8003"], "an app that did not accept gets 16 bits and keeps its status");
        let snap = snapshot(&state).await;
        let last = snap["last"].as_array().unwrap();
        let mut who: Vec<_> = last.iter().map(|l| (l["issi"].as_u64().unwrap(), l["value"].as_u64().unwrap(), l["to"].as_u64().unwrap(), l["assigned"].as_bool().unwrap())).collect();
        who.sort_unstable();
        assert_eq!(who, [(7100, 0x8003, 9000, true), (7101, 0x8003, 9000, true)], "the radios 7001, 7002 and 7008 on the group keep their own");
        assert_eq!(snap["history"].as_array().unwrap().len(), 2);
        let sent = &snap["sent"].as_array().unwrap()[0];
        assert_eq!((sent["stations"].as_u64(), sent["apps"].as_u64(), sent["assigned"].as_u64(), sent["state"].as_str()), (Some(2), Some(2), Some(2), Some("handed")));
        assert_eq!(last_by_issi(&state).get(&7100).and_then(|s| s["value"].as_u64()), Some(0x8003), "the map shows it");

        // A call back request or an emergency is never somebody's status.
        assert_eq!(send(&state, 500, CALLBACK, None).await, Ok(SendResult { stations: 2, apps: 2, assigned: 0 }));
        assert_eq!(got(&mut apps[0].1), [format!("M {CALLBACK:04X} false"), "H 9000 500".into(), format!("F 16 {CALLBACK:04X}")]);
        assert_eq!(snapshot(&state).await["last"].as_array().unwrap().len(), 2);

        // A dispatcher on a radio or an app cannot assign: the field is dropped, nothing is noted for the others.
        for rx in &mut rx { got(rx); }
        let id = uuid::Uuid::new_v4();
        handle_packet(state.clone(), apps[1].0, protocol::build_service(protocol::SERVICE_STATUS_MSG, &serde_json::json!({"uuid": id.to_string(), "status": 0x8004, "acked": false, "assign": true}).to_string())).await;
        handle_packet(state.clone(), apps[1].0, protocol::build_short_transfer(&id, 7101, 500)).await;
        handle_packet(state.clone(), apps[1].0, protocol::build_sds_transfer_frame(&id, 16, &0x8004u16.to_be_bytes())).await;
        assert_eq!(got(&mut apps[0].1), ["M 8004 false", "H 7101 500", "F 16 8004"]);
        let snap = snapshot(&state).await;
        let of = |issi: u64| snap["last"].as_array().unwrap().iter().find(|l| l["issi"] == issi).map(|l| (l["value"].as_u64().unwrap(), l["assigned"].as_bool().unwrap()));
        assert_eq!((of(7100), of(7101)), (Some((0x8003, true)), Some((0x8004, false))), "7101 said it itself, 7100 keeps what dispatch set");
        let _ = st;
    }

    #[test]
    fn book_keeps_the_last_status_and_matches_answers() {
        let mut b = Book::default();
        let seen = |issi, value, at_ms| Seen { issi, to: 9000, value, at_ms, marked: true, assigned: false };
        b.seen(seen(1, 0x8001, 10));
        b.seen(seen(2, 0x8002, 20));
        b.seen(seen(1, 0x8003, 30));
        b.seen(seen(1, CALLBACK, 40));
        b.seen(seen(1, EMERGENCY, 50));
        assert_eq!(b.last(1).map(|s| s.value), Some(0x8003), "a call back request or an emergency is not how the radio is now");
        assert_eq!(b.data.history.len(), 5);
        b.data.history.clear();
        b.seen(seen(2, 0x8002, 60));
        b.seen(seen(2, 0x8002, 61));
        b.seen(seen(2, 0x8002, 62));
        for n in 0..(HISTORY_MAX as u64 + 5) { b.seen(seen(3, 0x8004, 100 + n)); }
        assert_eq!(b.data.history.len(), HISTORY_MAX);

        let sent = |to, at_ms| Sent { to, value: 0x8005, at_ms, by: None, stations: 1, apps: 0, assigned: 0, state: SentState::Handed, answer: None };
        b.sent(sent(7, 1));
        b.sent(sent(7, 2));
        b.sent(sent(8, 3));
        assert!(b.answered(7, ACK, 9000, 500), "the newest one to that radio");
        let l = b.last(7).unwrap();
        assert_eq!((l.value, l.to, l.at_ms, l.assigned), (0x8005, 9000, 500, true), "an acknowledged status from dispatch is the radio's status now");
        assert!(b.data.history.back().is_some_and(|h| h.assigned && h.issi == 7));
        assert_eq!(b.data.sent.iter().map(|s| s.state).collect::<Vec<_>>(), [SentState::Handed, SentState::Acknowledged, SentState::Handed]);
        assert!(b.answered(8, NOT_REACHABLE, 9000, 501));
        assert!(b.last(8).is_none(), "a status that did not arrive changes nothing");
        assert_eq!(b.data.sent[2].state, SentState::Failed);
        assert!(!b.answered(9, ACK, 9000, 502), "nothing was sent to that radio");
        b.sent(Sent { to: 7, value: CALLBACK, at_ms: 4, by: None, stations: 1, apps: 0, assigned: 0, state: SentState::Handed, answer: None });
        assert!(b.answered(7, ACK, 9000, 503));
        assert_eq!(b.last(7).map(|s| s.value), Some(0x8005), "an acknowledged call back request is not a status of the radio");
        // Reset of one radio: only its last status goes, the history stays.
        let radio = 7;
        let (others, hist) = (b.data.last.len() - 1, b.data.history.len());
        assert!(b.reset(radio));
        assert!(b.last(radio).is_none() && b.data.last.len() == others && b.data.history.len() == hist);
        assert!(!b.reset(radio), "nothing left to reset");
        b.clear(false);
        assert!(b.data.history.is_empty() && b.data.sent.is_empty() && b.last(1).is_some());
        b.clear(true);
        assert!(b.last(1).is_none());
    }
}
