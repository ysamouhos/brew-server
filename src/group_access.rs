//! Who may use a group (`[group_access."GSSI"]`): an allow list (only the
//! listed ISSIs) or a block list (everyone but the listed ISSIs); no entry or
//! an empty list leaves the group open. `rx_only` makes radios listeners only
//! (all, or the ones in `rx_only_issis`). The server records an affiliation
//! only for an admitted ISSI and drops a group call from one that may not
//! talk (emergency calls always pass), so such a radio neither talks on the
//! group across the network nor (when not admitted) pulls the group's calls
//! to its station.
//!
//! A Basestation that announced the `group-access` capability gets the lists
//! (`SERVICE_GROUP_ACCESS`) after each `SERVICE_BTS_INFO` and on every change,
//! and refuses the attachment or the request to talk on the air itself. Base
//! Brew has no such message, so a Basestation without it still lets the radio
//! attach and talk locally.
//!
//! A Terminal (an app) that was offered `group-access` asks for the table by
//! sending an empty `SERVICE_GROUP_ACCESS` after its `SUB_REGISTER`. It then
//! gets, now and on every change, only the verdict for the ISSIs registered
//! through that connection: which groups it may not join or only listen to,
//! never who else is listed.
//!
//! Managed talkgroups (`[talkgroups] managed`): only allowed groups may be
//! used (`AppState::group_listed`: `[talkgroups] allowed`, or a group of a
//! pool or linked talkgroup). The same checks then refuse every other group, and
//! `SERVICE_GROUP_ACCESS` carries `"managed":true` and the `"listed"` GSSIs so
//! a Basestation refuses the attachment on the air too. A Basestation that
//! does not know these fields ignores them. Off, nothing changes.
//!
//! Edited live on the dashboard's Directory page and written to the config
//! file without a restart.

use crate::config::{GroupAccessConfig, GroupAccessMode};
use crate::state::{AppState, ClientId, ClientMode, Inner};
use axum::{
    extract::State,
    http::StatusCode,
    response::{IntoResponse, Response},
    Json,
};
use serde::Deserialize;
use std::{collections::BTreeMap, sync::Arc};

const MAX_ISSIS: usize = 5_000;

/// Capability in `SERVICE_BTS_INFO` (and extension in `X-Brew-Extensions`) for
/// `SERVICE_GROUP_ACCESS`.
pub const CAPABILITY: &str = "group-access";

/// `SERVICE_GROUP_ACCESS` for every Basestation that announced the
/// `group-access` capability (or only for `only`): the whole table,
/// `{"groups":[{"gssi":N,"mode":"allow"|"block","issis":[..],"rx_only":bool,
/// "rx_only_issis":[..],"talk_issis":[..]}]}`, groups sorted by GSSI
/// (`talk_issis` only when the group has a list of talkers). An empty list means every
/// group is open. With managed talkgroups also `"managed":true` and
/// `"listed":[GSSI,..]`: no other group may be attached.
pub fn updates(state: &AppState, inner: &Inner, only: Option<ClientId>) -> Vec<(ClientId, Vec<u8>)> {
    let table = state.group_rules();
    let mut groups: Vec<(u32, GroupAccessConfig)> = table.into_iter().filter_map(|(k, a)| Some((k.trim().parse().ok()?, a))).filter(|(_, a)| !a.is_open()).collect();
    groups.sort_by_key(|(g, _)| *g);
    let managed = state.talkgroups_managed().then(|| state.listed_groups());
    let with_managed = |mut body: serde_json::Value| {
        if let Some(listed) = &managed {
            body["managed"] = true.into();
            body["listed"] = serde_json::json!(listed);
        }
        crate::protocol::build_service(crate::protocol::SERVICE_GROUP_ACCESS, &body.to_string())
    };
    let full = with_managed(serde_json::json!({ "groups": groups.iter().map(|(gssi, a)| {
        let mut g = serde_json::json!({ "gssi": gssi, "mode": a.mode, "issis": a.issis, "rx_only": a.rx_only, "rx_only_issis": a.rx_only_issis });
        if !a.talk_issis.is_empty() {
            g["talk_issis"] = serde_json::json!(a.talk_issis);
        }
        g
    }).collect::<Vec<_>>() }));
    // A terminal gets only the verdict for its own ISSIs: groups it may not
    // join ("refused") or only listen to ("listen"); open ones are left out.
    let verdicts = |own: &[u32]| {
        let groups: Vec<serde_json::Value> = groups
            .iter()
            .filter_map(|(gssi, a)| {
                let access = if !own.iter().any(|i| a.permits(*i)) { "refused" } else if !own.iter().any(|i| a.may_talk(*i)) { "listen" } else { return None };
                Some(serde_json::json!({ "gssi": gssi, "access": access }))
            })
            .collect();
        with_managed(serde_json::json!({ "groups": groups }))
    };
    inner
        .clients
        .keys()
        .filter(|id| only.is_none_or(|o| o == **id))
        .filter_map(|id| {
            if crate::handover::announced(inner, *id, CAPABILITY) {
                Some((*id, full.clone()))
            } else if inner.group_access_terminals.contains(id) {
                let own: Vec<u32> = inner.subscribers.iter().filter(|(_, s)| s.client_id == *id).map(|(issi, _)| *issi).collect();
                Some((*id, verdicts(&own)))
            } else {
                None
            }
        })
        .collect()
}

/// An empty `SERVICE_GROUP_ACCESS` from a Terminal, or from a Basestation
/// login without cells (the app in Basestation mode): it takes up the
/// `group-access` offer. It gets the verdicts for its own ISSIs now and on
/// every change. A station that announced `group-access` in its
/// `SERVICE_BTS_INFO` gets the whole table instead; peers are ignored.
pub async fn handle_terminal_request(state: &AppState, source: ClientId) {
    let mut inner = state.inner.write().await;
    if inner.clients.get(&source).is_none_or(|c| !matches!(c.mode, ClientMode::Terminal | ClientMode::Basestation)) {
        tracing::debug!(%source, "SERVICE_GROUP_ACCESS from a peer ignored");
        return;
    }
    inner.group_access_terminals.insert(source);
    for (to, packet) in updates(state, &inner, Some(source)) {
        if let Some(client) = inner.clients.get(&to) { let _ = client.tx.send(packet); }
    }
}

fn snapshot(state: &AppState) -> BTreeMap<String, GroupAccessConfig> {
    state.group_access.read().map(|g| g.clone()).unwrap_or_default()
}

/// ISSIs separated by commas, semicolons, spaces or new lines.
pub fn parse_issis(text: &str) -> Result<Vec<u32>, String> {
    let mut out = Vec::new();
    for t in text.split([',', ';', ' ', '\t', '\n', '\r']).map(str::trim).filter(|t| !t.is_empty()) {
        match t.parse::<u32>() {
            Ok(n) if (1..=0xFF_FFFF).contains(&n) => if !out.contains(&n) { out.push(n) },
            _ => return Err(format!("'{t}' is not an ISSI (1 to 16777215)")),
        }
    }
    if out.len() > MAX_ISSIS {
        return Err(format!("at most {MAX_ISSIS} ISSIs per group"));
    }
    out.sort_unstable();
    Ok(out)
}

/// A list as typed on the dashboard: ISSIs and names of ISSI groups
/// (`[issi_groups]`), separated like `parse_issis`. A name must exist.
fn parse_list(text: &str, groups: &BTreeMap<String, Vec<u32>>) -> Result<(Vec<u32>, Vec<String>), String> {
    let (mut numbers, mut names) = (Vec::new(), Vec::new());
    for t in text.split([',', ';', ' ', '\t', '\n', '\r']).map(str::trim).filter(|t| !t.is_empty()) {
        if t.chars().all(|c| c.is_ascii_digit()) {
            numbers.push(t);
        } else if groups.contains_key(t) {
            if !names.iter().any(|n| n == t) { names.push(t.to_owned()); }
        } else {
            return Err(format!("'{t}' is neither an ISSI nor an ISSI group"));
        }
    }
    names.sort();
    Ok((parse_issis(&numbers.join(" "))?, names))
}

fn issi_groups_snapshot(state: &AppState) -> BTreeMap<String, Vec<u32>> {
    state.issi_groups.read().map(|g| g.clone()).unwrap_or_default()
}

/// `GET /api/issi-groups`: name -> ISSIs.
pub async fn issi_groups(State(state): State<Arc<AppState>>) -> Json<BTreeMap<String, Vec<u32>>> {
    Json(issi_groups_snapshot(&state))
}

#[derive(Debug, Deserialize)]
pub struct IssiGroupRequest {
    pub name: String,
    /// ISSIs as text (commas, spaces or new lines); at least one.
    #[serde(default)]
    pub issis: String,
    /// The name the group had: renames it, also where a talkgroup or a WAP entry names it.
    #[serde(default)]
    pub rename_from: Option<String>,
    /// Deletes the group; refused while a talkgroup or a WAP entry names it.
    #[serde(default)]
    pub delete: bool,
}

/// `POST /api/issi-groups/set` (admins): creates, changes, renames or
/// deletes one ISSI group. Talkgroups and WAP entries that name it follow at once.
pub async fn set_issi_group(State(state): State<Arc<AppState>>, Json(req): Json<IssiGroupRequest>) -> Response {
    let bad = |m: String| (StatusCode::BAD_REQUEST, m).into_response();
    let name = req.name.trim().to_owned();
    let users = |n: &str| -> Vec<String> {
        snapshot(&state).iter().filter(|(_, a)| a.issi_groups.iter().chain(&a.rx_only_groups).chain(&a.talk_groups).any(|g| g == n)).map(|(k, _)| k.clone()).collect()
    };
    if req.delete {
        // Held until the group is gone, so that no WAP entry starts to name it in between.
        let Ok(mut wap) = state.wap.write() else { return StatusCode::INTERNAL_SERVER_ERROR.into_response() };
        let mut used = Vec::new();
        let groups = users(&name);
        if !groups.is_empty() { used.push(format!("talkgroup {}", groups.join(", "))); }
        if let Some(entries) = wap.groups_used().get(&name) { used.push(format!("WAP entry {}", entries.join(", "))); }
        if !used.is_empty() {
            return bad(format!("'{name}' is used by {}: take it out there first", used.join(" and ")));
        }
        if state.issi_groups.write().ok().and_then(|mut g| g.remove(&name)).is_none() {
            return bad(format!("no ISSI group '{name}'"));
        }
        wap.drop_group(&name);
        tracing::warn!(name, "ISSI group deleted from the dashboard");
    } else {
        if !crate::config::issi_group_name_ok(&name) {
            return bad("name: 1 to 32 letters, digits, _ or -, with at least one letter".into());
        }
        let issis = match parse_issis(&req.issis) { Ok(i) => i, Err(e) => return bad(e) };
        if issis.is_empty() {
            return bad("an ISSI group needs at least one ISSI".into());
        }
        let from = req.rename_from.as_deref().map(str::trim).filter(|f| !f.is_empty() && *f != name);
        {
            let Ok(mut wap) = state.wap.write() else { return StatusCode::INTERNAL_SERVER_ERROR.into_response() };
            let Ok(mut g) = state.issi_groups.write() else { return StatusCode::INTERNAL_SERVER_ERROR.into_response() };
            if let Some(f) = from {
                if g.contains_key(&name) { return bad(format!("an ISSI group '{name}' already exists")); }
                if g.remove(f).is_none() { return bad(format!("no ISSI group '{f}'")); }
            } else if req.rename_from.is_none() && g.contains_key(&name) {
                return bad(format!("an ISSI group '{name}' already exists"));
            }
            if g.len() >= 500 && !g.contains_key(&name) { return bad("at most 500 ISSI groups".into()); }
            g.insert(name.clone(), issis.clone());
            if let Some(f) = from { wap.rename_group(f, &name); }
        }
        if let (Some(f), Ok(mut a)) = (from, state.group_access.write()) {
            for rule in a.values_mut() {
                for list in [&mut rule.issi_groups, &mut rule.rx_only_groups, &mut rule.talk_groups] {
                    for n in list.iter_mut().filter(|n| *n == f) { *n = name.clone(); }
                    list.sort();
                }
            }
        }
        tracing::warn!(name, issis = issis.len(), renamed_from = ?from, "ISSI group changed from the dashboard");
    }
    refresh(&state).await;
    let cfg = state.config_snapshot();
    crate::CONFIG_WRITE_APPLIED_LIVE.store(true, std::sync::atomic::Ordering::SeqCst);
    match crate::dashboard::save_config(&state, &cfg).await {
        Ok(_) => Json(serde_json::json!({ "groups": issi_groups_snapshot(&state), "access": snapshot(&state), "wap": state.wap.read().map(|w| w.groups_used()).unwrap_or_default() })).into_response(),
        Err(e) => {
            crate::CONFIG_WRITE_APPLIED_LIVE.store(false, std::sync::atomic::Ordering::SeqCst);
            (StatusCode::INTERNAL_SERVER_ERROR, format!("applied, but writing the config file failed: {e}")).into_response()
        }
    }
}

/// Forgets the affiliations of radios on this server's own stations to
/// groups that no longer admit them (`[group_access]`, managed talkgroups),
/// so their calls stop going to a station only for them. Federation peers are
/// told as for a deaffiliation.
async fn drop_affiliations(state: &Arc<AppState>) {
    let mut inner = state.inner.write().await;
    let gone: Vec<(u32, Vec<u32>)> = inner
        .subscribers
        .iter()
        .filter(|(_, s)| inner.clients.get(&s.client_id).is_some_and(|c| c.mode != ClientMode::Peer))
        .filter_map(|(issi, s)| {
            let g: Vec<u32> = s.groups.iter().copied().filter(|g| !state.group_permits(*g, *issi)).collect();
            (!g.is_empty()).then_some((*issi, g))
        })
        .collect();
    for (issi, groups) in gone {
        let Some(old) = inner.subscribers.get(&issi).cloned() else { continue };
        let mut sub = old.clone();
        for gssi in &groups { sub.groups.remove(gssi); }
        crate::fedroute::set_effective(&mut inner, issi, Some(sub));
        crate::fedroute::publish(&inner, issi, Some(&old));
        tracing::info!(issi, ?groups, "affiliation dropped: the group no longer admits this ISSI (group_access / managed talkgroups)");
    }
}

/// After a change of who may use which group (access lists, Directory
/// names, pools, the managed switch): drops affiliations that are no longer
/// admitted and sends the table to every Basestation with `group-access`.
pub async fn refresh(state: &Arc<AppState>) {
    drop_affiliations(state).await;
    let inner = state.inner.read().await;
    for (to, packet) in updates(state, &inner, None) {
        if let Some(client) = inner.clients.get(&to) { let _ = client.tx.send(packet); }
    }
}

/// `GET /api/group-access`: GSSI -> mode and ISSIs.
pub async fn list(State(state): State<Arc<AppState>>) -> Json<BTreeMap<String, GroupAccessConfig>> {
    Json(snapshot(&state))
}

#[derive(Debug, Deserialize)]
pub struct AccessRequest {
    pub gssi: String,
    #[serde(default)]
    pub mode: GroupAccessMode,
    /// ISSIs and names of ISSI groups as text (commas, spaces or new lines).
    /// Empty: everyone may join.
    #[serde(default)]
    pub issis: String,
    /// Listeners only: all radios, or those in `rx_only_issis`.
    #[serde(default)]
    pub rx_only: bool,
    #[serde(default)]
    pub rx_only_issis: String,
    /// Talkers: when not empty only these may talk (then `rx_only` is off).
    #[serde(default)]
    pub talk_issis: String,
}

/// `POST /api/group-access/set` (admins): sets the list of one group; an
/// empty list removes the entry (open group).
pub async fn set(State(state): State<Arc<AppState>>, Json(req): Json<AccessRequest>) -> Response {
    let gssi = match req.gssi.trim().parse::<u32>() {
        Ok(n) if (1..=0xFF_FFFF).contains(&n) => n,
        _ => return (StatusCode::BAD_REQUEST, format!("'{}' is not a GSSI (1 to 16777215)", req.gssi.trim())).into_response(),
    };
    let known = issi_groups_snapshot(&state);
    let (issis, issi_groups) = match parse_list(&req.issis, &known) { Ok(i) => i, Err(e) => return (StatusCode::BAD_REQUEST, e).into_response() };
    let (rx_only_issis, rx_only_groups) = match parse_list(&req.rx_only_issis, &known) { Ok(i) => i, Err(e) => return (StatusCode::BAD_REQUEST, e).into_response() };
    let (talk_issis, talk_groups) = match parse_list(&req.talk_issis, &known) { Ok(i) => i, Err(e) => return (StatusCode::BAD_REQUEST, e).into_response() };
    // One rule for talking: a list of talkers, or listeners, never both.
    let (rx_only, rx_only_issis, rx_only_groups) = if talk_issis.is_empty() && talk_groups.is_empty() { (req.rx_only, rx_only_issis, rx_only_groups) } else { (false, Vec::new(), Vec::new()) };
    let entry = GroupAccessConfig { mode: req.mode, issis, rx_only, rx_only_issis, talk_issis, issi_groups, rx_only_groups, talk_groups };
    if let Ok(mut g) = state.group_access.write() {
        if entry.is_open() {
            g.remove(&gssi.to_string());
        } else {
            g.insert(gssi.to_string(), entry.clone());
        }
    }
    if state.group_listed(gssi) {
        if let Ok(mut r) = state.refused_groups.write() { r.remove(&gssi); }
    }
    tracing::warn!(gssi, mode = ?entry.mode, issis = entry.issis.len(), rx_only = entry.rx_only, rx_only_issis = entry.rx_only_issis.len(), talk_issis = entry.talk_issis.len(), "group access changed from the dashboard");
    refresh(&state).await;
    let cfg = state.config_snapshot();
    crate::CONFIG_WRITE_APPLIED_LIVE.store(true, std::sync::atomic::Ordering::SeqCst);
    match crate::dashboard::save_config(&state, &cfg).await {
        Ok(_) => Json(snapshot(&state)).into_response(),
        Err(e) => {
            crate::CONFIG_WRITE_APPLIED_LIVE.store(false, std::sync::atomic::Ordering::SeqCst);
            (StatusCode::INTERNAL_SERVER_ERROR, format!("applied, but writing the config file failed: {e}")).into_response()
        }
    }
}

/// `GET /api/talkgroups`: the managed switch, the hidden groups and the
/// listed groups.
pub async fn talkgroups(State(state): State<Arc<AppState>>) -> Json<serde_json::Value> {
    Json(talkgroups_view(&state))
}

fn talkgroups_view(state: &AppState) -> serde_json::Value {
    let t = state.talkgroups.read().map(|t| t.clone()).unwrap_or_default();
    let refused: BTreeMap<String, usize> = state.refused_groups.read()
        .map(|r| r.iter().map(|(g, i)| (g.to_string(), i.len())).collect())
        .unwrap_or_default();
    serde_json::json!({
        "managed": t.managed, "allowed": t.allowed, "hidden": t.hidden,
        "listed": state.listed_groups(), "refused": refused,
    })
}

#[derive(Debug, Deserialize)]
pub struct TalkgroupsRequest {
    /// Switch managed talkgroups on or off.
    #[serde(default)]
    pub managed: Option<bool>,
    /// Allow a group (GSSI as text, so a typed value can be checked).
    #[serde(default)]
    pub allow: Option<String>,
    /// With `allow`: a name for the group, written to `[gssi_names]`
    /// (empty keeps the name it has).
    #[serde(default)]
    pub name: Option<String>,
    /// Take a group off the allowed list.
    #[serde(default)]
    pub disallow: Option<u32>,
    /// Hide a group from the Directory page.
    #[serde(default)]
    pub hide: Option<u32>,
    /// Show a hidden group again.
    #[serde(default)]
    pub unhide: Option<u32>,
}

/// `POST /api/talkgroups/set` (admins): the managed switch, allow (with an
/// optional name for the Directory) / disallow, hide / unhide.
pub async fn set_talkgroups(State(state): State<Arc<AppState>>, Json(req): Json<TalkgroupsRequest>) -> Response {
    let gssi_ok = |g: u32| (1..=0xFF_FFFF).contains(&g);
    for g in [req.hide, req.unhide, req.disallow].into_iter().flatten() {
        if !gssi_ok(g) {
            return (StatusCode::BAD_REQUEST, format!("'{g}' is not a GSSI (1 to 16777215)")).into_response();
        }
    }
    let allow = match req.allow.as_deref().map(str::trim) {
        None => None,
        Some(t) => match t.parse::<u32>() {
            Ok(g) if gssi_ok(g) => Some(g),
            _ => return (StatusCode::BAD_REQUEST, format!("'{t}' is not a GSSI (1 to 16777215)")).into_response(),
        },
    };
    let name = req.name.as_deref().map(str::trim).unwrap_or("").to_owned();
    if name.chars().count() > 60 || name.chars().any(char::is_control) {
        return (StatusCode::BAD_REQUEST, "name: up to 60 characters").into_response();
    }
    if let (Some(g), false) = (allow, name.is_empty()) {
        if let Ok(mut n) = state.gssi_names.write() { n.insert(g.to_string(), name); }
    }
    let (switched, list_changed) = {
        let Ok(mut t) = state.talkgroups.write() else { return StatusCode::INTERNAL_SERVER_ERROR.into_response() };
        if let Some(g) = req.hide { if !t.hidden.contains(&g) { t.hidden.push(g); t.hidden.sort_unstable(); } }
        if let Some(g) = req.unhide { t.hidden.retain(|h| *h != g); }
        let before = t.allowed.clone();
        if let Some(g) = allow { if !t.allowed.contains(&g) { t.allowed.push(g); t.allowed.sort_unstable(); } }
        if let Some(g) = req.disallow { t.allowed.retain(|a| *a != g); }
        let was = t.managed;
        if let Some(m) = req.managed { t.managed = m; }
        ((was != t.managed).then_some(t.managed), before != t.allowed)
    };
    if let Some(g) = allow {
        if let Ok(mut r) = state.refused_groups.write() { r.remove(&g); }
    }
    if let Some(on) = switched {
        tracing::warn!(managed = on, allowed = state.listed_groups().len(), "managed talkgroups switched from the dashboard");
    }
    if list_changed {
        tracing::warn!(allow = ?allow, disallow = ?req.disallow, "allowed talkgroups changed from the dashboard");
    }
    if switched.is_some() || (list_changed && state.talkgroups_managed()) {
        refresh(&state).await;
    }
    let cfg = state.config_snapshot();
    crate::CONFIG_WRITE_APPLIED_LIVE.store(true, std::sync::atomic::Ordering::SeqCst);
    match crate::dashboard::save_config(&state, &cfg).await {
        Ok(_) => Json(talkgroups_view(&state)).into_response(),
        Err(e) => {
            crate::CONFIG_WRITE_APPLIED_LIVE.store(false, std::sync::atomic::Ordering::SeqCst);
            (StatusCode::INTERNAL_SERVER_ERROR, format!("applied, but writing the config file failed: {e}")).into_response()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn allow_and_block_lists() {
        let open = GroupAccessConfig::default();
        assert!(open.permits(1), "an empty list is open");
        let allow = GroupAccessConfig { mode: GroupAccessMode::Allow, issis: vec![2320972], ..Default::default() };
        assert!(allow.permits(2320972) && !allow.permits(2321100));
        let block = GroupAccessConfig { mode: GroupAccessMode::Block, issis: vec![2320972], ..Default::default() };
        assert!(!block.permits(2320972) && block.permits(2321100));
        // RX only: everyone listens, nobody talks; with a list only those listen only.
        let rx_all = GroupAccessConfig { rx_only: true, ..Default::default() };
        assert!(rx_all.permits(5) && !rx_all.may_talk(5) && !rx_all.is_open());
        let rx_some = GroupAccessConfig { mode: GroupAccessMode::Block, issis: vec![7], rx_only: true, rx_only_issis: vec![6], ..Default::default() };
        assert!(!rx_some.may_talk(6) && rx_some.permits(6) && rx_some.may_talk(5) && !rx_some.may_talk(7));
        assert!(GroupAccessConfig { rx_only_issis: vec![6], ..Default::default() }.is_open(), "a list without the switch changes nothing");
        assert_eq!(parse_issis("2321100, 2320972\n2320972;9").unwrap(), vec![9, 2320972, 2321100]);
        assert!(parse_issis("12 abc").is_err() && parse_issis("16777216").is_err());
        let cfg: crate::config::Config = toml::from_str("[group_access.\"2321\"]\nmode = \"block\"\nissis = [4013]\n").unwrap();
        assert_eq!(cfg.group_access["2321"], GroupAccessConfig { mode: GroupAccessMode::Block, issis: vec![4013], ..Default::default() });
        assert!(crate::config::Config::parse("[group_access.\"x\"]\nissis = [1]\n").is_err());
        assert!(crate::config::Config::parse("[group_access.\"2321\"]\nissis = [0]\n").is_err());
    }
}
