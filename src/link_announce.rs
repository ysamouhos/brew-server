//! Automatic station set-up (`link-announce`): the answer to a Basestation's
//! Brew login tells it where this server's telemetry and control listeners
//! are, so the station only needs its Brew server entered
//! (`docs/Brew-Extensions.md` 12n).
//!
//! Per link the admin switches the announcement on and enters the public
//! address (`[link_announce]`, Server settings, applied at the next Brew
//! login without a restart). A login gets the address only when it is
//! released for that link: its name is in that listener's login list with the
//! same password as its Brew login, or the listener asks for no login.
//! Anyone else is told `denied`, so its station does not knock there.
//!
//! Nothing changes on the listeners: they keep their own login lists and
//! refuse a wrong login with `401`.

use crate::state::AppState;
use axum::{
    extract::State,
    http::{HeaderMap, HeaderName, HeaderValue, StatusCode},
    response::{IntoResponse, Response},
    Json,
};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::sync::Arc;

/// Extension in `X-Brew-Extensions` of the Brew login answer.
pub const CAPABILITY: &str = "link-announce";
/// Header of the Brew login answer: the telemetry listener for this login.
pub const X_BREW_TELEMETRY: &str = "X-Brew-Telemetry";
/// Header of the Brew login answer: the control listener for this login.
pub const X_BREW_CONTROL: &str = "X-Brew-Control";
/// Header value for a login that is not released for the link.
pub const DENIED: &str = "denied";

/// Longest host name accepted (a DNS name).
const MAX_HOST: usize = 253;

/// `[link_announce]`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct LinkAnnounceConfig {
    pub telemetry: LinkConfig,
    pub control: LinkConfig,
}

impl LinkAnnounceConfig {
    /// Nothing set: the section is left out of the config file.
    pub fn is_unset(&self) -> bool {
        *self == Self::default()
    }

    pub fn validate(&self) -> Result<(), String> {
        self.telemetry.validate("Telemetry")?;
        self.control.validate("Control")
    }
}

/// One link of `[link_announce]`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct LinkConfig {
    /// Send the address at the Brew login.
    pub enabled: bool,
    /// Public host name of the listener, as stations reach it.
    pub host: String,
    /// Public port; 0: the port the listener listens on.
    pub port: u16,
}

impl LinkConfig {
    fn validate(&self, name: &str) -> Result<(), String> {
        if self.host.is_empty() {
            return if self.enabled { Err(format!("{name}: enter the address stations reach this server at")) } else { Ok(()) };
        }
        if !valid_host(&self.host) {
            return Err(format!("{name}: the address is a host name such as brew.example.org (no wss://, no port, no path)"));
        }
        Ok(())
    }

    /// Takes an address as an admin may paste it: `wss://host:port/` becomes
    /// the host (and the port, when one is in it). Anything but TLS is refused.
    fn tidy(&mut self, name: &str) -> Result<(), String> {
        let mut host = self.host.trim().to_ascii_lowercase();
        if host.starts_with("ws://") || host.starts_with("http://") {
            return Err(format!("{name}: stations are only sent a TLS address (wss://)"));
        }
        for scheme in ["wss://", "https://"] {
            if let Some(rest) = host.strip_prefix(scheme) {
                host = rest.to_owned();
            }
        }
        let host = host.trim_end_matches('/');
        self.host = match host.rsplit_once(':') {
            Some((h, port)) => {
                self.port = port.parse::<u16>().ok().filter(|p| *p > 0).ok_or_else(|| format!("{name}: the port in the address is not a number from 1 to 65535"))?;
                h.to_owned()
            }
            None => host.to_owned(),
        };
        Ok(())
    }

    /// The address a released login is given.
    fn url(&self, listen_port: u16) -> String {
        let port = if self.port == 0 { listen_port } else { self.port };
        format!("wss://{}:{}/", self.host, port)
    }
}

/// A DNS name or IPv4 address: letters, digits, "-" and "." only.
fn valid_host(host: &str) -> bool {
    !host.is_empty()
        && host.len() <= MAX_HOST
        && !host.starts_with(['.', '-'])
        && !host.ends_with(['.', '-'])
        && !host.contains("..")
        && host.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'.')
}

/// What the Brew login answer says about one link.
#[derive(Debug, Clone, PartialEq)]
pub enum Answer {
    /// No header: the listener is off or its address is not announced.
    Silent,
    /// The login is not released for the link.
    Denied,
    /// The address for this login.
    Url(String),
}

impl Answer {
    fn header(&self) -> Option<String> {
        match self {
            Self::Silent => None,
            Self::Denied => Some(DENIED.to_owned()),
            Self::Url(u) => Some(u.clone()),
        }
    }
}

/// A login is released for a link when the link asks for no login, or lists
/// the name with the same password as the Brew list does. A Brew login
/// without a name (no `[auth]`) is released only for a link without logins.
pub fn released(link_users: &HashMap<String, String>, brew_users: &HashMap<String, String>, username: Option<&str>) -> bool {
    if link_users.is_empty() {
        return true;
    }
    let Some(name) = username else { return false };
    match (link_users.get(name), brew_users.get(name)) {
        (Some(link), Some(brew)) => link == brew,
        _ => false,
    }
}

/// The answer for one link.
pub fn answer(link: &LinkConfig, listener_on: bool, listen_port: u16, link_users: &HashMap<String, String>, brew_users: &HashMap<String, String>, username: Option<&str>) -> Answer {
    if !listener_on || !link.enabled || link.host.is_empty() || !valid_host(&link.host) {
        return Answer::Silent;
    }
    if released(link_users, brew_users, username) {
        Answer::Url(link.url(listen_port))
    } else {
        Answer::Denied
    }
}

fn users(u: &crate::state::Users) -> HashMap<String, String> {
    u.read().map(|m| m.clone()).unwrap_or_default()
}

/// Both answers for the Brew login of `username`.
pub fn answers(state: &AppState, username: Option<&str>) -> (Answer, Answer) {
    let cfg = state.link_announce.read().map(|c| c.clone()).unwrap_or_default();
    let brew = users(&state.logins.brew);
    let t = &state.config.telemetry;
    let c = &state.config.control;
    (
        answer(&cfg.telemetry, t.enabled, t.listen.port(), &users(&state.logins.telemetry), &brew, username),
        answer(&cfg.control, c.enabled, c.listen.port(), &users(&state.logins.control), &brew, username),
    )
}

/// Adds the headers of the Brew login answer for `username`.
pub fn add_headers(state: &AppState, username: Option<&str>, headers: &mut HeaderMap) {
    let (telemetry, control) = answers(state, username);
    for (name, answer) in [(X_BREW_TELEMETRY, telemetry), (X_BREW_CONTROL, control)] {
        let Some(value) = answer.header() else { continue };
        if let (Ok(n), Ok(v)) = (HeaderName::from_bytes(name.as_bytes()), HeaderValue::from_str(&value)) {
            headers.insert(n, v);
        }
    }
}

/// One link as the settings card shows it.
#[derive(Debug, Serialize)]
pub struct LinkView {
    pub enabled: bool,
    pub host: String,
    /// The port in use (the listener's when none was entered).
    pub port: u16,
    /// The listener runs (`enabled` in its config section).
    pub listener_on: bool,
    pub listen_port: u16,
    /// The listener asks for no login: every station gets the address.
    pub open: bool,
    /// Logins that get the address.
    pub released: usize,
    /// Logins of the listener whose password differs from their Brew
    /// password, or that have no Brew login: they are told `denied`.
    pub not_released: Vec<String>,
    /// The address as sent, when it is announced.
    pub url: Option<String>,
}

#[derive(Debug, Serialize)]
pub struct View {
    pub telemetry: LinkView,
    pub control: LinkView,
}

fn link_view(link: &LinkConfig, listener_on: bool, listen_port: u16, link_users: &HashMap<String, String>, brew_users: &HashMap<String, String>) -> LinkView {
    let mut not_released: Vec<String> = link_users.keys().filter(|n| !released(link_users, brew_users, Some(n.as_str()))).cloned().collect();
    not_released.sort();
    let announced = listener_on && link.enabled && !link.host.is_empty() && valid_host(&link.host);
    LinkView {
        enabled: link.enabled,
        host: link.host.clone(),
        port: if link.port == 0 { listen_port } else { link.port },
        listener_on,
        listen_port,
        open: link_users.is_empty(),
        released: link_users.len() - not_released.len(),
        not_released,
        url: announced.then(|| link.url(listen_port)),
    }
}

pub fn view(state: &AppState) -> View {
    let cfg = state.link_announce.read().map(|c| c.clone()).unwrap_or_default();
    let brew = users(&state.logins.brew);
    let t = &state.config.telemetry;
    let c = &state.config.control;
    View {
        telemetry: link_view(&cfg.telemetry, t.enabled, t.listen.port(), &users(&state.logins.telemetry), &brew),
        control: link_view(&cfg.control, c.enabled, c.listen.port(), &users(&state.logins.control), &brew),
    }
}

/// `GET /api/link-announce` (admins).
pub async fn api_get(State(state): State<Arc<AppState>>) -> Json<View> {
    Json(view(&state))
}

/// `POST /api/link-announce` (admins): both links. Applies to the next Brew
/// login and is written to the config file without a restart.
pub async fn api_set(State(state): State<Arc<AppState>>, Json(mut req): Json<LinkAnnounceConfig>) -> Response {
    for (name, link) in [("Telemetry", &mut req.telemetry), ("Control", &mut req.control)] {
        if let Err(e) = link.tidy(name) {
            return (StatusCode::BAD_REQUEST, e).into_response();
        }
    }
    if let Err(e) = req.validate() {
        return (StatusCode::BAD_REQUEST, e).into_response();
    }
    match state.link_announce.write() {
        Ok(mut cfg) => *cfg = req.clone(),
        Err(_) => return (StatusCode::INTERNAL_SERVER_ERROR, "settings are locked").into_response(),
    }
    tracing::warn!(telemetry = req.telemetry.enabled, control = req.control.enabled, "automatic station set-up changed from the dashboard");
    let cfg = state.config_snapshot();
    crate::CONFIG_WRITE_APPLIED_LIVE.store(true, std::sync::atomic::Ordering::SeqCst);
    if let Err(e) = crate::dashboard::save_config(&state, &cfg).await {
        crate::CONFIG_WRITE_APPLIED_LIVE.store(false, std::sync::atomic::Ordering::SeqCst);
        return (StatusCode::INTERNAL_SERVER_ERROR, format!("applied, but writing the config file failed: {e}")).into_response();
    }
    Json(view(&state)).into_response()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn map(pairs: &[(&str, &str)]) -> HashMap<String, String> {
        pairs.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect()
    }
    fn link(host: &str, port: u16) -> LinkConfig {
        LinkConfig { enabled: true, host: host.into(), port }
    }

    #[test]
    fn a_login_is_released_only_with_the_same_password_on_both_lists() {
        let brew = map(&[("1000001", "pw"), ("1000002", "pw2")]);
        let tele = map(&[("1000001", "pw"), ("1000002", "other"), ("monitor", "x")]);
        assert!(released(&tele, &brew, Some("1000001")));
        assert!(!released(&tele, &brew, Some("1000002")), "another password: the listener would refuse the Brew login");
        assert!(!released(&tele, &brew, Some("1000003")), "not in the listener's list");
        assert!(!released(&tele, &brew, Some("monitor")), "no Brew login of that name");
        assert!(!released(&tele, &brew, None), "a Brew login without a name");
        // A listener that asks for no login takes everyone.
        assert!(released(&HashMap::new(), &brew, Some("1000003")));
        assert!(released(&HashMap::new(), &HashMap::new(), None));
    }

    #[test]
    fn the_answer_is_an_address_denied_or_nothing() {
        let brew = map(&[("1000001", "pw")]);
        let list = map(&[("1000001", "pw")]);
        let l = link("brew.example.org", 0);
        assert_eq!(answer(&l, true, 9001, &list, &brew, Some("1000001")), Answer::Url("wss://brew.example.org:9001/".into()));
        assert_eq!(answer(&link("brew.example.org", 443), true, 9001, &list, &brew, Some("1000001")), Answer::Url("wss://brew.example.org:443/".into()));
        assert_eq!(answer(&l, true, 9001, &list, &brew, Some("1000009")), Answer::Denied);
        assert_eq!(answer(&l, true, 9001, &list, &brew, None), Answer::Denied);
        // Nothing is said while the listener is off, the switch is off or no address is entered.
        assert_eq!(answer(&l, false, 9001, &list, &brew, Some("1000001")), Answer::Silent);
        assert_eq!(answer(&LinkConfig { enabled: false, ..l.clone() }, true, 9001, &list, &brew, Some("1000001")), Answer::Silent);
        assert_eq!(answer(&link("", 0), true, 9001, &list, &brew, Some("1000001")), Answer::Silent);
        assert_eq!(answer(&link("bad host/", 0), true, 9001, &list, &brew, Some("1000001")), Answer::Silent);
        assert_eq!(Answer::Denied.header().as_deref(), Some("denied"));
        assert_eq!(Answer::Silent.header(), None);
    }

    #[test]
    fn only_host_names_are_accepted() {
        for ok in ["brew.example.org", "10.0.0.5", "localhost", "a-b.c"] {
            assert!(valid_host(ok), "{ok}");
        }
        for bad in ["", "wss://brew.example.org", "brew.example.org:9001", "brew.example.org/", "a b", "user@host", ".a", "a.", "a..b", "-a", "[::1]", "höst"] {
            assert!(!valid_host(bad), "{bad}");
        }
        assert!(LinkConfig { enabled: true, host: String::new(), port: 0 }.validate("Telemetry").is_err(), "on without an address");
        assert!(LinkConfig { enabled: false, host: String::new(), port: 0 }.validate("Telemetry").is_ok());
        assert!(LinkConfig { enabled: false, host: "wss://x".into(), port: 0 }.validate("Telemetry").is_err());
    }

    #[test]
    fn a_pasted_address_is_taken_apart() {
        let tidy = |host: &str, port: u16| {
            let mut l = LinkConfig { enabled: true, host: host.into(), port };
            l.tidy("Telemetry").map(|()| (l.host.clone(), l.port))
        };
        assert_eq!(tidy(" Brew.Example.org ", 9001), Ok(("brew.example.org".into(), 9001)));
        assert_eq!(tidy("wss://brew.example.org:443/", 9001), Ok(("brew.example.org".into(), 443)));
        assert_eq!(tidy("https://brew.example.org/", 9001), Ok(("brew.example.org".into(), 9001)));
        assert_eq!(tidy("brew.example.org:8443", 0), Ok(("brew.example.org".into(), 8443)));
        assert!(tidy("ws://brew.example.org", 9001).is_err(), "never without TLS");
        assert!(tidy("http://brew.example.org", 9001).is_err());
        assert!(tidy("brew.example.org:0", 9001).is_err());
        assert!(tidy("brew.example.org:port", 9001).is_err());
        // What is left is checked as a host name.
        let mut l = LinkConfig { enabled: true, host: "wss://brew.example.org/path".into(), port: 0 };
        l.tidy("Telemetry").unwrap();
        assert!(l.validate("Telemetry").is_err());
    }

    #[test]
    fn the_section_is_left_out_of_the_config_file_while_unset() {
        let mut cfg = crate::config::Config::default();
        assert!(!cfg.to_toml_pretty().unwrap().contains("link_announce"));
        cfg.link_announce.control = link("brew.example.org", 9002);
        let text = cfg.to_toml_pretty().unwrap();
        assert!(text.contains("[link_announce.control]"), "{text}");
        let back = crate::config::Config::parse(&text).unwrap();
        assert_eq!(back.link_announce, cfg.link_announce);
        // A config file from before the setting loads with it off.
        let old = crate::config::Config::parse(&crate::config::Config::default().to_toml_pretty().unwrap()).unwrap();
        assert!(old.link_announce.is_unset());
    }

    #[test]
    fn the_headers_follow_the_live_lists_and_settings() {
        let mut c = crate::config::Config::default();
        c.storage.enabled = false;
        c.sms_center.enabled = false;
        c.telemetry.enabled = true;
        c.control.enabled = true;
        c.auth.users = map(&[("1000001", "pw"), ("1000002", "pw")]);
        c.telemetry.users = map(&[("1000001", "pw")]);
        c.control.users = map(&[("1000001", "pw"), ("1000002", "different")]);
        let state = Arc::new(AppState::new(c, "test.toml".into()).0);
        let get = |user: Option<&str>| {
            let mut h = HeaderMap::new();
            add_headers(&state, user, &mut h);
            (h.get(X_BREW_TELEMETRY).map(|v| v.to_str().unwrap().to_owned()), h.get(X_BREW_CONTROL).map(|v| v.to_str().unwrap().to_owned()))
        };
        assert_eq!(get(Some("1000001")), (None, None), "nothing is announced until the admin switches it on");
        *state.link_announce.write().unwrap() = LinkAnnounceConfig { telemetry: link("brew.example.org", 0), control: link("ctl.example.org", 8443) };
        assert_eq!(get(Some("1000001")), (Some("wss://brew.example.org:9001/".into()), Some("wss://ctl.example.org:8443/".into())));
        assert_eq!(get(Some("1000002")), (Some("denied".into()), Some("denied".into())), "not listed for telemetry, another password for control");
        assert_eq!(get(None), (Some("denied".into()), Some("denied".into())));
        // Released on the Accounts page: the next login gets the address.
        state.logins.telemetry.write().unwrap().insert("1000002".into(), "pw".into());
        assert_eq!(get(Some("1000002")).0.as_deref(), Some("wss://brew.example.org:9001/"));
        let v = view(&state);
        assert_eq!((v.telemetry.released, v.telemetry.not_released.len()), (2, 0));
        assert_eq!((v.control.released, v.control.not_released.clone()), (1, vec!["1000002".to_owned()]));
        assert_eq!(v.control.url.as_deref(), Some("wss://ctl.example.org:8443/"));
        // The snapshot written to the config file carries the live setting.
        assert_eq!(state.config_snapshot().link_announce.control.port, 8443);
    }
}
