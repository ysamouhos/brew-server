//! Reverse proxies allowed to report the real client address in `X-Real-IP`
//! (`[proxy].trusted_ips`, Server settings, applied at once), and what local
//! addresses connect with, so the dashboard can propose the proxy's address.

use crate::{config::ProxyConfig, state::AppState};
use axum::{
    extract::State,
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Response},
    Json,
};
use std::{
    collections::HashMap,
    net::{IpAddr, SocketAddr},
    sync::{Arc, Mutex, RwLock},
};

/// Most addresses in the list.
const MAX_TRUSTED: usize = 32;
/// Most local addresses remembered for the proposal.
const MAX_SEEN: usize = 64;

/// What a local address connected with since the start.
#[derive(Debug, Clone, Copy, Default)]
struct Seen {
    /// Requests with one valid `X-Real-IP`.
    with_header: u64,
    /// Requests without one (or with one that is no single address).
    without_header: u64,
    last_ms: u64,
}

/// The live `[proxy]` list, shared by the Brew, telemetry and control listeners.
#[derive(Debug, Default)]
pub struct Proxies {
    cfg: RwLock<ProxyConfig>,
    seen: Mutex<HashMap<IpAddr, Seen>>,
}

impl Proxies {
    pub fn new(cfg: ProxyConfig) -> Self {
        Self { cfg: RwLock::new(cfg), seen: Mutex::default() }
    }

    /// As saved in `[proxy]`.
    pub fn config(&self) -> ProxyConfig {
        self.cfg.read().map(|c| c.clone()).unwrap_or_default()
    }

    pub fn set(&self, cfg: ProxyConfig) {
        if let Ok(mut c) = self.cfg.write() { *c = cfg; }
    }

    #[cfg(test)]
    pub fn trust(&self, ips: &[&str]) {
        self.set(ProxyConfig { enabled: true, trusted_ips: ips.iter().map(|i| i.parse().unwrap()).collect() });
    }

    /// IP address of the client behind `peer`: what a trusted proxy reports in
    /// `X-Real-IP`, otherwise the peer itself. The proxy must overwrite the
    /// header with the address it observed. Only one bare IP is accepted,
    /// never a list or `X-Forwarded-For`.
    pub fn client_ip(&self, peer: SocketAddr, headers: &HeaderMap) -> IpAddr {
        // A listener on [::] reports IPv4 peers as ::ffff:a.b.c.d.
        let from = peer.ip().to_canonical();
        let reported = reported_ip(headers);
        if is_local(from) { self.note(from, reported.is_some(), crate::telemetry::now_ms()); }
        let trusted = self.cfg.read().is_ok_and(|c| c.enabled && c.trusted_ips.iter().any(|t| t.to_canonical() == from));
        reported.filter(|_| trusted).unwrap_or_else(|| peer.ip())
    }

    fn note(&self, ip: IpAddr, header: bool, now_ms: u64) {
        let Ok(mut seen) = self.seen.lock() else { return };
        if seen.len() >= MAX_SEEN && !seen.contains_key(&ip) {
            let Some(oldest) = seen.iter().min_by_key(|(_, s)| s.last_ms).map(|(ip, _)| *ip) else { return };
            seen.remove(&oldest);
        }
        let s = seen.entry(ip).or_default();
        if header { s.with_header += 1 } else { s.without_header += 1 }
        s.last_ms = now_ms;
    }

    fn view(&self) -> serde_json::Value {
        let ProxyConfig { enabled, trusted_ips: trusted } = self.config();
        let mut seen: Vec<(IpAddr, Seen)> = self.seen.lock().map(|s| s.iter().map(|(i, s)| (*i, *s)).collect()).unwrap_or_default();
        seen.sort_by(|a, b| b.1.with_header.cmp(&a.1.with_header).then(b.1.last_ms.cmp(&a.1.last_ms)));
        serde_json::json!({
            "enabled": enabled,
            "trusted_ips": trusted,
            "seen": seen.iter().map(|(ip, s)| serde_json::json!({
                "ip": ip,
                "trusted": trusted.iter().any(|t| t.to_canonical() == *ip),
                "with_header": s.with_header,
                "without_header": s.without_header,
                "last_ms": s.last_ms,
            })).collect::<Vec<_>>(),
        })
    }
}

fn reported_ip(headers: &HeaderMap) -> Option<IpAddr> {
    let mut values = headers.get_all("x-real-ip").iter();
    match (values.next(), values.next()) {
        (Some(value), None) => value.to_str().ok().and_then(|v| v.parse().ok()),
        _ => None,
    }
}

/// Only addresses of the own host or network are ever proposed: from the
/// internet anyone could send the header to get onto the page.
fn is_local(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => v4.is_loopback() || v4.is_private() || v4.is_link_local(),
        IpAddr::V6(v6) => v6.is_loopback() || (v6.segments()[0] & 0xfe00) == 0xfc00 || (v6.segments()[0] & 0xffc0) == 0xfe80,
    }
}

/// The addresses typed on the page: exact ones, no ranges, ports or names.
fn parse_list(entries: &[String]) -> Result<Vec<IpAddr>, String> {
    let mut out: Vec<IpAddr> = Vec::new();
    for e in entries.iter().map(|e| e.trim()).filter(|e| !e.is_empty()) {
        let ip = e.parse::<IpAddr>().map_err(|_| format!("{e:?} is not an IP address. Enter the exact address, without a port and without a range."))?.to_canonical();
        if ip.is_unspecified() || ip.is_multicast() { return Err(format!("{ip} cannot be the address of a proxy.")); }
        if !out.contains(&ip) { out.push(ip); }
    }
    if out.len() > MAX_TRUSTED { return Err(format!("At most {MAX_TRUSTED} addresses.")); }
    Ok(out)
}

/// `GET /api/config/proxy` (admins): the list and what local addresses send.
pub async fn api_get(State(state): State<Arc<AppState>>, headers: HeaderMap) -> Response {
    if !crate::dashboard::access(&state, &headers).admin {
        return (StatusCode::FORBIDDEN, "Only admins may see the reverse proxies").into_response();
    }
    Json(state.proxies.view()).into_response()
}

#[derive(Debug, serde::Deserialize)]
pub struct SetRequest {
    /// The whole list; left out = unchanged.
    pub trusted_ips: Option<Vec<String>>,
    /// The switch; left out = unchanged.
    pub enabled: Option<bool>,
}

/// `POST /api/config/proxy` `{trusted_ips, enabled}` (admins), both optional. Applies
/// to the next connection and is written to the config file without a restart.
pub async fn api_set(State(state): State<Arc<AppState>>, headers: HeaderMap, Json(req): Json<SetRequest>) -> Response {
    let who = crate::dashboard::access(&state, &headers);
    if !who.admin {
        return (StatusCode::FORBIDDEN, "Only admins may change the reverse proxies").into_response();
    }
    let mut cfg = state.proxies.config();
    if let Some(list) = &req.trusted_ips {
        match parse_list(list) {
            Ok(i) => cfg.trusted_ips = i,
            Err(e) => return (StatusCode::BAD_REQUEST, e).into_response(),
        }
    }
    if let Some(on) = req.enabled { cfg.enabled = on; }
    tracing::warn!(enabled = cfg.enabled, trusted_ips = ?cfg.trusted_ips, by = who.user.as_deref().unwrap_or("the dashboard"), "trusted reverse proxies changed");
    state.proxies.set(cfg);
    if let Err(e) = crate::dashboard::save_live(&state).await {
        return (StatusCode::INTERNAL_SERVER_ERROR, format!("applied, but writing the config file failed: {e}")).into_response();
    }
    Json(state.proxies.view()).into_response()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn headers(v: Option<&str>) -> HeaderMap {
        let mut h = HeaderMap::new();
        if let Some(v) = v { h.insert("x-real-ip", v.parse().unwrap()); }
        h
    }

    #[test]
    fn a_change_of_the_list_applies_to_the_next_request() {
        let p = Proxies::default();
        let peer: SocketAddr = "172.18.0.1:4000".parse().unwrap();
        let h = headers(Some("203.0.113.7"));
        assert_eq!(p.client_ip(peer, &h), peer.ip());
        p.trust(&["172.18.0.1"]);
        assert_eq!(p.client_ip(peer, &h).to_string(), "203.0.113.7");
        // The same proxy on a listener bound to [::].
        assert_eq!(p.client_ip("[::ffff:172.18.0.1]:4000".parse().unwrap(), &h).to_string(), "203.0.113.7");
        // Switched off: the header is ignored, the list stays.
        p.set(ProxyConfig { enabled: false, ..p.config() });
        assert_eq!(p.client_ip(peer, &h), peer.ip());
        assert_eq!(p.view()["trusted_ips"][0], "172.18.0.1");
        p.set(ProxyConfig { enabled: true, ..p.config() });
        assert_eq!(p.client_ip(peer, &h).to_string(), "203.0.113.7");
        p.trust(&[]);
        assert_eq!(p.client_ip(peer, &h), peer.ip());
    }

    #[test]
    fn only_local_addresses_are_proposed_and_the_memory_is_bounded() {
        let p = Proxies::default();
        p.client_ip("198.51.100.9:1".parse().unwrap(), &headers(Some("203.0.113.7")));
        p.client_ip("192.168.1.5:1".parse().unwrap(), &headers(None));
        p.client_ip("172.18.0.1:1".parse().unwrap(), &headers(Some("203.0.113.7")));
        p.client_ip("172.18.0.1:2".parse().unwrap(), &headers(Some("a, b")));
        let v = p.view();
        let seen = v["seen"].as_array().unwrap();
        assert_eq!(seen.len(), 2, "{v}");
        assert_eq!((seen[0]["ip"].as_str(), seen[0]["with_header"].as_u64(), seen[0]["without_header"].as_u64(), seen[0]["trusted"].as_bool()), (Some("172.18.0.1"), Some(1), Some(1), Some(false)));
        assert_eq!(seen[1]["ip"], "192.168.1.5");
        for n in 0..200u8 { p.client_ip(SocketAddr::from(([10, 0, 0, n], 1)), &headers(None)); }
        assert_eq!(p.view()["seen"].as_array().unwrap().len(), MAX_SEEN);
    }

    #[test]
    fn only_exact_addresses_are_taken() {
        let list = |l: &[&str]| parse_list(&l.iter().map(|s| s.to_string()).collect::<Vec<_>>());
        assert_eq!(list(&[" 172.18.0.1 ", "", "::1", "::ffff:172.18.0.1"]).unwrap(), vec!["172.18.0.1".parse::<IpAddr>().unwrap(), "::1".parse().unwrap()]);
        for bad in ["172.18.0.0/16", "172.18.0.1:443", "proxy.example.org", "0.0.0.0", "::", "224.0.0.1"] {
            assert!(list(&[bad]).is_err(), "{bad}");
        }
        assert!(list(&[]).unwrap().is_empty());
    }
}
