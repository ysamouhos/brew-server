//! Tells the stations that this server is being updated or restarted
//! (extension `server-notice`, `SERVICE_SERVER_NOTICE`), so a planned
//! interruption is not reported as an outage.
//!
//! The work is done by `update.sh` on the host. It writes what it is doing
//! to `brew-update/notice.json` (see `self_update` for that directory); this
//! module watches the file and passes each change on to the Basestations that
//! named `server-notice` in their `SERVICE_BTS_INFO`. A station that connects
//! after the restart gets the last notice too, with the result and the two
//! versions. Nothing is sent to anybody else.

use std::{
    path::Path,
    sync::Arc,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use crate::{
    protocol,
    state::{AppState, ClientId, ClientMode, Inner},
};

/// Capability in `SERVICE_BTS_INFO` (and extension in `X-Brew-Extensions`).
pub const CAPABILITY: &str = "server-notice";
/// The file the update script writes, in [`crate::self_update::DIR`].
pub const FILE: &str = "notice.json";
/// A station that connects later than this after the last notice is not told.
const FRESH: Duration = Duration::from_secs(15 * 60);

const KINDS: &[&str] = &["update", "restart"];
/// `building`: the new version is being built, the server still runs.
/// `restarting`: the server stops now. `done`: it is back. `failed`: nothing
/// was restarted. `rolled_back`: the new version did not start, the old one runs.
const PHASES: &[&str] = &["building", "restarting", "done", "failed", "rolled_back"];

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Notice {
    /// Changes with every step (the script's clock in milliseconds).
    pub seq: u64,
    /// The same for all steps of one run.
    pub started_ms: u64,
    pub kind: String,
    pub phase: String,
    /// Version before and after ("" when not known).
    #[serde(default)]
    pub from: String,
    #[serde(default)]
    pub to: String,
}

fn version_ok(v: &str) -> bool {
    v.len() <= 32 && v.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '+' | '_'))
}

/// The notice in `dir`, if the file holds a valid one.
pub fn read(dir: &Path) -> Option<Notice> {
    let text = std::fs::read_to_string(dir.join(FILE)).ok()?;
    let n: Notice = serde_json::from_str(text.get(..4096).unwrap_or(&text)).ok()?;
    (KINDS.contains(&n.kind.as_str()) && PHASES.contains(&n.phase.as_str()) && version_ok(&n.from) && version_ok(&n.to)).then_some(n)
}

fn packet(n: &Notice) -> Vec<u8> {
    protocol::build_service(protocol::SERVICE_SERVER_NOTICE, &serde_json::to_string(n).unwrap_or_default())
}

fn wants(inner: &Inner, id: ClientId) -> bool {
    crate::handover::announced(inner, id, CAPABILITY)
}

/// The Basestations that asked for notices.
fn listeners(inner: &Inner) -> Vec<ClientId> {
    inner.clients.iter().filter(|(_, c)| c.mode == ClientMode::Basestation).map(|(id, _)| *id).filter(|id| wants(inner, *id)).collect()
}

/// For a station that just announced itself: the last notice, if it is recent.
pub fn for_station(inner: &Inner, id: ClientId, dir: &Path) -> Option<Vec<u8>> {
    if !wants(inner, id) {
        return None;
    }
    let n = read(dir)?;
    let now = SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_millis() as u64).unwrap_or(0);
    (now.saturating_sub(n.seq) <= FRESH.as_millis() as u64).then(|| packet(&n))
}

/// Watches the notice file and passes every change on.
pub async fn run(state: Arc<AppState>) {
    let dir = std::path::PathBuf::from(crate::self_update::DIR);
    // The update script on the host writes here; without the directory it stays silent.
    let _ = std::fs::create_dir_all(&dir);
    // What is there at start was written before this process: stations get it when they connect.
    let mut last = read(&dir).map(|n| n.seq);
    loop {
        tokio::time::sleep(Duration::from_secs(1)).await;
        let Some(n) = read(&dir) else { continue };
        if last == Some(n.seq) {
            continue;
        }
        last = Some(n.seq);
        let inner = state.inner.read().await;
        let to = listeners(&inner);
        tracing::info!(kind = %n.kind, phase = %n.phase, from = %n.from, to = %n.to, stations = to.len(), "server notice");
        let p = packet(&n);
        for id in to {
            if let Some(c) = inner.clients.get(&id) {
                let _ = c.tx.send(p.clone());
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write(dir: &Path, json: &str) {
        std::fs::create_dir_all(dir).unwrap();
        std::fs::write(dir.join(FILE), json).unwrap();
    }

    #[test]
    fn only_a_valid_notice_is_read() {
        let dir = std::env::temp_dir().join(format!("brew-notice-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(read(&dir), None, "no file");
        write(&dir, r#"{"seq":5,"started_ms":1,"kind":"update","phase":"building","from":"2.0.4","to":"2.0.5"}"#);
        let n = read(&dir).unwrap();
        assert_eq!((n.seq, n.kind.as_str(), n.phase.as_str(), n.from.as_str(), n.to.as_str()), (5, "update", "building", "2.0.4", "2.0.5"));
        write(&dir, r#"{"seq":6,"started_ms":1,"kind":"restart","phase":"restarting"}"#);
        assert_eq!(read(&dir).unwrap().to, "", "versions are optional");
        for bad in [
            r#"{"seq":7,"started_ms":1,"kind":"reboot","phase":"building"}"#,
            r#"{"seq":7,"started_ms":1,"kind":"update","phase":"exploding"}"#,
            r#"{"seq":7,"started_ms":1,"kind":"update","phase":"done","to":"<b>2.0.5</b>"}"#,
            r#"{"seq":"x","kind":"update","phase":"done"}"#,
            "not json",
        ] {
            write(&dir, bad);
            assert_eq!(read(&dir), None, "{bad}");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_packet_is_a_service_message_with_the_notice() {
        let n = Notice { seq: 9, started_ms: 3, kind: "update".into(), phase: "done".into(), from: "2.0.4".into(), to: "2.0.5".into() };
        let p = packet(&n);
        assert_eq!((p[0], p[1], *p.last().unwrap()), (protocol::CLASS_SERVICE, protocol::SERVICE_SERVER_NOTICE, 0));
        let v: serde_json::Value = serde_json::from_slice(&p[2..p.len() - 1]).unwrap();
        assert_eq!(v, serde_json::json!({"seq":9,"started_ms":3,"kind":"update","phase":"done","from":"2.0.4","to":"2.0.5"}));
    }
}
