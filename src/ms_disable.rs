//! Temporary disable ("stun") and enable of radios, extension `ms-disable`.
//!
//! The server owns the list. A station that announced `ms-disable` is told
//! `{"issi":N,"disable":bool}` (`SERVICE_MS_DISABLE`), sends the radio
//! D-DISABLE / D-ENABLE (ETSI TS 100 392-7 clause 5.4) and answers with what
//! the radio said. A radio that was away gets the command when it registers.
//! An enable stays pending until a radio confirms it, so one that was off
//! during the unstun is not left disabled.

use crate::protocol;
use crate::state::{AppState, ClientId, Inner};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use tracing::{info, warn};

pub const CAPABILITY: &str = "ms-disable";

/// What a radio last answered.
#[derive(Debug, Clone, serde::Serialize)]
pub struct Report {
    pub disabled: bool,
    /// Enable/disable result of U-DISABLE STATUS (TS 100 392-7 table A.53), 0 = successful.
    pub result: u8,
    pub station: String,
    pub at_ms: u64,
}

/// The list on disk and as replicated to an HA Standby. `disabled` are
/// stunned radios, `enabling` radios that have not confirmed an enable yet.
#[derive(Debug, Clone, Default, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct StunList {
    pub disabled: Vec<u32>,
    pub enabling: Vec<u32>,
}

pub struct Stuns {
    path: PathBuf,
    list: Mutex<StunList>,
    /// Bumped on every change; 0: there never was a list.
    revision: AtomicU64,
    reports: Mutex<HashMap<u32, Report>>,
}

impl Stuns {
    pub fn open(path: PathBuf) -> Self {
        let (list, revision) = match std::fs::read(&path) {
            Ok(bytes) => match serde_json::from_slice(&bytes) {
                Ok(l) => (l, 1),
                Err(e) => {
                    // Kept aside: losing it silently would leave radios stunned with no way back.
                    let aside = path.with_extension(format!("corrupt-{}", crate::telemetry::now_ms()));
                    tracing::error!(path = %path.display(), error = %e, moved_to = %aside.display(), "stun list unreadable; starting empty");
                    let _ = std::fs::rename(&path, &aside);
                    (StunList::default(), 0)
                }
            },
            Err(e) => {
                if e.kind() != std::io::ErrorKind::NotFound {
                    tracing::error!(path = %path.display(), error = %e, "cannot read the stun list; starting empty");
                }
                (StunList::default(), 0)
            }
        };
        Self { path, list: Mutex::new(list), revision: AtomicU64::new(revision), reports: Default::default() }
    }

    fn get(&self) -> StunList {
        self.list.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }

    fn reports(&self) -> std::sync::MutexGuard<'_, HashMap<u32, Report>> {
        self.reports.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Changes the list and writes it; the change applies even if writing fails.
    fn edit(&self, f: impl FnOnce(&mut StunList)) -> std::io::Result<()> {
        let mut list = self.list.lock().unwrap_or_else(|e| e.into_inner());
        f(&mut list);
        self.revision.fetch_add(1, Ordering::SeqCst);
        if let Some(parent) = self.path.parent().filter(|p| !p.as_os_str().is_empty()) {
            std::fs::create_dir_all(parent)?;
        }
        let tmp = self.path.with_extension("json.tmp");
        std::fs::write(&tmp, serde_json::to_vec_pretty(&*list).map_err(std::io::Error::other)?)?;
        std::fs::rename(&tmp, &self.path)
    }

    pub fn revision(&self) -> u64 {
        self.revision.load(Ordering::SeqCst)
    }

    /// For the HA Standby.
    pub fn export(&self) -> Vec<u8> {
        serde_json::to_vec(&self.get()).unwrap_or_default()
    }

    /// Replaces the list with the Active node's.
    pub fn import(&self, json: &[u8]) -> anyhow::Result<()> {
        let new: StunList = serde_json::from_slice(json)?;
        self.reports().clear();
        self.edit(|l| *l = new)?;
        Ok(())
    }
}

#[derive(Debug, serde::Serialize)]
pub struct Entry {
    pub issi: u32,
    /// Wanted state: true stunned, false an enable not yet confirmed.
    pub disable: bool,
    pub report: Option<Report>,
}

pub enum ApplyError {
    Invalid,
    /// HA Standby: the Active node's list would overwrite the change.
    Standby,
    Save(std::io::Error),
}

fn message(issi: u32, disable: bool) -> Vec<u8> {
    protocol::build_service(protocol::SERVICE_MS_DISABLE, &serde_json::json!({"issi": issi, "disable": disable}).to_string())
}

fn send(inner: &Inner, to: ClientId, packet: Vec<u8>) {
    if let Some(c) = inner.clients.get(&to) { let _ = c.tx.send(packet); }
}

pub fn list(state: &AppState) -> Vec<Entry> {
    let cfg = state.ms_disable.get();
    let reports = state.ms_disable.reports();
    cfg.disabled.iter().map(|i| (*i, true))
        .chain(cfg.enabling.iter().map(|i| (*i, false)))
        .map(|(issi, disable)| Entry { issi, disable, report: reports.get(&issi).cloned() })
        .collect()
}

/// Stuns or unstuns `issi` and tells every capable station: the one that has
/// the radio sends the command, the others only note the state.
pub async fn apply(state: &Arc<AppState>, issi: u32, disable: bool) -> Result<(), ApplyError> {
    if issi == 0 || issi > 0xFF_FFFF {
        return Err(ApplyError::Invalid);
    }
    if state.config.ha.enabled && state.ha.role() != crate::ha::Role::Active {
        return Err(ApplyError::Standby);
    }
    let saved = state.ms_disable.edit(|c| {
        c.disabled.retain(|i| *i != issi);
        c.enabling.retain(|i| *i != issi);
        let list = if disable { &mut c.disabled } else { &mut c.enabling };
        list.push(issi);
        list.sort_unstable();
    });
    state.ms_disable.reports().remove(&issi);
    warn!(issi, disable, "radio stun state changed from the dashboard");
    {
        let inner = state.inner.read().await;
        for id in inner.clients.keys().copied().filter(|id| crate::handover::announced(&inner, *id, CAPABILITY)) {
            send(&inner, id, message(issi, disable));
        }
    }
    saved.map_err(ApplyError::Save)
}

/// A station announced itself: give it the whole list.
pub async fn sync_station(state: &Arc<AppState>, station: ClientId) {
    let entries = list(state);
    let inner = state.inner.read().await;
    if !crate::handover::announced(&inner, station, CAPABILITY) { return; }
    for e in entries {
        send(&inner, station, message(e.issi, e.disable));
    }
}

/// `issi` registered on `station`.
pub async fn on_registered(state: &Arc<AppState>, station: ClientId, issi: u32) {
    let list = state.ms_disable.get();
    let disable = if list.disabled.contains(&issi) {
        true
    } else if list.enabling.contains(&issi) {
        false
    } else {
        return;
    };
    let inner = state.inner.read().await;
    if crate::handover::announced(&inner, station, CAPABILITY) {
        send(&inner, station, message(issi, disable));
    }
}

#[derive(serde::Deserialize)]
struct Answer {
    issi: u32,
    disabled: bool,
    result: u8,
}

/// A station's `SERVICE_MS_DISABLE`: `{"issi":N,"disabled":bool,"result":N}`.
/// Only taken from the station the radio is registered on.
pub async fn handle_report(state: &Arc<AppState>, source: ClientId, json: &str) {
    let answer: Answer = match serde_json::from_str(json) {
        Ok(a) => a,
        Err(e) => {
            warn!(%source, error = %e, json, "malformed MS disable report");
            return;
        }
    };
    let station = {
        let inner = state.inner.read().await;
        if !crate::handover::announced(&inner, source, CAPABILITY)
            || inner.subscribers.get(&answer.issi).is_none_or(|s| s.client_id != source)
        {
            warn!(%source, issi = answer.issi, "MS disable report ignored: not the radio's station");
            return;
        }
        inner.clients.get(&source).and_then(|c| c.username.clone()).unwrap_or_default()
    };
    info!(%source, issi = answer.issi, disabled = answer.disabled, result = answer.result, "radio answered stun command");
    // U-DISABLE STATUS carries the radio's resulting state as well as the result of the request
    // (EN 300 392-7 clause A.6.3; the MS stays in its previous state on a rejection, clause 5.4.6).
    // A radio that reports itself enabled is enabled, whatever the result says: some radios
    // answer an enable with "address mismatch" and are enabled all the same.
    let done = !answer.disabled && state.ms_disable.get().enabling.contains(&answer.issi);
    if done && answer.result != 0 {
        info!(%source, issi = answer.issi, result = answer.result, "radio reports itself enabled although it rejected the enable command");
    }
    if done {
        state.ms_disable.reports().remove(&answer.issi);
        if let Err(e) = state.ms_disable.edit(|c| c.enabling.retain(|i| *i != answer.issi)) {
            warn!(error = %e, "stun list not saved");
        }
    } else {
        let report = Report { disabled: answer.disabled, result: answer.result, station, at_ms: crate::telemetry::now_ms() };
        state.ms_disable.reports().insert(answer.issi, report);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::{Client, ClientMode};
    use tokio::sync::mpsc;

    fn state() -> (Arc<AppState>, std::path::PathBuf) {
        let path = std::env::temp_dir().join(format!("brew-stun-{}.toml", uuid::Uuid::new_v4()));
        let mut c = crate::config::Config::default();
        c.storage.enabled = false;
        c.sms_center.enabled = false;
        c.ms_disable.path = std::env::temp_dir().join(format!("brew-stun-{}.json", uuid::Uuid::new_v4()));
        std::fs::write(&path, toml::to_string(&c).unwrap()).unwrap();
        (Arc::new(AppState::new(c, path.clone()).0), path)
    }

    async fn station(state: &Arc<AppState>) -> (ClientId, mpsc::UnboundedReceiver<Vec<u8>>) {
        let id = uuid::Uuid::new_v4();
        let (tx, mut rx) = mpsc::unbounded_channel();
        state.inner.write().await.clients.insert(id, Client { tx, mode: ClientMode::Basestation, username: Some("st1".into()), remote_addr: None, client_ip: None, connected_at_ms: 0, version: protocol::ConnVersion::V0, version_announced: true });
        crate::carriers::handle_bts_info(state, id, r#"{"mcc":232,"mnc":5,"cells":[],"capabilities":["ms-disable"]}"#).await;
        while rx.try_recv().is_ok() {}
        (id, rx)
    }

    fn commands(rx: &mut mpsc::UnboundedReceiver<Vec<u8>>) -> Vec<serde_json::Value> {
        std::iter::from_fn(|| rx.try_recv().ok())
            .filter(|m| m.get(1) == Some(&protocol::SERVICE_MS_DISABLE))
            .map(|m| serde_json::from_slice(&m[2..m.len() - 1]).unwrap())
            .collect()
    }

    #[tokio::test]
    async fn stun_reaches_stations_and_the_enable_stays_until_a_radio_confirms_it() {
        let (state, path) = state();
        let (id, mut rx) = station(&state).await;
        assert!(apply(&state, 4013, true).await.is_ok());
        assert_eq!(commands(&mut rx), vec![serde_json::json!({"issi": 4013, "disable": true})]);
        assert_eq!(Stuns::open(state.ms_disable.path.clone()).get().disabled, vec![4013]);

        on_registered(&state, id, 4013).await;
        assert_eq!(commands(&mut rx).len(), 1);

        assert!(apply(&state, 4013, false).await.is_ok());
        assert_eq!(commands(&mut rx), vec![serde_json::json!({"issi": 4013, "disable": false})]);
        // A report from a station the radio is not on changes nothing.
        handle_report(&state, id, r#"{"issi":4013,"disabled":false,"result":0}"#).await;
        assert_eq!(list(&state).len(), 1);
        std::fs::remove_file(path).ok();
    }

    /// Isaac's report 2026-12-13: the radio was enabled again but answered D-ENABLE with
    /// "address mismatch"; it stayed "enable pending". Its resulting status counts.
    #[tokio::test]
    async fn a_radio_that_reports_itself_enabled_leaves_the_list_whatever_the_result() {
        let (state, path) = state();
        let (id, _rx) = station(&state).await;
        state.inner.write().await.subscribers.insert(4013, crate::state::Subscriber { client_id: id, groups: Default::default(), mode: ClientMode::Basestation, route: Default::default() });
        assert!(apply(&state, 4013, true).await.is_ok());
        handle_report(&state, id, r#"{"issi":4013,"disabled":true,"result":0}"#).await;
        assert!(apply(&state, 4013, false).await.is_ok());
        // Still disabled after a rejected enable: stays pending, with the reason.
        handle_report(&state, id, r#"{"issi":4013,"disabled":true,"result":1}"#).await;
        assert_eq!(state.ms_disable.get().enabling, vec![4013]);
        assert_eq!(state.ms_disable.reports().get(&4013).map(|r| r.result), Some(1));
        // Enabled, although the radio answered "address mismatch": done.
        handle_report(&state, id, r#"{"issi":4013,"disabled":false,"result":1}"#).await;
        assert!(state.ms_disable.get().enabling.is_empty(), "no longer enable pending");
        assert!(list(&state).is_empty());
        std::fs::remove_file(path).ok();
    }

    #[tokio::test]
    async fn the_standby_takes_over_the_list_of_the_active_node() {
        let (active, a) = state();
        let (standby, b) = state();
        assert_eq!(standby.ms_disable.revision(), 0);
        assert!(apply(&active, 4013, true).await.is_ok());
        assert!(apply(&standby, 7, true).await.is_ok());
        standby.ms_disable.import(&active.ms_disable.export()).unwrap();
        assert_eq!(Stuns::open(standby.ms_disable.path.clone()).get().disabled, vec![4013]);
        std::fs::remove_file(a).ok();
        std::fs::remove_file(b).ok();
    }
}
