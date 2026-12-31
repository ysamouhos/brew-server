//! The owner of a group call ended it (extension `group-release`,
//! `SERVICE_GROUP_RELEASE`).
//!
//! Over Brew a group call is a row of overs, each with its own identifier and
//! ended by GROUP_IDLE. After that every station keeps the call up for its own
//! hang time. When the radio that set the call up releases it (U-DISCONNECT of
//! the call owner, TS 100 392-2 V3.10.1 clause 14.5.2.3.1), its station can say
//! so here, and the other stations of that call that named the extension in
//! their `SERVICE_BTS_INFO` are told to release it at once.
//!
//! The call is named by the identifier of its last over, so a call that has
//! gone on with another over in the meantime is not touched. The legs of a
//! talkgroup pool end with the call they copy. Federation peers, links to
//! other networks and apps are not told; they see the end of the over as before.

use crate::{
    protocol,
    state::{ActiveCall, AppState, CallKind, ClientId, Inner},
};
use std::{
    collections::HashSet,
    sync::Arc,
    time::{Duration, Instant},
};
use uuid::Uuid;

/// Capability in `SERVICE_BTS_INFO` (and extension in `X-Brew-Extensions`).
pub const CAPABILITY: &str = "group-release";

/// How long the last over of a group is remembered: longer than any hang time
/// a station can be set to (300 s).
const KEEP: Duration = Duration::from_secs(360);

/// The last over of a group that ended (kept per group in `Inner::ended_overs`).
#[derive(Debug, Clone)]
pub struct EndedOver {
    pub id: Uuid,
    /// The call this over is a pool leg of, else `id`.
    pub origin: Uuid,
    /// Every connection that was in the call, the talker's included.
    pub parties: HashSet<ClientId>,
    pub at: Instant,
}

/// A group call ended with GROUP_IDLE.
pub fn note_end(inner: &mut Inner, id: Uuid, call: &ActiveCall) {
    if call.kind != CallKind::Group {
        return;
    }
    let now = Instant::now();
    inner.ended_overs.retain(|_, o| now.duration_since(o.at) < KEEP);
    let mut parties = call.peers.clone();
    parties.insert(call.owner);
    inner.ended_overs.insert(call.destination, EndedOver { id, origin: id, parties, at: now });
}

/// `leg` belongs to the same pool call as `origin` and ended with it, and so
/// did everything that ended with `leg`.
pub fn note_leg(inner: &mut Inner, leg: Uuid, origin: Uuid) {
    for o in inner.ended_overs.values_mut().filter(|o| o.origin == leg) {
        o.origin = origin;
    }
}

/// `SERVICE_GROUP_RELEASE` from a station: the owner of the call whose last
/// over was `uuid` released it. Passed on to the other stations of the call.
pub async fn handle(state: &Arc<AppState>, source: ClientId, json: &str) {
    #[derive(serde::Deserialize)]
    struct Release {
        uuid: Uuid,
        issi: u32,
    }
    let r: Release = match serde_json::from_str(json.trim()) {
        Ok(r) => r,
        Err(e) => {
            tracing::warn!(%source, error = %e, json, "malformed group release service message");
            return;
        }
    };
    let mut inner = state.inner.write().await;
    if !crate::handover::announced(&inner, source, CAPABILITY) {
        tracing::debug!(%source, "SERVICE_GROUP_RELEASE from a connection that did not announce group-release ignored");
        return;
    }
    let Some(origin) = inner.ended_overs.values().find(|o| o.id == r.uuid && o.parties.contains(&source)).map(|o| o.origin) else {
        tracing::debug!(%source, uuid = %r.uuid, issi = r.issi, "group release for a call that is over or went on, ignored");
        return;
    };
    let groups: Vec<u32> = inner.ended_overs.iter().filter(|(_, o)| o.origin == origin).map(|(g, _)| *g).collect();
    for gssi in groups {
        // Somebody talks on the group again: that over goes on.
        if inner.calls.values().any(|c| c.kind == CallKind::Group && c.destination == gssi) {
            tracing::info!(%source, gssi, issi = r.issi, "group release: the group is in use again, not passed on");
            continue;
        }
        let Some(over) = inner.ended_overs.remove(&gssi) else { continue };
        let packet = protocol::build_service(
            protocol::SERVICE_GROUP_RELEASE,
            &serde_json::json!({ "uuid": over.id.to_string(), "issi": r.issi }).to_string(),
        );
        let mut told = 0;
        for id in over.parties.iter().filter(|id| **id != source && crate::handover::announced(&inner, **id, CAPABILITY)) {
            if let Some(c) = inner.clients.get(id) {
                let _ = c.tx.send(packet.clone());
                told += 1;
            }
        }
        tracing::info!(%source, uuid = %over.id, gssi, issi = r.issi, stations = told, "group call released by its owner");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        config::TalkgroupPoolConfig,
        protocol::ConnVersion,
        router::handle_packet,
        state::{Client, ClientMode},
    };
    use tokio::sync::mpsc;

    type Rx = mpsc::UnboundedReceiver<Vec<u8>>;

    /// A connection with radios in `groups`; a station that knows the extension names it.
    async fn connect(state: &Arc<AppState>, mode: ClientMode, groups: &[u32], capable: bool) -> (ClientId, Rx) {
        let (tx, rx) = mpsc::unbounded_channel();
        let id = Uuid::new_v4();
        {
            let mut inner = state.inner.write().await;
            inner.clients.insert(id, Client { tx, mode, version: ConnVersion::V0, version_announced: true, remote_addr: None, client_ip: None, connected_at_ms: 0, username: None });
            for g in groups {
                inner.group_clients.entry(*g).or_default().insert(id);
            }
        }
        if capable {
            crate::carriers::handle_bts_info(state, id, r#"{"mcc":232,"mnc":5,"cells":[],"capabilities":["group-release"]}"#).await;
        }
        (id, rx)
    }

    async fn station(state: &Arc<AppState>, groups: &[u32], capable: bool) -> (ClientId, Rx) {
        connect(state, ClientMode::Basestation, groups, capable).await
    }

    fn drain(rx: &mut Rx) -> Vec<Vec<u8>> {
        std::iter::from_fn(|| rx.try_recv().ok()).collect()
    }

    /// The releases in what a station was sent: (last over, ISSI).
    fn releases(rx: &mut Rx) -> Vec<(Uuid, u32)> {
        drain(rx)
            .iter()
            .filter(|p| p[0] == protocol::CLASS_SERVICE && p[1] == protocol::SERVICE_GROUP_RELEASE)
            .map(|p| {
                let v: serde_json::Value = serde_json::from_slice(&p[2..p.len() - 1]).unwrap();
                (v["uuid"].as_str().unwrap().parse().unwrap(), v["issi"].as_u64().unwrap() as u32)
            })
            .collect()
    }

    async fn talk(state: &Arc<AppState>, from: ClientId, issi: u32, gssi: u32) -> Uuid {
        let id = Uuid::new_v4();
        handle_packet(state.clone(), from, protocol::build_group_tx(&id, issi, gssi, 0)).await;
        id
    }

    async fn idle(state: &Arc<AppState>, from: ClientId, id: Uuid) {
        handle_packet(state.clone(), from, protocol::build_call_cause(protocol::CALL_GROUP_IDLE, &id, 0)).await;
    }

    async fn release(state: &Arc<AppState>, from: ClientId, id: Uuid, issi: u32) {
        let json = format!(r#"{{"uuid":"{id}","issi":{issi}}}"#);
        handle_packet(state.clone(), from, protocol::build_service(protocol::SERVICE_GROUP_RELEASE, &json)).await;
    }

    #[tokio::test]
    async fn the_other_capable_stations_of_the_call_are_told_once() {
        let state = AppState::for_test();
        let (a, mut a_rx) = station(&state, &[91], true).await;
        let (_b, mut b_rx) = station(&state, &[91], true).await;
        let (_old, mut old_rx) = station(&state, &[91], false).await;
        let (_other, mut other_rx) = station(&state, &[92], true).await;
        let (_app, mut app_rx) = connect(&state, ClientMode::Terminal, &[91], false).await;
        let id = talk(&state, a, 1001, 91).await;
        idle(&state, a, id).await;
        release(&state, a, id, 1001).await;
        assert_eq!(releases(&mut b_rx), vec![(id, 1001)]);
        assert!(releases(&mut a_rx).is_empty(), "nothing back to the sender");
        assert!(releases(&mut old_rx).is_empty(), "a station without the extension sees what it always saw");
        assert!(releases(&mut other_rx).is_empty(), "not in the call");
        assert!(releases(&mut app_rx).is_empty());
        release(&state, a, id, 1001).await;
        assert!(releases(&mut b_rx).is_empty(), "the call is gone");
    }

    #[tokio::test]
    async fn the_owner_may_release_after_an_answer_from_another_station() {
        let state = AppState::for_test();
        let (a, _a_rx) = station(&state, &[91], true).await;
        let (b, mut b_rx) = station(&state, &[91], true).await;
        let first = talk(&state, a, 1001, 91).await;
        idle(&state, a, first).await;
        let answer = talk(&state, b, 2002, 91).await;
        idle(&state, b, answer).await;
        release(&state, a, first, 1001).await;
        assert!(releases(&mut b_rx).is_empty(), "the call went on after that over");
        release(&state, a, answer, 1001).await;
        assert_eq!(releases(&mut b_rx), vec![(answer, 1001)]);
    }

    #[tokio::test]
    async fn a_running_over_is_not_cut() {
        let state = AppState::for_test();
        let (a, _a_rx) = station(&state, &[91], true).await;
        let (b, mut b_rx) = station(&state, &[91], true).await;
        let id = talk(&state, a, 1001, 91).await;
        release(&state, a, id, 1001).await;
        assert!(releases(&mut b_rx).is_empty(), "the over has not ended");
        idle(&state, a, id).await;
        talk(&state, b, 2002, 91).await;
        release(&state, a, id, 1001).await;
        assert!(releases(&mut b_rx).is_empty(), "somebody answered in the meantime");
    }

    #[tokio::test]
    async fn only_a_capable_station_of_the_call_may_release_it() {
        let state = AppState::for_test();
        let (a, _a_rx) = station(&state, &[91], true).await;
        let (_b, mut b_rx) = station(&state, &[91], true).await;
        let (stranger, _s_rx) = station(&state, &[92], true).await;
        let (old, _o_rx) = station(&state, &[91], false).await;
        let id = talk(&state, a, 1001, 91).await;
        idle(&state, a, id).await;
        release(&state, stranger, id, 1001).await;
        release(&state, old, id, 1001).await;
        handle_packet(state.clone(), a, protocol::build_service(protocol::SERVICE_GROUP_RELEASE, r#"{"uuid":"x"}"#)).await;
        assert!(releases(&mut b_rx).is_empty());
        release(&state, a, id, 1001).await;
        assert_eq!(releases(&mut b_rx), vec![(id, 1001)]);
    }

    #[tokio::test]
    async fn a_pool_call_is_released_on_all_its_groups() {
        let state = AppState::for_test();
        *state.pools.write().unwrap() =
            vec![TalkgroupPoolConfig { name: "Nord".into(), enabled: true, both_ways: true, groups: vec![91, 92, 93], ..Default::default() }];
        let (a, mut a_rx) = station(&state, &[91], true).await;
        let (b, mut b_rx) = station(&state, &[92], true).await;
        let (_c, mut c_rx) = station(&state, &[93], true).await;
        let leg_of = |rx: &mut Rx| {
            drain(rx).iter().rev().find(|p| p[0] == protocol::CLASS_CALL_CONTROL && p[1] == protocol::CALL_GROUP_TX).map(|p| Uuid::from_slice(&p[2..18]).unwrap()).unwrap()
        };
        let id = talk(&state, a, 1001, 91).await;
        let (leg_b, leg_c) = (leg_of(&mut b_rx), leg_of(&mut c_rx));
        idle(&state, a, id).await;
        release(&state, a, id, 1001).await;
        assert_eq!(releases(&mut b_rx), vec![(leg_b, 1001)], "each group's call by its own identifier");
        assert_eq!(releases(&mut c_rx), vec![(leg_c, 1001)]);

        // The last over came from a radio on another group of the pool.
        let id = talk(&state, a, 1001, 91).await;
        idle(&state, a, id).await;
        let answer = talk(&state, b, 2002, 92).await;
        let (leg_a, leg_c) = (leg_of(&mut a_rx), leg_of(&mut c_rx));
        idle(&state, b, answer).await;
        drain(&mut b_rx);
        release(&state, a, leg_a, 1001).await;
        assert_eq!(releases(&mut b_rx), vec![(answer, 1001)]);
        assert_eq!(releases(&mut c_rx), vec![(leg_c, 1001)]);

        // A radio answered in the leg itself, so that station's end ended the call.
        let id = talk(&state, a, 1001, 91).await;
        let (leg_b, leg_c) = (leg_of(&mut b_rx), leg_of(&mut c_rx));
        handle_packet(state.clone(), b, protocol::build_group_tx(&leg_b, 2002, 92, 0)).await;
        idle(&state, b, leg_b).await;
        drain(&mut b_rx);
        drain(&mut c_rx);
        release(&state, a, id, 1001).await;
        assert_eq!(releases(&mut b_rx), vec![(leg_b, 1001)]);
        assert_eq!(releases(&mut c_rx), vec![(leg_c, 1001)]);
    }

    /// Ten stations with thirty radios on three groups, every second station without the
    /// extension: only the stations of the released group that know it are told.
    #[tokio::test]
    async fn sim_ten_stations_thirty_radios() {
        let state = AppState::for_test();
        let groups = [2001u32, 2002, 2003];
        let mut stations = Vec::new();
        for s in 0..10usize {
            let capable = s % 2 == 0;
            let (id, rx) = station(&state, &[], capable).await;
            let mut mine = HashSet::new();
            for r in 0..3usize {
                let gssi = groups[(s + r * (s % 3)) % 3];
                let issi = 4000 + (s * 3 + r) as u32;
                handle_packet(state.clone(), id, protocol::build_subscriber_message(protocol::SUB_REGISTER, issi, &[])).await;
                handle_packet(state.clone(), id, protocol::build_subscriber_message(protocol::SUB_AFFILIATE, issi, &[gssi])).await;
                mine.insert(gssi);
            }
            stations.push((id, rx, capable, mine));
        }
        for gssi in groups {
            let owner = stations.iter().position(|s| s.2 && s.3.contains(&gssi)).unwrap();
            let from = stations[owner].0;
            let id = talk(&state, from, 4000 + owner as u32 * 3, gssi).await;
            idle(&state, from, id).await;
            release(&state, from, id, 4000).await;
            for (i, (_, rx, capable, mine)) in stations.iter_mut().enumerate() {
                let want = i != owner && *capable && mine.contains(&gssi);
                assert_eq!(releases(rx).len(), usize::from(want), "station {i}, group {gssi}");
            }
        }
    }
}
