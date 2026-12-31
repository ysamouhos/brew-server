//! Active emergencies: Basestation emergency alarms (telemetry) and live
//! emergency calls (priority 15) on the Brew channel, as one list. It feeds the
//! dashboard ribbon, the red marker on the MS map and -- pushed as a
//! `SERVICE_EMERGENCY` message -- every connected Tetra Dispatch console.

use crate::protocol;
use crate::state::AppState;
use std::sync::Arc;
use std::time::{Duration, Instant};

/// One active emergency.
#[derive(Debug, Clone, serde::Serialize)]
pub struct Emergency {
    pub issi: u32,
    /// Group or called ISSI of an emergency call; `None` for a Basestation alarm
    /// whose radio is not in a call.
    pub destination: Option<u32>,
    /// Basestation that reported the alarm (telemetry); `None` for a call.
    pub bts: Option<String>,
    /// "alarm" (Basestation telemetry), "call" (priority-15 call on the Brew
    /// channel) or "held" (neither right now, but the radio made no ordinary
    /// call since, see `Hold`).
    pub kind: &'static str,
    pub blacklisted: bool,
    /// The emergency belongs to another server (federation): it is ended
    /// there, the dashboard offers no "End emergency" for it.
    pub remote: bool,
    /// Dispatch ended it ("End emergency") and the radio made no ordinary call since.
    pub ended: bool,
}

/// An emergency kept in the list after its alarm and its call are over. A
/// radio stays in its emergency mode until its user leaves it, and nothing
/// on the air interface tells when (TS 100 392-2 V3.10.1 has the pre-coded
/// status 0 "Emergency", clause 14.8.34, and call priority 15, clause 14.8.12,
/// but no message that ends either). So a radio at a Basestation stays an
/// emergency here until its next ordinary call (priority below 15), until an
/// operator dismisses it, or `HOLD_MAX_MS` after its last alarm or emergency call.
#[derive(Debug, Clone, Default)]
pub struct Hold {
    /// Last alarm or emergency call seen (ms, `telemetry::now_ms`).
    pub last_ms: u64,
    /// Called group or ISSI of its last emergency call.
    pub destination: Option<u32>,
    /// Basestation of the radio, as far as known.
    pub bts: Option<String>,
    /// Dispatch ended it with "End emergency".
    pub ended: bool,
    /// When dispatch last ended it (ms, `telemetry::now_ms`); kept across the
    /// radio's further emergency calls, 0 again with a new alarm.
    pub ended_ms: u64,
}

/// How long a held emergency stays without a new alarm or emergency call.
pub const HOLD_MAX_MS: u64 = 4 * 3600 * 1000;

/// A call starts (GROUP_TX or an individual setup) with `priority` as its
/// station sent it. From a radio at a Basestation an emergency call opens (or
/// refreshes) the hold, an ordinary call ends it. An over on a group another
/// radio holds an emergency on is an answer to that emergency, not one of its
/// own: it opens no hold (an alarm of the radio still does, see `track`).
pub fn note_call(inner: &mut crate::state::Inner, source: crate::state::ClientId, issi: u32, destination: u32, priority: u8) {
    if inner.clients.get(&source).map(|c| c.mode) != Some(crate::state::ClientMode::Basestation) { return; }
    if priority < crate::router::EMERGENCY_PRIORITY {
        if inner.emergency_holds.remove(&issi).is_some() {
            tracing::info!(issi, destination, "emergency over: the radio made an ordinary call");
        }
        return;
    }
    let now = crate::telemetry::now_ms();
    if let Some(h) = inner.emergency_holds.get_mut(&issi) {
        h.last_ms = now;
        h.destination = Some(destination);
        h.ended = false;
        return;
    }
    if inner.emergency_holds.iter().any(|(i, h)| *i != issi && h.destination == Some(destination)) { return; }
    tracing::info!(issi, destination, "emergency call: held until the radio's next ordinary call");
    inner.emergency_holds.insert(issi, Hold { last_ms: now, destination: Some(destination), bts: None, ended: false, ended_ms: 0 });
}

/// Keeps the holds current, once a second: an alarm a Basestation newly
/// reports opens one (only the new alarm, so an ordinary call during the
/// rest of an alarm is not undone), a running alarm or emergency call
/// refreshes it, and one older than `HOLD_MAX_MS` goes.
pub async fn track(state: &Arc<AppState>, seen: &mut std::collections::HashSet<u32>) {
    let (alarms, stations): (std::collections::HashMap<u32, String>, std::collections::HashMap<u32, String>) = {
        let t = state.telemetry.read().await;
        let alarms = t.stations.values().flat_map(|s| s.emergencies.iter().map(|i| (*i, s.id.clone()))).collect();
        (alarms, t.last_registration.clone())
    };
    let now = crate::telemetry::now_ms();
    let mut inner = state.inner.write().await;
    for (issi, bts) in &alarms {
        if seen.contains(issi) { continue; }
        let h = inner.emergency_holds.entry(*issi).or_default();
        h.bts = Some(bts.clone());
        h.ended = false;
        h.ended_ms = 0;
        tracing::info!(issi, bts = %bts, "emergency alarm: held until the radio's next ordinary call");
    }
    *seen = alarms.keys().copied().collect();
    let calling: std::collections::HashSet<u32> = inner.calls.values()
        .filter(|c| c.priority >= crate::router::EMERGENCY_PRIORITY).map(|c| c.source_issi).collect();
    for (issi, h) in inner.emergency_holds.iter_mut() {
        if alarms.contains_key(issi) || calling.contains(issi) || h.last_ms == 0 { h.last_ms = now; }
        if h.bts.is_none() { h.bts = stations.get(issi).cloned(); }
    }
    // `[emergency] ended_minutes`: one that dispatch ended goes that long
    // after "End emergency" and after its last emergency call. A PTT in the
    // radio's emergency mode is an emergency call again (`ended` is taken
    // back) and only starts the time over; a new alarm (the emergency key
    // again) is a new emergency without a run-out.
    let ended_ms = state.emergency_cfg.read().map(|c| c.ended_minutes).unwrap_or(0) as u64 * 60_000;
    inner.emergency_holds.retain(|issi, h| {
        if h.ended_ms != 0 && ended_ms > 0 && now.saturating_sub(h.ended_ms.max(h.last_ms)) >= ended_ms {
            tracing::info!(issi, "held emergency dropped: ended by dispatch, time after End emergency and its last emergency call is over");
            return false;
        }
        let keep = now.saturating_sub(h.last_ms) < HOLD_MAX_MS;
        if !keep { tracing::info!(issi, "held emergency dropped: no alarm or emergency call for a long time"); }
        keep
    });
}

/// `SERVICE_EMERGENCY_END` (`emergency-end`): a Basestation reports that the
/// user of a radio registered over it ended the emergency at the radio. The
/// held emergency of that radio goes at once instead of waiting for its next
/// ordinary call. From any other login, or for a radio that is not registered
/// over that connection, the message is ignored.
pub async fn handle_end(state: &Arc<AppState>, source: crate::state::ClientId, json: &str) {
    let mut inner = state.inner.write().await;
    if inner.clients.get(&source).map(|c| c.mode) != Some(crate::state::ClientMode::Basestation) {
        tracing::debug!(%source, "SERVICE_EMERGENCY_END from a login that is not a Basestation ignored");
        return;
    }
    let issi = serde_json::from_str::<serde_json::Value>(json.trim()).ok()
        .and_then(|v| v.get("issi").and_then(|i| i.as_u64())).and_then(|i| u32::try_from(i).ok());
    let Some(issi) = issi else {
        tracing::warn!(%source, json, "malformed emergency end service message");
        return;
    };
    if !inner.subscribers.get(&issi).is_some_and(|s| s.client_id == source) {
        tracing::warn!(%source, issi, "SERVICE_EMERGENCY_END for an ISSI not registered over this connection");
        return;
    }
    let held = inner.emergency_holds.remove(&issi).is_some();
    tracing::info!(%source, issi, held, "emergency over: ended at the radio");
}

/// An operator takes a held emergency off the list ("Dismiss"). True when there was one.
pub async fn dismiss(state: &Arc<AppState>, issi: u32) -> bool {
    state.inner.write().await.emergency_holds.remove(&issi).is_some()
}

/// Active emergencies. A Basestation alarm whose radio has a live call is one
/// emergency, not two: the alarm entry takes the called group.
pub async fn snapshot(state: &Arc<AppState>) -> Vec<Emergency> {
    let mut out: Vec<Emergency> = Vec::new();
    for s in state.telemetry.read().await.stations.values() {
        for issi in &s.emergencies {
            out.push(Emergency { issi: *issi, destination: None, bts: Some(s.id.clone()), kind: "alarm", blacklisted: state.is_blocked(*issi), remote: false, ended: false });
        }
    }
    let inner = state.inner.read().await;
    // Alarms relayed by other servers (kept fresh by their origin, see `fedroute`).
    let now = crate::telemetry::now_ms();
    for ((origin, issi), e) in &inner.fed.em_remote {
        if !e.active || now.saturating_sub(e.seen_ms) >= crate::fedroute::EM_STALE_MS { continue; }
        let origin = crate::fedroute::format_server_id(*origin);
        out.push(Emergency {
            issi: *issi, destination: e.dest, bts: Some(format!("{} @ {}", e.bts, &origin[..8])),
            kind: "alarm", blacklisted: state.is_blocked(*issi), remote: true, ended: false,
        });
    }
    for call in inner.calls.values().filter(|c| c.priority >= crate::router::EMERGENCY_PRIORITY) {
        // Registered behind a federation peer: that server's emergency.
        let remote = inner.subscribers.get(&call.source_issi).is_some_and(|s| !s.route.path.is_empty()
            || inner.clients.get(&s.client_id).is_some_and(|c| c.mode == crate::state::ClientMode::Peer));
        out.push(Emergency {
            issi: call.source_issi, destination: Some(call.destination), bts: None, kind: "call",
            blacklisted: state.is_blocked(call.source_issi), remote, ended: false,
        });
    }
    let calls: Vec<(u32, Option<u32>)> = out.iter().filter(|e| e.kind == "call").map(|e| (e.issi, e.destination)).collect();
    for e in out.iter_mut().filter(|e| e.kind == "alarm") {
        if let Some((_, dest)) = calls.iter().find(|(issi, _)| *issi == e.issi) { e.destination = *dest; }
    }
    let alarmed: std::collections::HashSet<u32> = out.iter().filter(|e| e.kind == "alarm").map(|e| e.issi).collect();
    out.retain(|e| e.kind != "call" || !alarmed.contains(&e.issi));
    // Held: the alarm and the call are over, the radio made no ordinary call since.
    for (issi, h) in &inner.emergency_holds {
        if out.iter().any(|e| e.issi == *issi && !e.remote) { continue; }
        out.push(Emergency {
            issi: *issi, destination: h.destination, bts: h.bts.clone(), kind: "held",
            blacklisted: state.is_blocked(*issi), remote: false, ended: h.ended,
        });
    }
    out.sort_by_key(|e| (e.issi, e.kind));
    out.dedup_by(|a, b| a.issi == b.issi && a.kind == b.kind && a.destination == b.destination && a.bts == b.bts);
    out
}

/// `SERVICE_EMERGENCY` message: `{"emergencies":[{"issi":N,"dest":G|null}, ...]}`,
/// the full current list (empty clears a console's ribbon).
pub fn build_message(list: &[Emergency]) -> Vec<u8> {
    let items: Vec<serde_json::Value> = list.iter().map(|e| serde_json::json!({"issi": e.issi, "dest": e.destination})).collect();
    protocol::build_service(protocol::SERVICE_EMERGENCY, &serde_json::json!({"emergencies": items}).to_string())
}

/// What `push_if_due` remembers between calls.
pub struct PushState {
    last: Vec<(u32, Option<u32>)>,
    last_sent: Instant,
}

impl Default for PushState {
    fn default() -> Self {
        Self { last: Vec::new(), last_sent: Instant::now() - Duration::from_secs(60) }
    }
}

/// Pushes the emergency list to every dispatch console when it changed, and
/// again every few seconds while any is active, so a console that connects late
/// (or misses one) catches up. True when a message went out.
pub async fn push_if_due(state: &Arc<AppState>, st: &mut PushState) -> bool {
    let list = snapshot(state).await;
    let key: Vec<(u32, Option<u32>)> = list.iter().map(|e| (e.issi, e.destination)).collect();
    let due = key != st.last || (!key.is_empty() && st.last_sent.elapsed() >= Duration::from_secs(5));
    if !due { return false; }
    st.last = key;
    st.last_sent = Instant::now();
    let msg = build_message(&list);
    let inner = state.inner.read().await;
    for id in &inner.consoles {
        if let Some(c) = inner.clients.get(id) { let _ = c.tx.send(msg.clone()); }
    }
    true
}

/// Which of this server's own alarms were last advertised to federation peers, and when.
#[derive(Default)]
pub struct AdvertState {
    sent: std::collections::HashMap<u32, (Instant, Option<u32>)>,
}

/// Advertises this server's own emergency alarms (telemetry) to federation
/// peers: new or changed ones at once, active ones again every
/// `EM_REFRESH_MS` so a peer keeps them, and a cleared one as cleared. The
/// peers show the same red ribbon and marker as this server does.
pub async fn advertise_if_due(state: &Arc<AppState>, st: &mut AdvertState) {
    // Own alarms: ISSI -> reporting Basestation, and the group of its live call, if any.
    let alarms: Vec<(u32, String)> = {
        let t = state.telemetry.read().await;
        let mut v: Vec<(u32, String)> = t.stations.values()
            .flat_map(|s| s.emergencies.iter().map(|i| (*i, s.id.clone()))).collect();
        drop(t);
        // Held emergencies are advertised like alarms, so peers keep them too.
        let held: Vec<(u32, String)> = state.inner.read().await.emergency_holds.iter()
            .filter(|(i, _)| !v.iter().any(|(a, _)| a == *i)).map(|(i, h)| (*i, h.bts.clone().unwrap_or_default())).collect();
        v.extend(held);
        v.sort();
        v.dedup_by_key(|(i, _)| *i);
        v
    };
    let dests: std::collections::HashMap<u32, u32> = {
        let inner = state.inner.read().await;
        inner.calls.values().filter(|c| c.kind == crate::state::CallKind::Group)
            .map(|c| (c.source_issi, c.destination)).collect()
    };
    let held: std::collections::HashMap<u32, u32> = state.inner.read().await.emergency_holds.iter()
        .filter_map(|(i, h)| h.destination.map(|d| (*i, d))).collect();
    let refresh = Duration::from_millis(crate::fedroute::EM_REFRESH_MS);
    for (issi, bts) in &alarms {
        let dest = dests.get(issi).or_else(|| held.get(issi)).copied();
        let due = st.sent.get(issi).is_none_or(|(at, d)| *d != dest || at.elapsed() >= refresh);
        if due {
            crate::fedroute::advertise_emergency(state, *issi, dest, bts, true).await;
            st.sent.insert(*issi, (Instant::now(), dest));
        }
    }
    let cleared: Vec<u32> = st.sent.keys().copied().filter(|i| !alarms.iter().any(|(a, _)| a == i)).collect();
    for issi in cleared {
        crate::fedroute::advertise_emergency(state, issi, None, "", false).await;
        st.sent.remove(&issi);
    }
}

/// What `clear` did, as the dashboard API reports it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ClearResult {
    /// An app that accepted `emergency-clear` was told to end its SOS.
    Sent,
    /// An app without `emergency-clear` (older or other app): only its
    /// emergency call was ended, the app may key up again at once.
    Unsupported,
    /// A radio at a Basestation: `ClearEmergency` went over the control channel.
    Station,
    /// A radio at a Basestation without a control channel here: only the
    /// emergency call was ended.
    NoControl,
    /// The emergency belongs to another server (federation): nothing done here.
    Remote,
    /// The ISSI is not registered here and has no emergency here.
    NotFound,
}

/// Cause sent with the end of an emergency call ended by `clear`: "SwMI
/// requested disconnection" (TS 100 392-2 V3.10.1 clause 14.8.18, table 14.55).
pub const CAUSE_SWMI_REQUESTED: u8 = 14;

/// Ends the emergency of radio `issi` from the dashboard: tells the app
/// (`SERVICE_EMERGENCY_CLEAR`, extension `emergency-clear`) or the Basestation
/// of the radio (`ControlCommand::ClearEmergency`), and ends every running
/// emergency call (priority 15) of the ISSI so the channel is free. An
/// emergency of another server is left to that server.
pub async fn clear(state: &Arc<AppState>, issi: u32, by: Option<&str>) -> ClearResult {
    use crate::state::{CallKind, ClientMode};
    let (registered, calls, remote_alarm) = {
        let inner = state.inner.read().await;
        let registered = inner.subscribers.get(&issi).map(|s| {
            let client = inner.clients.get(&s.client_id);
            let mode = client.map(|c| c.mode).unwrap_or(s.mode);
            let tx = client.map(|c| c.tx.clone());
            (s.client_id, mode, s.route.path.is_empty(), tx, inner.emergency_clear_terminals.contains(&s.client_id))
        });
        let calls: Vec<(uuid::Uuid, crate::state::ClientId, CallKind)> = inner.calls.iter()
            .filter(|(_, c)| c.source_issi == issi && c.priority >= crate::router::EMERGENCY_PRIORITY)
            .map(|(id, c)| (*id, c.owner, c.kind))
            .collect();
        let now = crate::telemetry::now_ms();
        let remote_alarm = inner.fed.em_remote.iter()
            .any(|((_, i), e)| *i == issi && e.active && now.saturating_sub(e.seen_ms) < crate::fedroute::EM_STALE_MS);
        (registered, calls, remote_alarm)
    };
    // Stations that report an alarm of this radio, and the one it is registered on.
    let mut stations: Vec<String> = {
        let t = state.telemetry.read().await;
        let mut v: Vec<String> = t.stations.values().filter(|s| s.emergencies.contains(&issi)).map(|s| s.id.clone()).collect();
        if matches!(registered, Some((_, ClientMode::Basestation, true, _, _))) {
            if let Some(bts) = t.last_registration.get(&issi) { v.push(bts.clone()); }
        }
        v.sort();
        v.dedup();
        v
    };
    let held = state.inner.read().await.emergency_holds.contains_key(&issi);
    let result = match &registered {
        Some((_, ClientMode::Peer, ..)) | Some((_, _, false, ..)) => return ClearResult::Remote,
        None if stations.is_empty() && remote_alarm => return ClearResult::Remote,
        Some((cid, ClientMode::Terminal, true, tx, accepted)) => {
            if *accepted {
                let mut msg = serde_json::json!({"issi": issi});
                if let Some(by) = by.filter(|b| !b.is_empty()) { msg["by"] = serde_json::Value::from(by); }
                let sent = tx.as_ref().is_some_and(|tx| tx.send(protocol::build_service(protocol::SERVICE_EMERGENCY_CLEAR, &msg.to_string())).is_ok());
                tracing::info!(issi, client = %cid, sent, "emergency clear sent to the app");
                if sent { ClearResult::Sent } else { ClearResult::Unsupported }
            } else {
                tracing::info!(issi, client = %cid, "emergency clear: the app does not support emergency-clear, ending its emergency call only");
                ClearResult::Unsupported
            }
        }
        _ if stations.is_empty() => if calls.is_empty() && !held { return ClearResult::NotFound } else { ClearResult::NoControl },
        _ => {
            let mut any = false;
            for bts in stations.drain(..) {
                match crate::control::send_command(state, &bts, crate::control::ControlCommand::ClearEmergency { issi }).await {
                    Ok(_) => { any = true; tracing::info!(issi, bts = %bts, "emergency clear sent to the Basestation"); }
                    Err(e) => tracing::warn!(issi, bts = %bts, error = ?e, "emergency clear: Basestation not reachable over the control channel"),
                }
            }
            if any { ClearResult::Station } else { ClearResult::NoControl }
        }
    };
    // A radio at a Basestation stays in its emergency mode: the entry stays
    // in the list as ended by dispatch, and the radio is told by text.
    if let Some(h) = state.inner.write().await.emergency_holds.get_mut(&issi) { h.ended = true; h.ended_ms = crate::telemetry::now_ms(); }
    let had = held || !calls.is_empty();
    if had && matches!(result, ClearResult::Station | ClearResult::NoControl) {
        send_end_text(state, issi).await;
    }
    for (id, owner, kind) in calls {
        let release = if kind == CallKind::Group { protocol::CALL_GROUP_IDLE } else { protocol::CALL_RELEASE };
        tracing::info!(issi, uuid = %id, "emergency clear: ending the emergency call");
        crate::router::end_call(state, owner, id, protocol::build_call_cause(release, &id, CAUSE_SWMI_REQUESTED)).await;
    }
    result
}

/// Pseudo connection the "emergency ended" text enters the router with.
pub const EMERGENCY_CLIENT: crate::state::ClientId = uuid::Uuid::from_u128(0x656d_6572_6765_4000_8000_0000_0000_0001);

/// A text message as SDS type 4 user data (TS 100 392-2 V3.10.1): protocol
/// identifier 0x82 "text messaging" with SDS-TL (clause 29.4.3.9, table
/// 29.21), SDS-TRANSFER without a delivery report request, service selection
/// or storage (clause 29.4.2.4), the message reference, no time stamp and
/// text coding scheme 1, ISO/IEC 8859-1 Latin 1 (clause 29.5.4.1, table
/// 29.29). Characters outside Latin 1 become `?`.
pub fn text_sds(text: &str, reference: u8) -> Vec<u8> {
    let mut data = vec![0x82, 0x00, reference, 0x01];
    data.extend(text.chars().map(|c| if (c as u32) <= 0xFF { c as u32 as u8 } else { b'?' }));
    data
}

/// Sends the `[emergency] end_text` to radio `issi` as a text message. It takes the way of any SDS; nothing goes out
/// while the text is off. True when it was sent.
pub async fn send_end_text(state: &Arc<AppState>, issi: u32) -> bool {
    let Some((sender, text)) = state.emergency_cfg.read().ok().and_then(|c| c.end_text()) else { return false };
    if sender == issi { return false; }
    let id = uuid::Uuid::new_v4();
    let reference = (crate::telemetry::now_ms() & 0xFF) as u8;
    let data = text_sds(text, reference);
    tracing::info!(issi, sender, uuid = %id, "emergency ended by dispatch: text sent to the radio");
    crate::router::handle_packet(state.clone(), EMERGENCY_CLIENT, protocol::build_short_transfer(&id, sender, issi)).await;
    crate::router::handle_packet(state.clone(), EMERGENCY_CLIENT, protocol::build_sds_transfer_frame(&id, (data.len() * 8) as u16, &data)).await;
    true
}

/// `SERVICE_EMERGENCY_CLEAR` from a client. Only Terminal logins (apps) take
/// part: an empty message accepts the extension for this connection, one with
/// `cleared` confirms a remote end for an ISSI registered over it. From a
/// Basestation or a peer link it is ignored.
pub async fn handle_service(state: &Arc<AppState>, source: crate::state::ClientId, json: &str) {
    let mut inner = state.inner.write().await;
    if inner.clients.get(&source).map(|c| c.mode) != Some(crate::state::ClientMode::Terminal) {
        tracing::debug!(%source, "SERVICE_EMERGENCY_CLEAR from a non-Terminal login ignored");
        return;
    }
    let v: serde_json::Value = match serde_json::from_str(json.trim()) {
        Ok(v @ serde_json::Value::Object(_)) => v,
        _ if json.trim().is_empty() => serde_json::json!({}),
        _ => { tracing::warn!(%source, json, "malformed SERVICE_EMERGENCY_CLEAR"); return; }
    };
    match v.get("cleared").and_then(|c| c.as_bool()) {
        Some(cleared) => {
            let Some(issi) = v.get("issi").and_then(|i| i.as_u64()).and_then(|i| u32::try_from(i).ok()) else {
                tracing::warn!(%source, json, "SERVICE_EMERGENCY_CLEAR confirmation without an ISSI");
                return;
            };
            if !inner.subscribers.get(&issi).is_some_and(|s| s.client_id == source) {
                tracing::warn!(%source, issi, "SERVICE_EMERGENCY_CLEAR confirmation for an ISSI not registered over this connection");
                return;
            }
            tracing::info!(%source, issi, cleared, "app confirmed the remote emergency clear");
            inner.emergency_clear_acks.insert(issi, (cleared, crate::telemetry::now_ms()));
            inner.emergency_holds.remove(&issi);
        }
        None => {
            if inner.emergency_clear_terminals.insert(source) {
                tracing::info!(%source, "app accepted emergency-clear");
            }
        }
    }
}

/// The app's confirmation for `issi` that came at or after `since_ms`,
/// waiting up to `wait`: `Some(cleared)`, or `None` when none came.
pub async fn wait_for_ack(state: &Arc<AppState>, issi: u32, since_ms: u64, wait: Duration) -> Option<bool> {
    let until = Instant::now() + wait;
    loop {
        if let Some((cleared, at)) = state.inner.read().await.emergency_clear_acks.get(&issi).copied() {
            if at >= since_ms { return Some(cleared); }
        }
        if Instant::now() >= until { return None; }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

pub async fn run(state: Arc<AppState>) {
    let mut st = PushState::default();
    let mut adv = AdvertState::default();
    let mut ticker = tokio::time::interval(Duration::from_secs(1));
    let mut tick = 0u32;
    let mut seen = std::collections::HashSet::new();
    loop {
        ticker.tick().await;
        track(&state, &mut seen).await;
        advertise_if_due(&state, &mut adv).await;
        push_if_due(&state, &mut st).await;
        // The blacklist (and whether a console may edit it) is re-sent every few seconds, so a
        // console that connects late has it and one that missed a change catches up.
        tick = tick.wrapping_add(1);
        if tick % 5 == 0 {
            crate::blacklist::push_to_consoles(&state).await;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::{ActiveCall, CallKind, Client, ClientMode};
    use tokio::sync::mpsc;

    fn call(source: u32, dest: u32, priority: u8) -> ActiveCall {
        ActiveCall {
            kind: CallKind::Group, owner: uuid::Uuid::new_v4(), source_issi: source, destination: dest, priority,
            peers: Default::default(), started_at: Instant::now(), last_activity_ms: ActiveCall::new_activity(),
        }
    }

    #[tokio::test]
    async fn snapshot_merges_an_alarm_with_its_call_and_ignores_ordinary_calls() {
        let state = AppState::for_test();
        state.inner.write().await.calls.insert(uuid::Uuid::new_v4(), call(4013, 91, 15));
        state.inner.write().await.calls.insert(uuid::Uuid::new_v4(), call(4014, 92, 0));
        state.inner.write().await.calls.insert(uuid::Uuid::new_v4(), call(4015, 93, 15)); // a relayed call, no alarm here
        {
            let mut t = state.telemetry.write().await;
            t.add_test_station("bts2", None, "bts2");
            let st = t.stations.get_mut("bts2").unwrap();
            st.emergencies.insert(4013);
            st.emergencies.insert(4020); // alarm, radio not in a call
        }
        let list = snapshot(&state).await;
        let got: Vec<(u32, Option<u32>, &str)> = list.iter().map(|e| (e.issi, e.destination, e.kind)).collect();
        assert_eq!(got, vec![(4013, Some(91), "alarm"), (4015, Some(93), "call"), (4020, None, "alarm")]);
    }

    #[tokio::test]
    async fn consoles_are_pushed_the_list_on_change_and_while_active() {
        let state = AppState::for_test();
        let (tx, mut rx) = mpsc::unbounded_channel();
        let console = uuid::Uuid::new_v4();
        {
            let mut inner = state.inner.write().await;
            inner.clients.insert(console, Client { tx, mode: ClientMode::Basestation, version: crate::protocol::ConnVersion::V0, version_announced: true, remote_addr: None, client_ip: None, connected_at_ms: 0, username: None });
            inner.consoles.insert(console);
        }
        let mut st = PushState::default();
        let drain = |rx: &mut mpsc::UnboundedReceiver<Vec<u8>>| std::iter::from_fn(|| rx.try_recv().ok()).collect::<Vec<_>>();
        let json = |m: &Vec<u8>| -> serde_json::Value {
            assert_eq!(&m[..2], &[protocol::CLASS_SERVICE, protocol::SERVICE_EMERGENCY]);
            assert_eq!(m.last(), Some(&0));
            serde_json::from_slice(&m[2..m.len() - 1]).unwrap()
        };

        // Nothing active and nothing changed: nothing is sent.
        assert!(!push_if_due(&state, &mut st).await);
        assert!(drain(&mut rx).is_empty());

        // An alarm comes up: pushed.
        {
            let mut t = state.telemetry.write().await;
            t.add_test_station("bts2", None, "bts2");
            t.stations.get_mut("bts2").unwrap().emergencies.insert(4013);
        }
        assert!(push_if_due(&state, &mut st).await);
        assert_eq!(json(&drain(&mut rx)[0])["emergencies"], serde_json::json!([{"issi": 4013, "dest": null}]));
        assert!(!push_if_due(&state, &mut st).await, "unchanged and recently sent");

        // Cleared: an empty list goes out so the console drops its ribbon.
        state.telemetry.write().await.stations.get_mut("bts2").unwrap().emergencies.clear();
        assert!(push_if_due(&state, &mut st).await);
        assert_eq!(json(&drain(&mut rx)[0])["emergencies"], serde_json::json!([]));
    }

    /// A simulated network for `clear`: 10 Basestations (each with a control
    /// channel, bs9 without) with 25 radios on group 91, and three apps
    /// (Terminal logins) on group 91: 4013 accepts `emergency-clear`, 4014
    /// (an older app) does not, 4015 is a second app that accepts it.
    struct Net {
        state: Arc<AppState>,
        bs: Vec<(crate::state::ClientId, mpsc::UnboundedReceiver<Vec<u8>>, Option<mpsc::UnboundedReceiver<Vec<u8>>>)>,
        apps: Vec<(crate::state::ClientId, mpsc::UnboundedReceiver<Vec<u8>>)>,
    }

    async fn client(state: &Arc<AppState>, mode: ClientMode) -> (crate::state::ClientId, mpsc::UnboundedReceiver<Vec<u8>>) {
        let (tx, rx) = mpsc::unbounded_channel();
        let id = uuid::Uuid::new_v4();
        state.inner.write().await.clients.insert(id, Client { tx, mode, version: crate::protocol::ConnVersion::V1, version_announced: true, remote_addr: None, client_ip: None, connected_at_ms: 0, username: None });
        (id, rx)
    }

    async fn packet(state: &Arc<AppState>, from: crate::state::ClientId, raw: Vec<u8>) {
        crate::router::handle_packet(state.clone(), from, raw).await;
    }

    async fn net() -> Net {
        let state = AppState::for_test();
        let mut bs = Vec::new();
        for b in 0..10u32 {
            let (id, rx) = client(&state, ClientMode::Basestation).await;
            let ctl = if b < 9 { Some(crate::control::attach_test_session(&state, &format!("bs{b}")).await) } else { None };
            state.telemetry.write().await.add_test_station(&format!("bs{b}"), None, &format!("bs{b}"));
            bs.push((id, rx, ctl));
        }
        for r in 0..25u32 {
            let issi = 5000 + r;
            let (id, ..) = &bs[(r % 10) as usize];
            packet(&state, *id, protocol::build_subscriber_message(protocol::SUB_REGISTER, issi, &[91])).await;
            packet(&state, *id, protocol::build_subscriber_message(protocol::SUB_AFFILIATE, issi, &[91])).await;
            state.telemetry.write().await.last_registration.insert(issi, format!("bs{}", r % 10));
        }
        let mut apps = Vec::new();
        for (issi, accepts) in [(4013u32, true), (4014, false), (4015, true)] {
            let (id, rx) = client(&state, ClientMode::Terminal).await;
            packet(&state, id, protocol::build_subscriber_message(protocol::SUB_REGISTER, issi, &[91])).await;
            packet(&state, id, protocol::build_subscriber_message(protocol::SUB_AFFILIATE, issi, &[91])).await;
            if accepts { packet(&state, id, protocol::build_service(protocol::SERVICE_EMERGENCY_CLEAR, "{}")).await; }
            apps.push((id, rx));
        }
        let mut n = Net { state, bs, apps };
        n.drain_all();
        n
    }

    fn drain(rx: &mut mpsc::UnboundedReceiver<Vec<u8>>) -> Vec<Vec<u8>> { std::iter::from_fn(|| rx.try_recv().ok()).collect() }

    /// The `SERVICE_EMERGENCY_CLEAR` bodies among `msgs`.
    fn clears(msgs: &[Vec<u8>]) -> Vec<serde_json::Value> {
        msgs.iter().filter(|p| p.len() > 2 && p[0] == protocol::CLASS_SERVICE && p[1] == protocol::SERVICE_EMERGENCY_CLEAR)
            .map(|p| serde_json::from_slice(&p[2..p.len() - 1]).unwrap()).collect()
    }

    /// The call ends (state, cause) among `msgs` for call `id`.
    fn ends(msgs: &[Vec<u8>], id: &uuid::Uuid) -> Vec<(u8, u8)> {
        msgs.iter().filter(|p| p.len() == 19 && p[0] == protocol::CLASS_CALL_CONTROL && &p[2..18] == id.as_bytes())
            .map(|p| (p[1], p[18])).collect()
    }

    impl Net {
        fn drain_all(&mut self) {
            for (_, rx, ctl) in self.bs.iter_mut() { drain(rx); if let Some(c) = ctl { drain(c); } }
            for (_, rx) in self.apps.iter_mut() { drain(rx); }
        }
        async fn emergency_call(&mut self, from: crate::state::ClientId, issi: u32) -> uuid::Uuid {
            let id = uuid::Uuid::new_v4();
            packet(&self.state, from, protocol::build_group_tx(&id, issi, 91, crate::router::EMERGENCY_PRIORITY)).await;
            assert!(self.state.inner.read().await.calls.contains_key(&id), "the emergency call is up");
            self.drain_all();
            id
        }
        fn control_frames(&mut self) -> Vec<(usize, serde_json::Value)> {
            let mut out = Vec::new();
            for (i, (_, _, ctl)) in self.bs.iter_mut().enumerate() {
                if let Some(c) = ctl { for f in drain(c) { out.push((i, serde_json::from_slice(&f).unwrap())); } }
            }
            out
        }
    }

    #[tokio::test]
    async fn an_app_that_accepted_gets_the_clear_and_its_emergency_call_ends() {
        let mut n = net().await;
        let app = n.apps[0].0;
        let id = n.emergency_call(app, 4013).await;
        assert_eq!(clear(&n.state, 4013, Some("dispatch")).await, ClearResult::Sent);
        assert_eq!(clears(&drain(&mut n.apps[0].1)), vec![serde_json::json!({"issi":4013,"by":"dispatch"})], "exactly one, to this app");
        assert!(clears(&drain(&mut n.apps[2].1)).is_empty(), "never to another app");
        assert!(!n.state.inner.read().await.calls.contains_key(&id), "the emergency call is ended");
        for (_, rx, _) in n.bs.iter_mut() {
            assert_eq!(ends(&drain(rx), &id), vec![(protocol::CALL_GROUP_IDLE, CAUSE_SWMI_REQUESTED)], "every listening station hears the end");
        }
        assert!(n.control_frames().is_empty(), "nothing goes to a station for an app");
        assert!(snapshot(&n.state).await.is_empty(), "the ribbon is empty");

        // The app confirms: the dashboard sees it.
        let since = crate::telemetry::now_ms();
        packet(&n.state, app, protocol::build_service(protocol::SERVICE_EMERGENCY_CLEAR, r#"{"issi":4013,"cleared":true,"x":1}"#)).await;
        assert_eq!(wait_for_ack(&n.state, 4013, since, Duration::from_millis(10)).await, Some(true));
        assert_eq!(wait_for_ack(&n.state, 4015, since, Duration::from_millis(10)).await, None);
    }

    #[tokio::test]
    async fn an_app_without_the_extension_gets_nothing_but_its_call_ends() {
        let mut n = net().await;
        let app = n.apps[1].0;
        let id = n.emergency_call(app, 4014).await;
        assert_eq!(clear(&n.state, 4014, Some("dispatch")).await, ClearResult::Unsupported);
        assert!(clears(&drain(&mut n.apps[1].1)).is_empty(), "an old app gets no message it does not know");
        assert!(!n.state.inner.read().await.calls.contains_key(&id));
        assert!(n.control_frames().is_empty());
    }

    #[tokio::test]
    async fn a_radio_at_a_station_gets_clear_emergency_on_its_station_only() {
        let mut n = net().await;
        let bs7 = n.bs[7].0;
        let id = n.emergency_call(bs7, 5007).await;
        assert_eq!(clear(&n.state, 5007, Some("dispatch")).await, ClearResult::Station);
        assert_eq!(n.control_frames(), vec![(7, serde_json::json!({"ClearEmergency":{"issi":5007}}))]);
        assert!(!n.state.inner.read().await.calls.contains_key(&id));
        for (i, (_, rx, _)) in n.bs.iter_mut().enumerate() {
            let got = ends(&drain(rx), &id);
            if i == 7 { assert!(got.is_empty(), "the owner ends it itself (ClearEmergency)"); } else { assert_eq!(got.len(), 1); }
        }
        for (_, rx) in n.apps.iter_mut() { assert!(clears(&drain(rx)).is_empty()); }

        // An alarm without a call (telemetry of bs3) goes to bs3.
        n.state.telemetry.write().await.stations.get_mut("bs3").unwrap().emergencies.insert(5013);
        assert_eq!(clear(&n.state, 5013, None).await, ClearResult::Station);
        assert_eq!(n.control_frames(), vec![(3, serde_json::json!({"ClearEmergency":{"issi":5013}}))]);

        // bs9 has no control channel: only the call ends.
        let bs9 = n.bs[9].0;
        let id = n.emergency_call(bs9, 5009).await;
        assert_eq!(clear(&n.state, 5009, None).await, ClearResult::NoControl);
        assert!(!n.state.inner.read().await.calls.contains_key(&id));

        assert_eq!(clear(&n.state, 7777, None).await, ClearResult::NotFound);
    }

    /// Ends call `id` as its station does.
    async fn idle(n: &mut Net, from: crate::state::ClientId, id: &uuid::Uuid) {
        packet(&n.state, from, protocol::build_call_cause(protocol::CALL_GROUP_IDLE, id, 0)).await;
        assert!(!n.state.inner.read().await.calls.contains_key(id), "the call is over");
        n.drain_all();
    }

    fn list(l: &[Emergency]) -> Vec<(u32, &'static str, Option<u32>, bool)> {
        l.iter().map(|e| (e.issi, e.kind, e.destination, e.ended)).collect()
    }

    #[tokio::test]
    async fn a_radio_stays_an_emergency_until_its_next_ordinary_call() {
        let mut n = net().await;
        let (bs7, bs3) = (n.bs[7].0, n.bs[3].0);
        let mut seen = std::collections::HashSet::new();
        let id = n.emergency_call(bs7, 5007).await;
        idle(&mut n, bs7, &id).await;
        track(&n.state, &mut seen).await;
        assert_eq!(list(&snapshot(&n.state).await), vec![(5007, "held", Some(91), false)], "still an emergency after its call");
        assert_eq!(snapshot(&n.state).await[0].bts.as_deref(), Some("bs7"));

        // Another radio answers on the group with the call's priority: no emergency of its own.
        let answer = n.emergency_call(bs3, 5003).await;
        assert_eq!(list(&snapshot(&n.state).await), vec![(5003, "call", Some(91), false), (5007, "held", Some(91), false)]);
        idle(&mut n, bs3, &answer).await;
        assert_eq!(list(&snapshot(&n.state).await), vec![(5007, "held", Some(91), false)]);

        // The next emergency over of the radio: live again, then held again.
        let id = n.emergency_call(bs7, 5007).await;
        assert_eq!(list(&snapshot(&n.state).await), vec![(5007, "call", Some(91), false)]);
        idle(&mut n, bs7, &id).await;

        // An app's emergency ends with its call (the app says so itself).
        let app = n.apps[1].0;
        let id = n.emergency_call(app, 4014).await;
        idle(&mut n, app, &id).await;
        assert_eq!(list(&snapshot(&n.state).await), vec![(5007, "held", Some(91), false)]);

        // An ordinary call of another radio changes nothing, the radio's own ends it.
        let other = uuid::Uuid::new_v4();
        packet(&n.state, bs3, protocol::build_group_tx(&other, 5003, 91, 0)).await;
        assert_eq!(snapshot(&n.state).await.len(), 1);
        idle(&mut n, bs3, &other).await;
        packet(&n.state, bs7, protocol::build_group_tx(&uuid::Uuid::new_v4(), 5007, 91, 0)).await;
        assert!(snapshot(&n.state).await.is_empty(), "the next ordinary call ends the emergency");
    }

    #[tokio::test]
    async fn an_alarm_is_held_too_and_can_be_dismissed_or_runs_out() {
        let n = net().await;
        let mut seen = std::collections::HashSet::new();
        let alarm = |on: bool| { let n = &n; async move {
            let mut t = n.state.telemetry.write().await;
            let e = &mut t.stations.get_mut("bs3").unwrap().emergencies;
            if on { e.insert(5013); } else { e.remove(&5013); }
        } };
        alarm(true).await;
        track(&n.state, &mut seen).await;
        assert_eq!(list(&snapshot(&n.state).await), vec![(5013, "alarm", None, false)]);
        alarm(false).await;
        track(&n.state, &mut seen).await;
        assert_eq!(list(&snapshot(&n.state).await), vec![(5013, "held", None, false)], "held after the station dropped the alarm");
        assert!(dismiss(&n.state, 5013).await);
        assert!(!dismiss(&n.state, 5013).await);
        assert!(snapshot(&n.state).await.is_empty());

        // An ordinary call during the rest of an alarm is not undone by the running alarm.
        alarm(true).await;
        track(&n.state, &mut seen).await;
        let during = uuid::Uuid::new_v4();
        packet(&n.state, n.bs[3].0, protocol::build_group_tx(&during, 5013, 91, 0)).await;
        packet(&n.state, n.bs[3].0, protocol::build_call_cause(protocol::CALL_GROUP_IDLE, &during, 0)).await;
        track(&n.state, &mut seen).await;
        alarm(false).await;
        track(&n.state, &mut seen).await;
        assert!(snapshot(&n.state).await.iter().all(|e| e.kind != "held"), "no hold after an ordinary call");

        // Without a new alarm or emergency call the hold runs out.
        alarm(true).await;
        track(&n.state, &mut seen).await;
        alarm(false).await;
        track(&n.state, &mut seen).await;
        n.state.inner.write().await.emergency_holds.get_mut(&5013).unwrap().last_ms -= HOLD_MAX_MS;
        track(&n.state, &mut seen).await;
        assert!(n.state.inner.read().await.emergency_holds.is_empty());
    }

    /// Ten Basestations, 25 radios, three apps. Radio 5013 (station 3) made an
    /// emergency call and is held. Only its own station can report that the
    /// user ended the emergency at the radio (`emergency-end`): then the hold
    /// goes at once. An app, another station and a malformed message change nothing.
    #[tokio::test]
    async fn a_station_reporting_the_end_at_the_radio_takes_the_hold_away() {
        let n = net().await;
        let end = |issi: &str| protocol::build_service(protocol::SERVICE_EMERGENCY_END, &format!("{{\"issi\":{issi}}}"));
        let call = uuid::Uuid::new_v4();
        packet(&n.state, n.bs[3].0, protocol::build_group_tx(&call, 5013, 91, 15)).await;
        packet(&n.state, n.bs[3].0, protocol::build_call_cause(protocol::CALL_GROUP_IDLE, &call, 0)).await;
        assert_eq!(list(&snapshot(&n.state).await), vec![(5013, "held", Some(91), false)]);
        for (from, json) in [(n.apps[0].0, end("5013")), (n.bs[4].0, end("5013")), (n.bs[3].0, end("\"x\"")), (n.bs[3].0, end("5003"))] {
            packet(&n.state, from, json).await;
            assert_eq!(list(&snapshot(&n.state).await), vec![(5013, "held", Some(91), false)]);
        }
        packet(&n.state, n.bs[3].0, end("5013")).await;
        assert!(snapshot(&n.state).await.is_empty(), "ended at the radio");
        // A new emergency call is an emergency again.
        let call = uuid::Uuid::new_v4();
        packet(&n.state, n.bs[3].0, protocol::build_group_tx(&call, 5013, 91, 15)).await;
        assert_eq!(snapshot(&n.state).await.len(), 1);
    }

    /// `[emergency] ended_minutes`: an emergency dispatch ended leaves the
    /// list that long after "End emergency", not before and not while it is
    /// off (0); one that dispatch did not end stays, and a new emergency
    /// call of the radio starts over.
    #[tokio::test]
    async fn an_emergency_ended_by_dispatch_goes_after_the_set_time() {
        use crate::config::EmergencyConfig;
        let mut n = net().await;
        let mut seen = std::collections::HashSet::new();
        let (bs7, bs3) = (n.bs[7].0, n.bs[3].0);
        let st = n.state.clone();
        let back = |min: u64| { let st = st.clone(); async move {
            for h in st.inner.write().await.emergency_holds.values_mut() { h.last_ms -= min * 60_000; if h.ended_ms != 0 { h.ended_ms -= min * 60_000; } }
        } };
        let id = n.emergency_call(bs7, 5007).await;
        packet(&n.state, bs7, protocol::build_call_cause(protocol::CALL_GROUP_IDLE, &id, 0)).await;
        let other = uuid::Uuid::new_v4();
        packet(&n.state, bs3, protocol::build_group_tx(&other, 5013, 92, 15)).await;
        packet(&n.state, bs3, protocol::build_call_cause(protocol::CALL_GROUP_IDLE, &other, 0)).await;
        assert_eq!(clear(&n.state, 5007, Some("dispatch")).await, ClearResult::Station);
        let held = |l: Vec<Emergency>| { let mut v: Vec<(u32, bool)> = l.iter().map(|e| (e.issi, e.ended)).collect(); v.sort(); v };

        // Off: stays.
        back(30).await;
        track(&n.state, &mut seen).await;
        assert_eq!(held(snapshot(&n.state).await), vec![(5007, true), (5013, false)]);

        // 45 minutes: 30 are not enough, 46 are; the one dispatch did not end stays.
        *n.state.emergency_cfg.write().unwrap() = EmergencyConfig { ended_minutes: 45, ..Default::default() };
        track(&n.state, &mut seen).await;
        assert_eq!(held(snapshot(&n.state).await), vec![(5007, true), (5013, false)]);
        back(16).await;
        track(&n.state, &mut seen).await;
        assert_eq!(held(snapshot(&n.state).await), vec![(5013, false)]);

        // Ended, then a PTT in emergency mode (an emergency call again): shown as
        // a running emergency, and the time starts over with that call.
        assert_eq!(clear(&n.state, 5013, None).await, ClearResult::Station);
        back(40).await;
        let again = uuid::Uuid::new_v4();
        packet(&n.state, bs3, protocol::build_group_tx(&again, 5013, 92, 15)).await;
        packet(&n.state, bs3, protocol::build_call_cause(protocol::CALL_GROUP_IDLE, &again, 0)).await;
        track(&n.state, &mut seen).await;
        assert_eq!(held(snapshot(&n.state).await), vec![(5013, false)], "not ended any more");
        back(40).await;
        track(&n.state, &mut seen).await;
        assert_eq!(held(snapshot(&n.state).await), vec![(5013, false)], "40 of 45 minutes after the PTT");
        back(6).await;
        track(&n.state, &mut seen).await;
        assert!(snapshot(&n.state).await.is_empty(), "gone 45 minutes after its last emergency call");

        // Ended, then the emergency key again (a new alarm): a new emergency, no run-out.
        let id = n.emergency_call(bs7, 5007).await;
        packet(&n.state, bs7, protocol::build_call_cause(protocol::CALL_GROUP_IDLE, &id, 0)).await;
        assert_eq!(clear(&n.state, 5007, None).await, ClearResult::Station);
        n.state.telemetry.write().await.stations.get_mut("bs7").unwrap().emergencies.insert(5007);
        track(&n.state, &mut seen).await;
        n.state.telemetry.write().await.stations.get_mut("bs7").unwrap().emergencies.remove(&5007);
        track(&n.state, &mut seen).await;
        back(60).await;
        track(&n.state, &mut seen).await;
        assert_eq!(held(snapshot(&n.state).await), vec![(5007, false)]);
    }

    #[tokio::test]
    async fn ending_a_radios_emergency_keeps_it_listed_and_sends_the_text() {
        use crate::config::{EmergencyConfig, EmergencyEndText};
        let mut n = net().await;
        let bs7 = n.bs[7].0;
        let texts = |msgs: &[Vec<u8>]| -> Vec<String> {
            msgs.iter().filter(|p| p.windows(4).any(|w| w[0] == 0x82 && w[1] == 0x00 && w[3] == 0x01))
                .map(|p| { let at = p.windows(4).position(|w| w[0] == 0x82 && w[1] == 0x00 && w[3] == 0x01).unwrap(); p[at + 4..].iter().map(|b| *b as char).collect() }).collect()
        };
        // Off (the default): ended, listed as ended, no text.
        n.emergency_call(bs7, 5007).await;
        assert_eq!(clear(&n.state, 5007, Some("dispatch")).await, ClearResult::Station);
        assert_eq!(list(&snapshot(&n.state).await), vec![(5007, "held", Some(91), true)]);
        assert!(texts(&drain(&mut n.bs[7].1)).is_empty(), "no text while it is off");

        // German: the radio's station gets the text, nobody else.
        *n.state.emergency_cfg.write().unwrap() = EmergencyConfig { end_text: EmergencyEndText::De, sender_issi: 9000, ended_minutes: 0 };
        n.emergency_call(bs7, 5007).await;
        assert_eq!(list(&snapshot(&n.state).await), vec![(5007, "call", Some(91), false)], "a new emergency call is live again");
        assert_eq!(clear(&n.state, 5007, Some("dispatch")).await, ClearResult::Station);
        assert_eq!(texts(&drain(&mut n.bs[7].1)), vec!["Notruf von der Leitstelle beendet. Bitte Notruf-Modus am Gerät beenden.".to_string()]);
        for (i, (_, rx, _)) in n.bs.iter_mut().enumerate() { if i != 7 { assert!(texts(&drain(rx)).is_empty()); } }

        // English, and "End emergency" again on the held entry sends it again.
        *n.state.emergency_cfg.write().unwrap() = EmergencyConfig { end_text: EmergencyEndText::En, sender_issi: 9000, ended_minutes: 0 };
        assert_eq!(clear(&n.state, 5007, None).await, ClearResult::Station);
        assert_eq!(texts(&drain(&mut n.bs[7].1)), vec!["Emergency ended by dispatch. Please leave emergency mode on your radio.".to_string()]);

        // Held, and its station is not known from telemetry: still ended (text only).
        assert!(dismiss(&n.state, 5007).await);
        let bs9 = n.bs[9].0;
        let id = n.emergency_call(bs9, 5009).await;
        idle(&mut n, bs9, &id).await;
        n.state.telemetry.write().await.last_registration.remove(&5009);
        assert_eq!(clear(&n.state, 5009, None).await, ClearResult::NoControl);
        assert_eq!(texts(&drain(&mut n.bs[9].1)).len(), 1);
        assert!(dismiss(&n.state, 5009).await);

        // A radio without an emergency gets no text; an app never does.
        assert_eq!(clear(&n.state, 5008, None).await, ClearResult::Station);
        assert!(texts(&drain(&mut n.bs[8].1)).is_empty());
        let app = n.apps[0].0;
        n.emergency_call(app, 4013).await;
        assert_eq!(clear(&n.state, 4013, None).await, ClearResult::Sent);
        for (_, rx, _) in n.bs.iter_mut() { assert!(texts(&drain(rx)).is_empty()); }
        for (_, rx) in n.apps.iter_mut() { assert!(texts(&drain(rx)).is_empty()); }
    }

    #[test]
    fn the_emergency_section_reads_and_is_left_out_while_unset() {
        use crate::config::{Config, EmergencyConfig, EmergencyEndText};
        let c: Config = toml::from_str("[emergency]\nend_text = \"en\"\nsender_issi = 9000\n").unwrap();
        assert_eq!(c.emergency, EmergencyConfig { end_text: EmergencyEndText::En, sender_issi: 9000, ended_minutes: 0 });
        assert!(c.emergency.validate().is_ok());
        assert!(toml::to_string(&c).unwrap().contains("[emergency]"));
        assert!(!toml::to_string(&Config::default()).unwrap().contains("[emergency]"));
        assert!(EmergencyConfig { end_text: EmergencyEndText::De, sender_issi: 0, ended_minutes: 0 }.validate().is_err(), "a text needs a sender");
        let c: Config = toml::from_str("[emergency]\nended_minutes = 5\n").unwrap();
        assert_eq!(c.emergency.ended_minutes, 5);
        assert!(toml::to_string(&c).unwrap().contains("ended_minutes = 5"));
        assert!(EmergencyConfig { ended_minutes: 241, ..Default::default() }.validate().is_err());
        assert_eq!(EmergencyConfig::default().end_text(), None);
        assert_eq!(text_sds("Gerät €", 7), vec![0x82, 0x00, 7, 0x01, b'G', b'e', b'r', 0xE4, b't', b' ', b'?']);
    }

    #[tokio::test]
    async fn the_message_from_a_station_or_a_peer_is_ignored() {
        let mut n = net().await;
        let bs0 = n.bs[0].0;
        packet(&n.state, bs0, protocol::build_service(protocol::SERVICE_EMERGENCY_CLEAR, "{}")).await;
        packet(&n.state, bs0, protocol::build_service(protocol::SERVICE_EMERGENCY_CLEAR, r#"{"issi":5000,"cleared":true}"#)).await;
        let (peer, _peer_rx) = client(&n.state, ClientMode::Peer).await;
        packet(&n.state, peer, protocol::build_service(protocol::SERVICE_EMERGENCY_CLEAR, "{}")).await;
        {
            let inner = n.state.inner.read().await;
            assert!(!inner.emergency_clear_terminals.contains(&bs0) && !inner.emergency_clear_terminals.contains(&peer));
            assert!(inner.emergency_clear_acks.is_empty());
        }
        // An app may confirm only for its own ISSI.
        let app = n.apps[0].0;
        packet(&n.state, app, protocol::build_service(protocol::SERVICE_EMERGENCY_CLEAR, r#"{"issi":4015,"cleared":true}"#)).await;
        assert!(n.state.inner.read().await.emergency_clear_acks.is_empty());
        // A radio behind a peer server: that server's emergency.
        packet(&n.state, peer, protocol::build_subscriber_message(protocol::SUB_REGISTER, 6000, &[91])).await;
        assert_eq!(clear(&n.state, 6000, None).await, ClearResult::Remote);
        // The connection ends: its acceptance is forgotten.
        n.state.cleanup_client(app).await;
        assert!(!n.state.inner.read().await.emergency_clear_terminals.contains(&app));
        n.drain_all();
    }

    #[tokio::test]
    async fn ending_from_the_dashboard_needs_the_radio_actions_right() {
        use axum::extract::State;
        let dir = std::env::temp_dir().join(format!("brew-emg-{}", uuid::Uuid::new_v4().simple()));
        std::fs::create_dir_all(&dir).unwrap();
        let mut config = crate::config::Config::default();
        config.storage.enabled = false;
        config.sms_center.enabled = false;
        config.dashboard.users_file = dir.join("users.json");
        let state = Arc::new(AppState::new(config, dir.join("brew.toml")).0);
        state.dash_users.upsert("admin", "adminpw1", true, &[]).unwrap();
        state.dash_users.upsert("look", "lookpw12", false, &["radioctl".into()]).unwrap();
        state.dash_users.upsert("disp", "disppw12", false, &["radioctl_manage".into()]).unwrap();
        let basic = |u: &str, p: &str| {
            use base64::Engine;
            let mut h = axum::http::HeaderMap::new();
            h.insert(axum::http::header::AUTHORIZATION, format!("Basic {}", base64::engine::general_purpose::STANDARD.encode(format!("{u}:{p}"))).parse().unwrap());
            h
        };
        let call = |h: axum::http::HeaderMap| crate::dashboard::emergency_clear(State(state.clone()), h, axum::Json(crate::dashboard::EmergencyClearRequest { issi: 4013 }));
        assert_eq!(call(basic("look", "lookpw12")).await.status(), axum::http::StatusCode::FORBIDDEN, "seeing the page is not sending");
        assert_eq!(call(axum::http::HeaderMap::new()).await.status(), axum::http::StatusCode::FORBIDDEN, "never for Viewer");
        let r = call(basic("disp", "disppw12")).await;
        assert_eq!(r.status(), axum::http::StatusCode::OK);
        let body = axum::body::to_bytes(r.into_body(), 4096).await.unwrap();
        assert_eq!(serde_json::from_slice::<serde_json::Value>(&body).unwrap(), serde_json::json!({"result":"not_found","cleared":null}));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
