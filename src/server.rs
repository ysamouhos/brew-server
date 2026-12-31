use crate::{fedroute, router, state::{AppState, Client, ClientMode}};
use crate::protocol::ConnVersion;
use anyhow::Context;
use axum::{
    extract::{
        ws::{Message, WebSocket, WebSocketUpgrade},
        ConnectInfo, FromRequestParts, Path, State,
    },
    http::{header, HeaderMap, HeaderValue, Request, StatusCode},
    response::{IntoResponse, Response},
    routing::get,
    Router,
};
use futures_util::{SinkExt, StreamExt};
use std::{collections::HashMap, net::{IpAddr, SocketAddr}, sync::Arc, time::Instant};
use tokio::sync::mpsc;
use tracing::{debug, info, warn};
use uuid::Uuid;

/// Everything on the port of the Brew login.
pub(crate) fn routes(state: &Arc<AppState>) -> Router {
    let base = normalized_path(&state.config.websocket_path);
    let session_route = format!("{}/session/{{token}}", base);
    let mut app = Router::new().route(&base, get(brew_discovery));
    let slash = format!("{}/", base);
    if slash != base { app = app.route(&slash, get(brew_discovery)); }
    let wap = crate::wap::base(state);
    app.route(&wap, get(crate::wap::serve))
        .route(&format!("{wap}/"), get(crate::wap::serve))
        .route(&format!("{wap}/{{*path}}"), get(crate::wap::serve))
        .route(&session_route, get(brew_session_endpoint))
        .route("/healthz", get(|| async { "ok\n" }))
        .with_state(state.clone())
}

pub async fn run(state: Arc<AppState>) -> anyhow::Result<()> {
    let base = normalized_path(&state.config.websocket_path);
    let app = routes(&state);

    if state.config.tls.enabled {
        let tls = &state.config.tls;
        let rustls_config = axum_server::tls_rustls::RustlsConfig::from_pem_file(
            &tls.cert_path,
            &tls.key_path,
        )
        .await
        .with_context(|| {
            format!(
                "loading TLS cert {} and key {}",
                tls.cert_path.display(),
                tls.key_path.display()
            )
        })?;
        let listen = state.service_bind(state.config.listen);
        info!(%listen, websocket_path=%base, auth=state.brew_auth_enabled(), tls=true, "Brew server listening (TLS)");
        // TCP_NODELAY: see `nodelay_listener` below; axum-server's default
        // acceptor leaves Nagle on.
        let acceptor = axum_server::tls_rustls::RustlsAcceptor::new(rustls_config)
            .acceptor(axum_server::accept::NoDelayAcceptor::new());
        axum_server::bind(listen)
            .acceptor(acceptor)
            .serve(app.into_make_service_with_connect_info::<SocketAddr>())
            .await?;
    } else {
        let listen = state.service_bind(state.config.listen);
        let listener = nodelay_listener(tokio::net::TcpListener::bind(listen).await?);
        info!(%listen, websocket_path=%base, auth=state.brew_auth_enabled(), tls=false, "Brew server listening");
        axum::serve(listener, app.into_make_service_with_connect_info::<SocketAddr>()).await?;
    }
    Ok(())
}

/// Wraps the Brew listener so every accepted connection gets `TCP_NODELAY`.
///
/// Voice is a small (~56 byte) WebSocket message every 60ms per call. With
/// Nagle on, a frame written while the previous one is still unacknowledged
/// is held back until that ACK arrives -- and a Basestation that only
/// receives during a call sends nothing to piggyback ACKs on, so they are
/// delayed (Linux: >= 40ms). Once RTT + delayed ACK exceeds the 60ms frame
/// interval, frames leave late and bunched, which the Basestation's TDMA
/// downlink hears as choppy/garbled audio. axum 0.8 does not set it itself.
fn nodelay_listener(listener: tokio::net::TcpListener) -> axum::serve::TapIo<tokio::net::TcpListener, fn(&mut tokio::net::TcpStream)> {
    use axum::serve::ListenerExt;
    fn set_nodelay(tcp: &mut tokio::net::TcpStream) {
        if let Err(e) = tcp.set_nodelay(true) {
            warn!(error = %e, "failed to set TCP_NODELAY on Brew connection");
        }
    }
    listener.tap_io(set_nodelay as fn(&mut tokio::net::TcpStream))
}

pub(crate) fn normalized_path(path: &str) -> String {
    let mut p = if path.starts_with('/') { path.to_string() } else { format!("/{path}") };
    while p.len() > 1 && p.ends_with('/') { p.pop(); }
    p
}

/// HTTP header carrying the Brew protocol version, per the specification.
const X_BREW_VERSION: &str = "X-Brew-Version";
/// HTTP header carrying the Brew client mode (Terminal | Basestation).
const X_BREW_MODE: &str = "X-Brew-Mode";

fn brew_mode(headers: &HeaderMap) -> ClientMode {
    ClientMode::from_header(headers.get(X_BREW_MODE).and_then(|v| v.to_str().ok()))
}

/// The request's `User-Agent`, if it sent a non-empty one: what ties an
/// upgrade to its own discovery GET when `[auth]` is disabled.
fn user_agent(headers: &HeaderMap) -> Option<&str> {
    headers.get(header::USER_AGENT).and_then(|v| v.to_str().ok()).map(str::trim).filter(|ua| !ua.is_empty())
}

/// Validates the client's advertised `X-Brew-Version` header against the version
/// this server implements and returns the connection's seed version. A missing
/// header is accepted for backward compatibility and seeds `V0` (the version is
/// then resolved lazily from message content, exactly as real clients do). A
/// present but unsupported version yields `426 Upgrade Required` (as listed in
/// the spec's supported response codes).
fn check_brew_version(headers: &HeaderMap) -> Result<ConnVersion, Response> {
    let Some(raw) = headers.get(X_BREW_VERSION) else {
        debug!("no X-Brew-Version header; seeding V0 and detecting lazily");
        return Ok(ConnVersion::V0);
    };
    let requested = raw.to_str().ok().and_then(|s| s.trim().parse::<u8>().ok());
    match requested {
        // Any version from 1 up to the version we implement is accepted; we seed
        // the highest layout we mutually support.
        Some(v) if v >= 1 && v <= crate::protocol::BREW_PROTOCOL_VERSION => {
            Ok(ConnVersion::from_header_value(Some(v)))
        }
        Some(0) => Ok(ConnVersion::V0),
        other => {
            warn!(requested=?other, supported=crate::protocol::BREW_PROTOCOL_VERSION, "unsupported X-Brew-Version");
            let mut resp = (
                StatusCode::UPGRADE_REQUIRED,
                [(header::CONTENT_TYPE, "text/plain")],
                format!("Unsupported Brew version; this server implements version {}\n", crate::protocol::BREW_PROTOCOL_VERSION),
            ).into_response();
            if let Ok(v) = HeaderValue::from_str(&crate::protocol::BREW_PROTOCOL_VERSION.to_string()) {
                resp.headers_mut().insert(X_BREW_VERSION, v);
            }
            Err(resp)
        }
    }
}

/// Mode and seed version a WebSocket upgrade runs with. Brew clients announce
/// both on the discovery GET (`discovered`); FlowStation sends neither on the
/// upgrade itself, while brew-server peers up to 1.12 sent them only on the
/// upgrade. An X-Brew-Mode on the upgrade wins; the version is the higher of
/// the two, so neither request can demote the other, and `None` when neither
/// announced one (see `Client::version_announced`).
fn upgrade_mode_version(headers: &HeaderMap, discovered: Option<(ClientMode, Option<ConnVersion>)>) -> (ClientMode, Option<ConnVersion>) {
    let (mode, version) = discovered.unwrap_or_default();
    let mode = if headers.contains_key(X_BREW_MODE) { brew_mode(headers) } else { mode };
    // Only consulted when present, so a plain upgrade does not log the
    // "seeding V0" fallback for a version discovery already settled; a value
    // we cannot use announces nothing.
    let announced = if headers.contains_key(X_BREW_VERSION) { check_brew_version(headers).ok() } else { None };
    let version = match (version, announced) {
        (Some(v), Some(a)) if a.as_u8() > v.as_u8() => Some(a),
        (v, a) => v.or(a),
    };
    (mode, version)
}

/// Loop-safe federation negotiation for one inbound connection: Ok(Some(neighbour_id))
/// when both sides speak it, Ok(None) for a legacy peer, Basestation or Terminal,
/// Err(()) when the peer claims our own server id (a link to ourselves).
fn negotiate_federation(mode: ClientMode, headers: &HeaderMap, loop_safe: bool, own_id: u64) -> Result<Option<u64>, ()> {
    let header = |name: &str| headers.get(name).and_then(|v| v.to_str().ok());
    if mode != ClientMode::Peer || !loop_safe || !fedroute::federation_offered(header(fedroute::X_BREW_FEDERATION)) {
        return Ok(None);
    }
    match header(fedroute::X_BREW_SERVER_ID).and_then(fedroute::parse_server_id) {
        Some(id) if id == own_id => Err(()),
        neighbour => Ok(neighbour),
    }
}

/// Whether a `User-Agent` is a Tetra Dispatch console (`TetraDispatch/<version>`).
fn is_dispatch_console(user_agent: &str) -> bool {
    user_agent.trim_start().to_ascii_lowercase().starts_with("tetradispatch/")
}

/// IP address a configured reverse proxy reports for its client. The proxy must
/// overwrite `X-Real-IP` with the address it observed; untrusted peers' headers
/// are ignored. Only one bare IP is accepted, never a list or `X-Forwarded-For`.
pub(crate) fn effective_remote_ip(
    peer: SocketAddr,
    headers: &HeaderMap,
    trusted_proxies: &[IpAddr],
) -> IpAddr {
    if !trusted_proxies.contains(&peer.ip()) {
        return peer.ip();
    }
    let mut values = headers.get_all("x-real-ip").iter();
    let ip = match (values.next(), values.next()) {
        (Some(value), None) => value.to_str().ok().and_then(|v| v.parse::<IpAddr>().ok()),
        _ => None,
    };
    ip.unwrap_or_else(|| peer.ip())
}

pub(crate) async fn brew_discovery(
    State(state): State<Arc<AppState>>,
    ConnectInfo(peer_addr): ConnectInfo<SocketAddr>,
    request: Request<axum::body::Body>,
) -> Response {
    state.purge_ephemeral().await;
    let (mut parts, _body) = request.into_parts();
    let remote_ip = effective_remote_ip(peer_addr, &parts.headers, &state.config.proxy.trusted_ips);
    let request_uri = parts.uri.path().to_string();

    let is_upgrade = parts.headers.get(header::UPGRADE).and_then(|v| v.to_str().ok())
        .map(|v| v.eq_ignore_ascii_case("websocket")).unwrap_or(false);

    // A blocked app (Server settings) never gets further than this: into the
    // honeypot, or 403. With [auth] on it is asked for its login as anyone
    // is; whatever it gives is taken and kept with the attempt.
    let verdict = crate::app_block::verdict(&state, user_agent(&parts.headers));
    if verdict != crate::app_block::Verdict::Admit {
        let agent = user_agent(&parts.headers);
        let login = if !is_upgrade && state.brew_auth_enabled() {
            match blocked_login(&state, &parts.headers, &request_uri).await {
                Some(login) => Some(login),
                None => return digest_challenge(&state).await,
            }
        } else {
            None
        };
        return match verdict {
            crate::app_block::Verdict::Trap(entry) if is_upgrade => trap_upgrade(state, &mut parts, remote_ip, entry, None).await,
            crate::app_block::Verdict::Trap(_) => honeypot_discovery(&state, login),
            crate::app_block::Verdict::Refuse(entry) => crate::app_block::refuse(&state, &entry, agent, remote_ip, login),
            crate::app_block::Verdict::Admit => unreachable!(),
        };
    }

    // `None` when the request announced no version at all.
    let seed_version = match check_brew_version(&parts.headers) {
        Ok(v) => parts.headers.contains_key(X_BREW_VERSION).then_some(v),
        Err(resp) => return resp,
    };

    let mode = brew_mode(&parts.headers);

    // Direct WS mode remains available only when Digest is disabled. A
    // Basestation announces its mode and version on the discovery GET and
    // upgrades without them, so pick up what the same address announced
    // there (see `discovery_hints`) -- only when the upgrade comes with the
    // same User-Agent, as FlowStation's does, so another client behind the
    // same NAT never inherits it. With no hint this is the upgrade's own
    // headers, as before.
    if is_upgrade && !state.brew_auth_enabled() {
        let hint = {
            let mut inner = state.inner.write().await;
            let agent = user_agent(&parts.headers);
            let ours = inner.discovery_hints.get(&remote_ip).is_some_and(|(_, hinted, _, _)| Some(hinted.as_str()) == agent);
            if ours { inner.discovery_hints.remove(&remote_ip).map(|(_, _, m, v)| (m, v)) } else { None }
        };
        let (mode, seed_version) = upgrade_mode_version(&parts.headers, hint);
        return upgrade_from_parts(state, &mut parts, mode, seed_version, peer_addr, remote_ip, None).await;
    }

    if state.brew_auth_enabled() {
        let Some(username) = verify_digest(&state, &parts.headers, "GET", &request_uri).await else {
            return digest_challenge(&state).await;
        };
        let token = Uuid::new_v4().simple().to_string();
        state.inner.write().await.auth_sessions.insert(token.clone(), (Instant::now(), mode, seed_version, Some(username)));
        let path = format!("{}/session/{}", normalized_path(&state.config.websocket_path), token);
        return (
            StatusCode::OK,
            [
                (header::CONTENT_TYPE, "text/plain"),
                (header::HeaderName::from_static("x-brew-version"), version_header_value()),
            ],
            path,
        ).into_response();
    }

    // Never for a peer: every brew-server announces Peer on the upgrade itself,
    // and an address alone must not make some other client a peer (full table
    // sync, relayed registrations).
    let announced = parts.headers.contains_key(X_BREW_MODE) || parts.headers.contains_key(X_BREW_VERSION);
    if announced && mode != ClientMode::Peer {
        if let Some(agent) = user_agent(&parts.headers) {
            let hint = (Instant::now(), agent.to_string(), mode, seed_version);
            state.inner.write().await.discovery_hints.insert(remote_ip, hint);
        }
    }
    (
        StatusCode::OK,
        [
            (header::CONTENT_TYPE, "text/plain"),
            (header::HeaderName::from_static("x-brew-version"), version_header_value()),
        ],
        normalized_path(&state.config.websocket_path),
    ).into_response()
}

/// The login a blocked app gives on its discovery GET with `[auth]` on, and
/// whether it is right; `None` while it has given none (it is then asked
/// for one, as anyone is). Its password is never kept or shown.
async fn blocked_login(state: &Arc<AppState>, headers: &HeaderMap, uri: &str) -> Option<crate::app_block::Login> {
    let value = headers.get(header::AUTHORIZATION).and_then(|v| v.to_str().ok())?;
    if !value.starts_with("Digest ") { return None; }
    let name: String = parse_digest(value).get("username")?.chars().filter(|c| !c.is_control()).take(32).collect();
    if name.is_empty() { return None; }
    let known = state.logins.brew.read().is_ok_and(|u| u.contains_key(&name));
    let state_txt = if verify_digest(state, headers, "GET", uri).await.is_some() {
        "ok"
    } else if known {
        "wrong password"
    } else {
        "unknown login"
    };
    Some(crate::app_block::Login { name, state: state_txt })
}

/// The answer to a blocked app's discovery GET when it goes to the honeypot:
/// the one any client gets, with a session path when `[auth]` is on (that
/// path leads into the honeypot too; the login it gave is kept for it).
fn honeypot_discovery(state: &AppState, login: Option<crate::app_block::Login>) -> Response {
    let base = normalized_path(&state.config.websocket_path);
    let path = if state.brew_auth_enabled() {
        let token = Uuid::new_v4().simple().to_string();
        if let Some(login) = login { state.app_block.hold_login(token.clone(), login, crate::telemetry::now_ms()); }
        format!("{base}/session/{token}")
    } else {
        base
    };
    (
        StatusCode::OK,
        [
            (header::CONTENT_TYPE, "text/plain"),
            (header::HeaderName::from_static("x-brew-version"), version_header_value()),
        ],
        path,
    ).into_response()
}

/// The honeypot (see `app_block`): a blocked app's WebSocket upgrade is
/// accepted like any other, but the connection is never attached, so
/// nothing it sends reaches the network and nothing is sent to it.
async fn trap_upgrade(state: Arc<AppState>, parts: &mut axum::http::request::Parts, remote_ip: IpAddr, entry: String, login: Option<crate::app_block::Login>) -> Response {
    let agent = user_agent(&parts.headers).unwrap_or_default().chars().take(120).collect::<String>();
    match WebSocketUpgrade::from_request_parts(parts, &state).await {
        Ok(ws) => {
            let protocol = state.config.websocket_subprotocol.clone();
            ws.protocols([protocol])
                .on_upgrade(move |socket| honeypot_session(state, socket, remote_ip, entry, agent, login))
                .into_response()
        }
        Err(rejection) => rejection.into_response(),
    }
}

/// Holds a blocked app's connection: reads and drops what it sends (noting
/// the ISSIs it registers, for the card), answers its pings, pings it as any
/// link and closes once it is silent past the keepalive timeout, and lets it
/// go once its entry is removed or the honeypot is switched off (it then
/// comes back in properly, or gets 403).
async fn honeypot_session(state: Arc<AppState>, socket: WebSocket, remote_ip: IpAddr, entry: String, agent: String, login: Option<crate::app_block::Login>) {
    let id = Uuid::new_v4();
    let now = crate::telemetry::now_ms();
    let attempt = state.app_block.record(&entry, &agent, remote_ip, login.clone(), Vec::new(), "honeypot", now);
    let held = crate::app_block::Trapped { name: entry.clone(), agent: agent.clone(), remote_addr: remote_ip.to_string(), since_ms: now, login, issis: Vec::new(), attempt };
    if !state.app_block.trap(id, held) {
        debug!(%remote_ip, app = %entry, "honeypot full; connection dropped");
        return;
    }
    debug!(%id, %remote_ip, app = %entry, "blocked app held in the honeypot");
    let mut changes = state.app_block.subscribe();
    // An entry removed between the upgrade and here lets it go at once.
    changes.mark_changed();
    let (mut ws_tx, mut ws_rx) = socket.split();
    let keepalive = crate::federation::Keepalive::from_config(&state.config.federation);
    let mut ping = keepalive.map(crate::federation::Keepalive::ping_timer);
    let mut last_seen = tokio::time::Instant::now();
    loop {
        let silent = async {
            match keepalive {
                Some(k) => tokio::time::sleep_until(last_seen + k.timeout).await,
                None => std::future::pending::<()>().await,
            }
        };
        tokio::select! {
            item = ws_rx.next() => match item {
                Some(Ok(Message::Close(_))) | Some(Err(_)) | None => break,
                // Dropped: nothing reaches the network. Only the ISSIs it
                // registers are noted.
                Some(Ok(Message::Binary(data))) => {
                    last_seen = tokio::time::Instant::now();
                    if let Ok(crate::protocol::BrewMessage::Subscriber(m)) = crate::protocol::parse(&data) {
                        if matches!(m.msg_type, crate::protocol::SUB_REGISTER | crate::protocol::SUB_REREGISTER | crate::protocol::SUB_AFFILIATE) {
                            state.app_block.note_issi(id, m.issi);
                        }
                    }
                }
                Some(Ok(_)) => last_seen = tokio::time::Instant::now(),
            },
            _ = silent => break,
            _ = crate::federation::ping_due(&mut ping) => {
                if ws_tx.send(Message::Ping(Default::default())).await.is_err() { break; }
            }
            _ = crate::app_block::until_released(&state, &mut changes, &agent) => break,
        }
    }
    state.app_block.release(id);
    debug!(%id, %remote_ip, app = %entry, "honeypot connection ended");
}

fn version_header_value() -> &'static str {
    // BREW_PROTOCOL_VERSION is a small constant; map it to a static string so it
    // can be used directly in the header array without allocation.
    match crate::protocol::BREW_PROTOCOL_VERSION {
        1 => "1",
        _ => "1",
    }
}

async fn brew_session_endpoint(
    State(state): State<Arc<AppState>>,
    Path(token): Path<String>,
    ConnectInfo(peer_addr): ConnectInfo<SocketAddr>,
    request: Request<axum::body::Body>,
) -> Response {
    state.purge_ephemeral().await;
    let (mut parts, _body) = request.into_parts();
    let remote_ip = effective_remote_ip(peer_addr, &parts.headers, &state.config.proxy.trusted_ips);
    let is_upgrade = parts.headers.get(header::UPGRADE).and_then(|v| v.to_str().ok())
        .map(|v| v.eq_ignore_ascii_case("websocket")).unwrap_or(false);
    // A blocked app: the honeypot's session path (from `honeypot_discovery`)
    // or a real one, it goes no further. The login comes from its discovery.
    let verdict = crate::app_block::verdict(&state, user_agent(&parts.headers));
    if verdict != crate::app_block::Verdict::Admit {
        let login = match state.app_block.take_login(&token, crate::telemetry::now_ms()) {
            Some(login) => Some(login),
            None => state.inner.write().await.auth_sessions.remove(&token)
                .and_then(|(_, _, _, user)| user)
                .map(|name| crate::app_block::Login { name, state: "ok" }),
        };
        return match verdict {
            crate::app_block::Verdict::Trap(entry) if is_upgrade => trap_upgrade(state, &mut parts, remote_ip, entry, login).await,
            crate::app_block::Verdict::Trap(_) => StatusCode::BAD_REQUEST.into_response(),
            crate::app_block::Verdict::Refuse(entry) => crate::app_block::refuse(&state, &entry, user_agent(&parts.headers), remote_ip, login),
            crate::app_block::Verdict::Admit => unreachable!(),
        };
    }
    if !state.brew_auth_enabled() { return StatusCode::NOT_FOUND.into_response(); }
    let valid = state.inner.read().await.auth_sessions.contains_key(&token);
    if !valid { return StatusCode::UNAUTHORIZED.into_response(); }
    if !is_upgrade { return StatusCode::BAD_REQUEST.into_response(); }

    // Session URLs are single-use. The established WebSocket is the authenticated
    // session. Recover the mode, seed version and authenticated username
    // captured during the discovery GET; a Basestation's WebSocket handshake
    // carries neither the X-Brew-Mode/X-Brew-Version headers nor
    // Authorization. Older brew-server peers announce mode and version only
    // on the handshake, so those still count when present (see
    // `upgrade_mode_version`).
    let (stored_mode, stored_version, username) = state.inner.write().await.auth_sessions.remove(&token)
        .map(|(_, mode, ver, user)| (mode, ver, user))
        .unwrap_or_default();
    let (mode, seed_version) = upgrade_mode_version(&parts.headers, Some((stored_mode, stored_version)));
    upgrade_from_parts(state, &mut parts, mode, seed_version, peer_addr, remote_ip, username).await
}

/// `X-Brew-Extensions` for a Basestation: `mni` only while Multi Network is on;
/// `fleet-control` while the control channel is on (Fleet Control runs over it,
/// and the station shows its switch even before its channel is set up), and
/// `dgna-report` with it (the reports come over the control channel; listed
/// here so the station shows it under Server features). `link-announce`
/// always: the answer says where the telemetry and control listeners are.
fn brew_offer(mni_on: bool, control_on: bool) -> String {
    // `link-announce`: this answer can carry the telemetry and control
    // addresses for the login (see `link_announce`).
    let mut offer = format!("{}, {}", crate::carriers::EXTENSIONS, crate::link_announce::CAPABILITY);
    if mni_on { offer = format!("{offer}, {}", crate::visitors::CAPABILITY); }
    if control_on { offer = format!("{offer}, {}, {}", crate::fleet::CAPABILITY, crate::dgna_registry::CAPABILITY); }
    offer
}

/// Extensions offered to a Terminal-mode login.
fn terminal_offer(mni_on: bool) -> String {
    let mut offer = vec![crate::group_access::CAPABILITY];
    if mni_on { offer.push(crate::visitors::CAPABILITY); }
    offer.push(crate::protocol::EXT_EMERGENCY_CLEAR);
    offer.push(crate::protocol::EXT_STATUS_MSG);
    offer.join(", ")
}

#[cfg(test)]
#[test]
fn terminal_gets_mni_only_with_multi_network_on() {
    assert_eq!(terminal_offer(false), "group-access, emergency-clear, status-msg");
    assert_eq!(terminal_offer(true), "group-access, mni, emergency-clear, status-msg");
}

#[cfg(test)]
#[test]
fn fleet_control_offered_only_with_the_control_channel() {
    assert!(!brew_offer(false, false).contains("fleet-control"));
    assert!(brew_offer(false, true).ends_with(", fleet-control, dgna-report"));
    assert!(brew_offer(true, true).contains(", mni, fleet-control"));
    assert!(!brew_offer(true, false).contains("dgna-report"));
}

#[cfg(test)]
#[test]
fn a_basestation_is_always_offered_link_announce() {
    for (mni, control) in [(false, false), (true, false), (false, true), (true, true)] {
        let offer = brew_offer(mni, control);
        assert!(offer.split(',').any(|e| e.trim() == "link-announce"), "{offer}");
        assert!(offer.starts_with(crate::carriers::EXTENSIONS), "the older names keep their place: {offer}");
    }
    assert!(!terminal_offer(true).contains("link-announce"), "terminals have no telemetry or control link");
}

async fn upgrade_from_parts(state: Arc<AppState>, parts: &mut axum::http::request::Parts, mode: ClientMode, seed_version: Option<ConnVersion>, peer_addr: SocketAddr, remote_ip: IpAddr, username: Option<String>) -> Response {
    // Decided on the upgrade's own headers, which every brew-server that
    // speaks it sends whether or not [auth] put a discovery GET in between.
    let own_id = state.inner.read().await.fed.self_id;
    let fed_neighbour = match negotiate_federation(mode, &parts.headers, state.config.federation.loop_safe, own_id) {
        Ok(neighbour) => neighbour,
        Err(()) => {
            warn!(%peer_addr, client_ip = %remote_ip, "federation peer presented this server's own id (a link to ourselves); refusing");
            return (StatusCode::CONFLICT, [(header::CONTENT_TYPE, "text/plain")], "Federation link to this server itself\n").into_response();
        }
    };
    let console = parts.headers.get(header::USER_AGENT).and_then(|v| v.to_str().ok()).is_some_and(is_dispatch_console);
    // What the client says it is (FlowStation: "Bost FlowStation/v0.5.6-<hash>"),
    // shown on the dashboard.
    let agent = user_agent(&parts.headers).map(|a| a.chars().take(120).collect::<String>());
    match WebSocketUpgrade::from_request_parts(parts, &state).await {
        Ok(ws) => {
            let requested = parts.headers.get(header::SEC_WEBSOCKET_PROTOCOL).and_then(|v| v.to_str().ok()).unwrap_or_default();
            debug!(requested_subprotocol=requested, mode=mode.as_str(), seed_version=?seed_version.map(ConnVersion::as_u8), loop_safe=fed_neighbour.is_some(), "WebSocket upgrade request");
            let protocol = state.config.websocket_subprotocol.clone();
            let state_mn_enabled = state.networks.read().map(|c| c.enabled && !c.networks.is_empty()).unwrap_or(false);
            let control_on = state.config.control.enabled;
            // Where this login finds the telemetry and control listeners
            // (`link-announce`); taken now, the login moves into the session.
            let mut link_headers = axum::http::HeaderMap::new();
            if mode == ClientMode::Basestation {
                crate::link_announce::add_headers(&state, username.as_deref(), &mut link_headers);
            }
            let mut response = ws.protocols([protocol])
                .on_upgrade(move |socket| client_session(state, socket, mode, seed_version, peer_addr, remote_ip, username, fed_neighbour, console, agent))
                .into_response();
            if mode == ClientMode::Basestation {
                // Tells a Basestation which Brew extensions it may use here;
                // one that sees no such header (TetraPack, Brandmeister) sends
                // none of them.
                // `mni` only while Multi Network is on (its main switch).
                let mni_on = state_mn_enabled;
                let offer = brew_offer(mni_on, control_on);
                if let Ok(v) = HeaderValue::from_str(&offer) { response.headers_mut().insert(crate::carriers::X_BREW_EXTENSIONS, v); }
                response.headers_mut().extend(link_headers);
            } else if mode == ClientMode::Terminal {
                // A terminal app can ask for its group access (`group-access`,
                // docs/Brew-Extensions.md 12.3) and, while Multi Network is
                // on, name its home network (`mni`, 12b.6), and accept a
                // remote end of its emergency (`emergency-clear`, 12.4) and a
                // pre-coded status named as one (`status-msg`, 12l). The other
                // Basestation extensions need a station.
                if let Ok(v) = HeaderValue::from_str(&terminal_offer(state_mn_enabled)) { response.headers_mut().insert(crate::carriers::X_BREW_EXTENSIONS, v); }
            }
            if fed_neighbour.is_some() {
                // Accepting: the dialling side only switches to loop-safe mode
                // when it sees these in the 101.
                let headers = response.headers_mut();
                headers.insert(fedroute::X_BREW_FEDERATION, HeaderValue::from_static("1"));
                if let Ok(id) = HeaderValue::from_str(&fedroute::format_server_id(own_id)) {
                    headers.insert(fedroute::X_BREW_SERVER_ID, id);
                }
            }
            response
        }
        Err(rejection) => rejection.into_response(),
    }
}

pub(crate) async fn digest_challenge(state: &Arc<AppState>) -> Response {
    let nonce = Uuid::new_v4().simple().to_string();
    state.inner.write().await.digest_nonces.insert(nonce.clone(), Instant::now());
    let opaque = md5_hex(&format!("{}:brew", state.config.auth.realm));
    let challenge = format!("Digest realm=\"{}\", nonce=\"{}\", qop=\"auth\", opaque=\"{}\"",
        state.config.auth.realm, nonce, opaque);
    let mut response = StatusCode::UNAUTHORIZED.into_response();
    response.headers_mut().insert(header::WWW_AUTHENTICATE, HeaderValue::from_str(&challenge).unwrap());
    response
}

fn md5_hex(input: &str) -> String { format!("{:x}", md5::compute(input.as_bytes())) }

fn parse_digest(header_value: &str) -> HashMap<String, String> {
    let mut out = HashMap::new();
    let value = header_value.trim().strip_prefix("Digest ").unwrap_or(header_value.trim());
    for part in value.split(',') {
        if let Some((k, v)) = part.trim().split_once('=') {
            out.insert(k.trim().to_ascii_lowercase(), v.trim().trim_matches('"').to_string());
        }
    }
    out
}

/// Maximum number of digits allowed in a Brew (Basestation) username. TETRA
/// subscriber identities used as Brew usernames are constrained to at most 7
/// decimal digits.
const MAX_BREW_USERNAME_DIGITS: usize = 7;

/// A Brew username must be non-empty, all decimal digits, and at most
/// `MAX_BREW_USERNAME_DIGITS` long.
pub(crate) fn is_valid_brew_username(username: &str) -> bool {
    !username.is_empty()
        && username.len() <= MAX_BREW_USERNAME_DIGITS
        && username.bytes().all(|b| b.is_ascii_digit())
}

/// Verifies a Digest `Authorization` header and, on success, returns the
/// authenticated Brew username -- the caller threads it through so the
/// connection's `Client.username` can be matched against `[bts_locations]`.
pub(crate) async fn verify_digest(state: &Arc<AppState>, headers: &HeaderMap, method: &str, expected_uri: &str) -> Option<String> {
    let value = headers.get(header::AUTHORIZATION).and_then(|v| v.to_str().ok())?;
    if !value.starts_with("Digest ") { return None; }
    let p = parse_digest(value);
    let username = p.get("username")?;
    if !is_valid_brew_username(username) {
        warn!(username = %username, "rejecting Brew auth: username must be 1-7 digits");
        return None;
    }
    let password = state.logins.brew.read().ok().and_then(|u| u.get(username).cloned())?;
    let nonce = p.get("nonce")?;
    if !state.inner.read().await.digest_nonces.contains_key(nonce) { return None; }
    let realm = p.get("realm").map(String::as_str).unwrap_or("");
    if realm != state.config.auth.realm { return None; }
    let uri = p.get("uri").map(String::as_str).unwrap_or("");
    if uri != expected_uri { return None; }
    let received = p.get("response")?;

    let ha1 = md5_hex(&format!("{}:{}:{}", username, realm, password));
    let ha2 = md5_hex(&format!("{}:{}", method, uri));
    let expected = if p.get("qop").map(|s| s.contains("auth")).unwrap_or(false) {
        let nc = p.get("nc").map(String::as_str).unwrap_or("");
        let cnonce = p.get("cnonce").map(String::as_str).unwrap_or("");
        md5_hex(&format!("{}:{}:{}:{}:auth:{}", ha1, nonce, nc, cnonce, ha2))
    } else {
        md5_hex(&format!("{}:{}:{}", ha1, nonce, ha2))
    };
    let ok = expected.eq_ignore_ascii_case(received);
    if !ok { return None; }
    state.inner.write().await.digest_nonces.remove(nonce);
    Some(username.clone())
}

async fn client_session(state: Arc<AppState>, socket: WebSocket, mode: ClientMode, seed_version: Option<ConnVersion>, peer_addr: SocketAddr, remote_ip: IpAddr, username: Option<String>, fed_neighbour: Option<u64>, console: bool, agent: Option<String>) {
    let id = Uuid::new_v4();
    let (mut ws_tx, mut ws_rx) = socket.split();
    let (tx, mut rx) = mpsc::unbounded_channel::<Vec<u8>>();
    let connected_at_ms = crate::telemetry::now_ms();
    // An inbound federation peer link gets this server's full table too:
    // `federation::run`'s outbound dial side syncs its own state to us once
    // connected, but that is only half the story -- an inbound-only link (or
    // one that reconnects from the far end) would otherwise never learn about
    // registrations that predate it.
    let version = seed_version.unwrap_or_default();
    let client = Client {
        tx,
        mode,
        version,
        version_announced: seed_version.is_some(),
        remote_addr: Some(peer_addr),
        client_ip: (remote_ip != peer_addr.ip()).then_some(remote_ip),
        connected_at_ms,
        username: username.clone(),
    };
    crate::federation::attach_client(&state, id, client, fed_neighbour).await;
    if console {
        state.inner.write().await.consoles.insert(id);
    }
    // An app blocked while it is connected is closed at once (and comes back
    // into the honeypot, or gets 403). Checked once right away too, in case
    // it was blocked between the upgrade and here.
    let mut app_changes = state.app_block.subscribe();
    app_changes.mark_changed();
    let app = agent.clone();
    if let Some(agent) = agent {
        state.inner.write().await.client_agents.insert(id, agent);
    }
    info!(%id, console, mode=mode.as_str(), version=version.as_u8(), version_announced=seed_version.is_some(), peer_addr = %peer_addr, client_ip = %remote_ip, username=username.as_deref().unwrap_or(""),
        loop_safe_neighbour=fed_neighbour.map(fedroute::format_server_id).unwrap_or_default(), "Basestation connected");

    // Every link is pinged and closed once silent (see `federation::Keepalive`).
    // Without this a Basestation or Terminal whose peer vanished without a FIN
    // (NAT/proxy expiry, power loss) stays "connected" until TCP gives up, an
    // idle socket sends nothing, so it lingers for days on the dashboard.
    // Standard WebSocket stacks answer pings on their own.
    let keepalive = crate::federation::Keepalive::from_config(&state.config.federation);
    let mut ping = keepalive.map(crate::federation::Keepalive::ping_timer);
    let writer = tokio::spawn(async move {
        loop {
            tokio::select! {
                packet = rx.recv() => {
                    let Some(packet) = packet else { break };
                    if ws_tx.send(Message::Binary(packet.into())).await.is_err() { break; }
                }
                _ = crate::federation::ping_due(&mut ping) => {
                    if ws_tx.send(Message::Ping(Default::default())).await.is_err() { break; }
                }
            }
        }
    });

    loop {
        let next = tokio::select! {
            next = crate::federation::next_frame(&mut ws_rx, keepalive) => next,
            entry = crate::app_block::until_refused(&state, &mut app_changes, app.as_deref()) => {
                warn!(%id, peer_addr = %peer_addr, client_ip = %remote_ip, app = %entry, login = username.as_deref().unwrap_or(""), "connection of a blocked app closed");
                // Kept for the card: who it was, and the ISSIs it had registered.
                let mut issis: Vec<u32> = state.inner.read().await.subscribers.iter()
                    .filter(|(_, s)| s.client_id == id).map(|(issi, _)| *issi).collect();
                issis.sort_unstable();
                issis.truncate(20);
                let login = username.clone().map(|name| crate::app_block::Login { name, state: "ok" });
                state.app_block.record(&entry, app.as_deref().unwrap_or_default(), remote_ip, login, issis, "dropped", crate::telemetry::now_ms());
                break;
            }
        };
        let item = match next {
            Ok(Some(item)) => item,
            Ok(None) => break,
            Err(_) => { warn!(%id, peer_addr = %peer_addr, client_ip = %remote_ip, "link silent past keepalive timeout; closing"); break; }
        };
        match item {
            Ok(Message::Binary(data)) => router::handle_packet(state.clone(), id, data.to_vec()).await,
            Ok(Message::Ping(_)) => debug!(%id, "ping received"),
            Ok(Message::Pong(_)) => debug!(%id, "pong received"),
            Ok(Message::Close(_)) => break,
            Ok(Message::Text(_)) => warn!(%id, "text WebSocket message ignored"),
            Err(e) => { warn!(%id, error=%e, "WebSocket receive error"); break; }
        }
    }

    writer.abort();
    state.cleanup_client(id).await;
    info!(%id, "Basestation disconnected");
}

#[cfg(test)]
mod tests {
    use super::{is_valid_brew_username, negotiate_federation, upgrade_mode_version, ClientMode, ConnVersion, HeaderMap};

    fn headers(pairs: &[(&'static str, &'static str)]) -> HeaderMap {
        let mut h = HeaderMap::new();
        for (k, v) in pairs { h.insert(*k, v.parse().unwrap()); }
        h
    }

    #[test]
    fn x_real_ip_only_from_an_explicitly_trusted_proxy_and_one_bare_ip() {
        use super::{effective_remote_ip, IpAddr, SocketAddr};
        let peer = "127.0.0.1:50000".parse::<SocketAddr>().unwrap();
        let trusted = ["127.0.0.1".parse().unwrap()];
        // The header is ignored unless the socket peer is explicitly trusted.
        assert_eq!(effective_remote_ip(peer, &headers(&[("X-Real-IP", "203.0.113.7")]), &[]), peer.ip());
        // The proxy-reported address is an IP, not a synthetic SocketAddr.
        assert_eq!(
            effective_remote_ip(peer, &headers(&[("X-Real-IP", "203.0.113.7")]), &trusted),
            "203.0.113.7".parse::<IpAddr>().unwrap(),
        );
        assert_eq!(
            effective_remote_ip(peer, &headers(&[("X-Real-IP", "2001:db8::42")]), &trusted),
            "2001:db8::42".parse::<IpAddr>().unwrap(),
        );
        let v6_peer = "[::1]:50000".parse::<SocketAddr>().unwrap();
        let trusted_v6 = ["::1".parse().unwrap()];
        assert_eq!(
            effective_remote_ip(v6_peer, &headers(&[("X-Real-IP", "198.51.100.3")]), &trusted_v6),
            "198.51.100.3".parse::<IpAddr>().unwrap(),
        );

        // Missing or unusable header: use the socket peer IP.
        assert_eq!(effective_remote_ip(peer, &headers(&[]), &trusted), peer.ip());
        for bad in ["1.2.3.4, 5.6.7.8", "1.2.3.4:9999", " 1.2.3.4", "not-an-ip", "", "999.1.1.1"] {
            assert_eq!(effective_remote_ip(peer, &headers(&[("X-Real-IP", bad)]), &trusted), peer.ip(), "accepted {bad:?}");
        }
        let mut duplicate = headers(&[("X-Real-IP", "203.0.113.7")]);
        duplicate.append("X-Real-IP", "198.51.100.8".parse().unwrap());
        assert_eq!(effective_remote_ip(peer, &duplicate, &trusted), peer.ip());
        // X-Forwarded-For on its own is never trusted (client-controlled first entry).
        assert_eq!(effective_remote_ip(peer, &headers(&[("X-Forwarded-For", "203.0.113.99")]), &trusted), peer.ip());
        // X-Forwarded-For alongside a bad X-Real-IP does not rescue it either.
        assert_eq!(
            effective_remote_ip(peer, &headers(&[("X-Real-IP", "bad"), ("X-Forwarded-For", "203.0.113.99")]), &trusted),
            peer.ip(),
        );

        // A peer not in the explicit list can never override its own address.
        let ext = "198.51.100.9:443".parse::<SocketAddr>().unwrap();
        assert_eq!(effective_remote_ip(ext, &headers(&[("X-Real-IP", "203.0.113.7")]), &trusted), ext.ip());
    }

    #[tokio::test]
    async fn real_upgrades_keep_socket_peer_and_record_client_ip() {
        use super::{brew_discovery, brew_session_endpoint, get, AppState, ClientMode, Instant, SocketAddr};
        use std::time::Duration;
        use tokio_tungstenite::tungstenite::client::IntoClientRequest;

        let mut state = AppState::for_test();
        std::sync::Arc::get_mut(&mut state).unwrap().config.proxy.trusted_ips =
            vec!["127.0.0.1".parse().unwrap()];
        state.brew_auth.store(true, std::sync::atomic::Ordering::SeqCst);
        let app = axum::Router::new()
            .route("/brew", get(brew_discovery))
            .route("/brew/session/{token}", get(brew_session_endpoint))
            .with_state(state.clone());
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            axum::serve(listener, app.into_make_service_with_connect_info::<SocketAddr>()).await
        });

        // A session token from discovery, used on the session upgrade.
        {
            let mut inner = state.inner.write().await;
            inner.auth_sessions.insert("tok-real".into(), (Instant::now(), ClientMode::Basestation, None, Some("9900002".into())));
            inner.auth_sessions.insert("tok-bad".into(), (Instant::now(), ClientMode::Basestation, None, Some("9900004".into())));
        }
        let open = |path: &str, pairs: &[(&'static str, &'static str)]| {
            let mut request = format!("ws://{addr}{path}").into_client_request().unwrap();
            for (k, v) in pairs { request.headers_mut().insert(*k, v.parse().unwrap()); }
            tokio_tungstenite::connect_async(request)
        };

        // Two session upgrades with auth on: one valid X-Real-IP, one with a list (rejected).
        let (_a, _) = open("/brew/session/tok-real", &[("X-Real-IP", "203.0.113.50")]).await.unwrap();
        let (_b, _) = open("/brew/session/tok-bad", &[("X-Real-IP", "203.0.113.50, 10.0.0.1")]).await.unwrap();

        let deadline = tokio::time::Instant::now() + Duration::from_secs(2);
        while state.inner.read().await.clients.len() < 2 && tokio::time::Instant::now() < deadline {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        let inner = state.inner.read().await;
        let clients: Vec<_> = inner.clients.values().collect();
        assert_eq!(clients.len(), 2);
        let addresses: Vec<_> = clients.iter().map(|c| (c.remote_addr, c.client_ip)).collect();
        assert!(addresses.iter().any(|(_, ip)| *ip == Some("203.0.113.50".parse().unwrap())), "{addresses:?}");
        assert!(addresses.iter().all(|(peer, _)| peer.unwrap().ip().is_loopback()), "{addresses:?}");
        assert!(clients.iter().any(|c| c.display_remote_addr().as_deref() == Some("203.0.113.50")));
    }

    #[test]
    fn plain_upgrade_keeps_what_discovery_announced() {
        // FlowStation: mode/version on the discovery GET only.
        let discovered = Some((ClientMode::Terminal, Some(ConnVersion::V1)));
        assert_eq!(upgrade_mode_version(&headers(&[]), discovered), (ClientMode::Terminal, Some(ConnVersion::V1)));
        assert_eq!(upgrade_mode_version(&headers(&[]), None), (ClientMode::Basestation, None));
    }

    #[test]
    fn only_an_x_brew_version_announces_a_version() {
        // FlowStation without digest credentials: no discovery GET, a bare upgrade.
        assert_eq!(upgrade_mode_version(&headers(&[("X-Brew-Mode", "Basestation")]), None), (ClientMode::Basestation, None));
        // An explicit v0, on either request.
        assert_eq!(upgrade_mode_version(&headers(&[("X-Brew-Version", "0")]), None), (ClientMode::Basestation, Some(ConnVersion::V0)));
        assert_eq!(upgrade_mode_version(&headers(&[]), Some((ClientMode::Basestation, Some(ConnVersion::V0)))), (ClientMode::Basestation, Some(ConnVersion::V0)));
        // A value we cannot use is no announcement.
        assert_eq!(upgrade_mode_version(&headers(&[("X-Brew-Version", "99")]), None), (ClientMode::Basestation, None));
    }

    #[test]
    fn old_peer_announcing_on_upgrade_only_is_recognised() {
        // brew-server <= 1.12 dialling a server with [auth]: the discovery GET
        // carried nothing, so the session token holds the defaults.
        let upgrade = headers(&[("X-Brew-Mode", "Peer"), ("X-Brew-Version", "1")]);
        let discovered = Some((ClientMode::Basestation, None));
        assert_eq!(upgrade_mode_version(&upgrade, discovered), (ClientMode::Peer, Some(ConnVersion::V1)));
    }

    #[test]
    fn upgrade_never_demotes_the_discovered_version() {
        let upgrade = headers(&[("X-Brew-Version", "0")]);
        assert_eq!(upgrade_mode_version(&upgrade, Some((ClientMode::Peer, Some(ConnVersion::V1)))), (ClientMode::Peer, Some(ConnVersion::V1)));
        let bogus = headers(&[("X-Brew-Version", "99")]);
        assert_eq!(upgrade_mode_version(&bogus, Some((ClientMode::Peer, Some(ConnVersion::V1)))), (ClientMode::Peer, Some(ConnVersion::V1)));
    }

    #[test]
    fn negotiate_federation_only_between_loop_safe_peers() {
        let offer = headers(&[("X-Brew-Federation", "1"), ("X-Brew-Server-Id", "00a1b2c3d4e5f607")]);
        assert_eq!(negotiate_federation(ClientMode::Peer, &offer, true, 7), Ok(Some(0x00a1_b2c3_d4e5_f607)));
        // Not loop-safe here, not a peer, or no offer: a plain link.
        assert_eq!(negotiate_federation(ClientMode::Peer, &offer, false, 7), Ok(None));
        assert_eq!(negotiate_federation(ClientMode::Basestation, &offer, true, 7), Ok(None));
        assert_eq!(negotiate_federation(ClientMode::Terminal, &offer, true, 7), Ok(None));
        assert_eq!(negotiate_federation(ClientMode::Peer, &headers(&[]), true, 7), Ok(None));
    }

    #[test]
    fn negotiate_federation_needs_a_valid_offer() {
        let id = ("X-Brew-Server-Id", "00a1b2c3d4e5f607");
        for bad in [
            headers(&[("X-Brew-Federation", "0"), id]),
            headers(&[("X-Brew-Federation", "yes"), id]),
            headers(&[id]),
            headers(&[("X-Brew-Federation", "1")]),
            headers(&[("X-Brew-Federation", "1"), ("X-Brew-Server-Id", "a1b2c3d4e5f607")]),
            headers(&[("X-Brew-Federation", "1"), ("X-Brew-Server-Id", "00a1b2c3d4e5f60z")]),
        ] {
            assert_eq!(negotiate_federation(ClientMode::Peer, &bad, true, 7), Ok(None), "{bad:?}");
        }
        // A later version is still version 1 to us.
        let newer = headers(&[("X-Brew-Federation", "2"), id]);
        assert_eq!(negotiate_federation(ClientMode::Peer, &newer, true, 7), Ok(Some(0x00a1_b2c3_d4e5_f607)));
    }

    #[test]
    fn negotiate_federation_refuses_our_own_id() {
        let offer = headers(&[("X-Brew-Federation", "1"), ("X-Brew-Server-Id", "00a1b2c3d4e5f607")]);
        assert_eq!(negotiate_federation(ClientMode::Peer, &offer, true, 0x00a1_b2c3_d4e5_f607), Err(()));
    }

    #[tokio::test]
    async fn negotiate_federation_on_a_real_upgrade() {
        use super::{brew_discovery, get, AppState, Arc, SocketAddr};
        use std::time::Duration;
        use tokio_tungstenite::tungstenite::client::IntoClientRequest;

        let mut cfg = crate::config::Config::default();
        cfg.storage.enabled = false;
        cfg.sms_center.enabled = false;
        cfg.federation.loop_safe = true;
        let state = Arc::new(AppState::new(cfg, "test.toml".into()).0);
        let own_id = state.inner.read().await.fed.self_id;
        let app = axum::Router::new().route("/brew", get(brew_discovery)).with_state(state.clone());
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            axum::serve(listener, app.into_make_service_with_connect_info::<SocketAddr>()).await
        });
        let upgrade = |pairs: &[(&'static str, String)]| {
            let mut request = format!("ws://{addr}/brew").into_client_request().unwrap();
            request.headers_mut().insert("X-Brew-Mode", "Peer".parse().unwrap());
            for (k, v) in pairs { request.headers_mut().insert(*k, v.parse().unwrap()); }
            tokio_tungstenite::connect_async(request)
        };

        let (_link, resp) = upgrade(&[("X-Brew-Federation", "1".into()), ("X-Brew-Server-Id", "00000000000000aa".into())]).await.unwrap();
        assert_eq!(resp.headers()["X-Brew-Federation"], "1");
        assert_eq!(resp.headers()["X-Brew-Server-Id"], crate::fedroute::format_server_id(own_id).as_str());
        let (_legacy, resp) = upgrade(&[]).await.unwrap();
        assert!(!resp.headers().contains_key("X-Brew-Federation"), "an older peer is not answered with it");
        let deadline = tokio::time::Instant::now() + Duration::from_secs(2);
        while state.inner.read().await.clients.len() < 2 && tokio::time::Instant::now() < deadline {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        let neighbours: Vec<u64> = state.inner.read().await.fed.links.values().copied().collect();
        assert_eq!(neighbours, vec![0xaa], "only the negotiated link is loop-safe");

        let ours = crate::fedroute::format_server_id(own_id);
        let err = upgrade(&[("X-Brew-Federation", "1".into()), ("X-Brew-Server-Id", ours)]).await.unwrap_err();
        assert!(err.to_string().contains("409"), "{err}");
    }

    #[tokio::test]
    async fn basestation_upgrade_offers_the_brew_extensions() {
        use super::{brew_discovery, get, AppState, SocketAddr};
        use tokio_tungstenite::tungstenite::client::IntoClientRequest;

        let state = AppState::for_test();
        let app = axum::Router::new().route("/brew", get(brew_discovery)).with_state(state);
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            axum::serve(listener, app.into_make_service_with_connect_info::<SocketAddr>()).await
        });
        let upgrade = |mode: Option<&'static str>| {
            let mut request = format!("ws://{addr}/brew").into_client_request().unwrap();
            if let Some(mode) = mode { request.headers_mut().insert("X-Brew-Mode", mode.parse().unwrap()); }
            tokio_tungstenite::connect_async(request)
        };

        // FlowStation upgrades without any X-Brew header: a Basestation.
        let (_bs, resp) = upgrade(None).await.unwrap();
        assert_eq!(resp.headers()["X-Brew-Extensions"], "bts-info, handover-v1, ms-cell, ms-moved, ms-reselection, call-restore, call-handoff, cell-directory, group-access, issi-check, group-sds, rssi-dbm, sds-time, emergency-end, status-msg, ms-disable, server-notice, group-release, link-announce");
        // Nothing is announced until the admin switches it on.
        assert!(!resp.headers().contains_key("X-Brew-Telemetry") && !resp.headers().contains_key("X-Brew-Control"));
        let (_peer, resp) = upgrade(Some("Peer")).await.unwrap();
        assert!(!resp.headers().contains_key("X-Brew-Extensions"));
        // A Terminal (an app) gets `group-access` and `emergency-clear`; a
        // Basestation never gets `emergency-clear`.
        let (_terminal, resp) = upgrade(Some("Terminal")).await.unwrap();
        assert_eq!(resp.headers()["X-Brew-Extensions"], "group-access, emergency-clear, status-msg");
    }

    /// `link-announce`: the answer to a Basestation's Brew login carries the
    /// telemetry and control addresses; a terminal and a server link get none.
    #[tokio::test]
    async fn basestation_upgrade_carries_the_link_addresses() {
        use super::{brew_discovery, get, AppState, SocketAddr};
        use std::sync::Arc;
        use tokio_tungstenite::tungstenite::client::IntoClientRequest;
        let mut c = crate::config::Config::default();
        c.storage.enabled = false;
        c.sms_center.enabled = false;
        c.telemetry.enabled = true;
        c.control.enabled = true;
        // Control asks for a login; this server has no [auth], so the Brew login has no name.
        c.control.users.insert("1000001".into(), "pw".into());
        c.link_announce.telemetry = crate::link_announce::LinkConfig { enabled: true, host: "brew.example.org".into(), port: 0 };
        c.link_announce.control = crate::link_announce::LinkConfig { enabled: true, host: "brew.example.org".into(), port: 8443 };
        let state = Arc::new(AppState::new(c, "test.toml".into()).0);
        let app = axum::Router::new().route("/brew", get(brew_discovery)).with_state(state.clone());
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            axum::serve(listener, app.into_make_service_with_connect_info::<SocketAddr>()).await
        });
        let upgrade = |mode: Option<&'static str>| {
            let mut request = format!("ws://{addr}/brew").into_client_request().unwrap();
            if let Some(mode) = mode { request.headers_mut().insert("X-Brew-Mode", mode.parse().unwrap()); }
            tokio_tungstenite::connect_async(request)
        };
        let (_bs, resp) = upgrade(None).await.unwrap();
        assert_eq!(resp.headers()["X-Brew-Telemetry"], "wss://brew.example.org:9001/", "the telemetry listener asks for no login");
        assert_eq!(resp.headers()["X-Brew-Control"], "denied", "control needs a login this station does not have");
        for mode in ["Terminal", "Peer"] {
            let (_c, resp) = upgrade(Some(mode)).await.unwrap();
            assert!(!resp.headers().contains_key("X-Brew-Telemetry") && !resp.headers().contains_key("X-Brew-Control"), "{mode}");
        }
        // Switched off on the dashboard: the next login gets no header.
        state.link_announce.write().unwrap().telemetry.enabled = false;
        let (_bs, resp) = upgrade(None).await.unwrap();
        assert!(!resp.headers().contains_key("X-Brew-Telemetry"));
        assert_eq!(resp.headers()["X-Brew-Control"], "denied");
    }

    #[test]
    fn dispatch_console_is_recognised_by_its_user_agent() {
        assert!(super::is_dispatch_console("TetraDispatch/1.0.0"));
        assert!(!super::is_dispatch_console("brew-server/1.16.0") && !super::is_dispatch_console("FlowStation/0.5"));
    }

    #[test]
    fn accepts_1_to_7_digits() {
        assert!(is_valid_brew_username("1"));
        assert!(is_valid_brew_username("1234567"));
        assert!(is_valid_brew_username("90"));
    }

    #[test]
    fn rejects_more_than_7_digits() {
        assert!(!is_valid_brew_username("12345678"));   // 8 digits
        assert!(!is_valid_brew_username("100000001"));  // old 9-digit example
    }

    #[test]
    fn rejects_empty_and_non_digits() {
        assert!(!is_valid_brew_username(""));
        assert!(!is_valid_brew_username("12a4567"));
        assert!(!is_valid_brew_username("bs1"));
        assert!(!is_valid_brew_username(" 123456"));
        assert!(!is_valid_brew_username("123-456"));
    }

    #[tokio::test]
    async fn silent_connections_are_dropped_but_answering_ones_stay() {
        use super::{brew_discovery, get, AppState, Arc, SocketAddr};
        use futures_util::StreamExt;
        use std::time::Duration;
        use tokio_tungstenite::tungstenite::client::IntoClientRequest;

        let mut cfg = crate::config::Config::default();
        cfg.storage.enabled = false;
        cfg.sms_center.enabled = false;
        cfg.federation.keepalive_interval_seconds = 1;
        cfg.federation.keepalive_timeout_seconds = 2;
        let state = Arc::new(AppState::new(cfg, "test.toml".into()).0);
        let app = axum::Router::new().route("/brew", get(brew_discovery)).with_state(state.clone());
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            axum::serve(listener, app.into_make_service_with_connect_info::<SocketAddr>()).await
        });

        // The peer and the first Basestation are never read from, so neither
        // answers a ping. The second Basestation is read, and the client stack
        // answers pings on its own.
        let mut peer_request = format!("ws://{addr}/brew").into_client_request().unwrap();
        peer_request.headers_mut().insert("X-Brew-Mode", "Peer".parse().unwrap());
        let (_peer, _) = tokio_tungstenite::connect_async(peer_request).await.unwrap();
        let (_silent, _) = tokio_tungstenite::connect_async(format!("ws://{addr}/brew")).await.unwrap();
        let (mut answering, _) = tokio_tungstenite::connect_async(format!("ws://{addr}/brew")).await.unwrap();
        tokio::spawn(async move { while answering.next().await.is_some() {} });

        let modes = || async {
            state.inner.read().await.clients.values().map(|c| c.mode).collect::<Vec<_>>()
        };
        let wait_for = |n: usize, within: Duration| async move {
            let deadline = tokio::time::Instant::now() + within;
            while modes().await.len() != n && tokio::time::Instant::now() < deadline {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        };
        wait_for(3, Duration::from_secs(2)).await;
        assert_eq!(modes().await.len(), 3, "all connections registered");
        wait_for(1, Duration::from_secs(6)).await;
        // Margin: had the answering one been timed out too, it would go now.
        tokio::time::sleep(Duration::from_millis(1500)).await;
        assert_eq!(modes().await, vec![ClientMode::Basestation]);
    }

    #[tokio::test]
    async fn without_auth_the_upgrade_takes_what_discovery_announced() {
        use super::{brew_discovery, get, AppState, SocketAddr};
        use std::time::Duration;
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        use tokio_tungstenite::tungstenite::client::IntoClientRequest;

        let state = AppState::for_test();
        let app = axum::Router::new().route("/brew", get(brew_discovery)).with_state(state.clone());
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            axum::serve(listener, app.into_make_service_with_connect_info::<SocketAddr>()).await
        });
        let discover = |announce: &'static str| async move {
            let mut http = tokio::net::TcpStream::connect(addr).await.unwrap();
            http.write_all(format!("GET /brew HTTP/1.1\r\nHost: x\r\n{announce}Connection: close\r\n\r\n").as_bytes()).await.unwrap();
            let mut response = Vec::new();
            http.read_to_end(&mut response).await.unwrap();
            assert!(response.starts_with(b"HTTP/1.1 200"));
        };
        // A bare upgrade, with the given User-Agent: the mode and version it
        // was registered with (and whether the version was announced), once
        // it has gone again.
        let connect = |agent: Option<&'static str>| {
            let state = state.clone();
            async move {
                let mut request = format!("ws://{addr}/brew").into_client_request().unwrap();
                if let Some(agent) = agent { request.headers_mut().insert("User-Agent", agent.parse().unwrap()); }
                let (ws, _) = tokio_tungstenite::connect_async(request).await.unwrap();
                let deadline = tokio::time::Instant::now() + Duration::from_secs(2);
                let registered = loop {
                    let clients: Vec<_> = state.inner.read().await.clients.values().map(|c| (c.mode, c.version, c.version_announced)).collect();
                    if !clients.is_empty() || tokio::time::Instant::now() >= deadline { break clients; }
                    tokio::time::sleep(Duration::from_millis(20)).await;
                };
                // The software it named itself with is kept for the dashboard...
                let agents: Vec<String> = state.inner.read().await.client_agents.values().cloned().collect();
                assert_eq!(agents, agent.map(|a| vec![a.to_string()]).unwrap_or_default());
                drop(ws);
                tokio::time::timeout(Duration::from_secs(5), async {
                    while !state.inner.read().await.clients.is_empty() { tokio::time::sleep(Duration::from_millis(20)).await; }
                }).await.expect("closed connection cleaned up");
                // ...and goes with the connection.
                assert!(state.inner.read().await.client_agents.is_empty());
                registered
            }
        };
        let defaults = vec![(ClientMode::Basestation, ConnVersion::V0, false)];

        // FlowStation: mode and version on the discovery GET, a bare upgrade
        // with the same User-Agent.
        discover("User-Agent: FlowStation/1\r\nX-Brew-Mode: Terminal\r\nX-Brew-Version: 1\r\n").await;
        // Another client behind the same address does not take it...
        assert_eq!(connect(Some("BlueStation/1")).await, defaults);
        assert_eq!(connect(None).await, defaults);
        // ...the one that announced it does, once.
        assert_eq!(connect(Some("FlowStation/1")).await, vec![(ClientMode::Terminal, ConnVersion::V1, true)]);
        assert_eq!(connect(Some("FlowStation/1")).await, defaults);

        // Nothing is kept for a client that does not name itself...
        discover("X-Brew-Mode: Terminal\r\nX-Brew-Version: 1\r\n").await;
        assert_eq!(connect(None).await, defaults);
        // ...nor for a peer, which announces Peer on its own upgrade.
        discover("User-Agent: brew-server/1\r\nX-Brew-Mode: Peer\r\nX-Brew-Version: 1\r\n").await;
        assert_eq!(connect(Some("brew-server/1")).await, defaults);
    }

    /// A Brew listener for `state` on a free port, with the session route.
    async fn listen(state: std::sync::Arc<super::AppState>) -> std::net::SocketAddr {
        use super::{brew_discovery, brew_session_endpoint, get, SocketAddr};
        let app = axum::Router::new()
            .route("/brew", get(brew_discovery))
            .route("/brew/session/{token}", get(brew_session_endpoint))
            .with_state(state);
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move { axum::serve(listener, app.into_make_service_with_connect_info::<SocketAddr>()).await });
        addr
    }

    /// Status line and body of a plain GET with this User-Agent.
    async fn http_get(addr: std::net::SocketAddr, path: &str, agent: &str) -> (String, String) {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let mut http = tokio::net::TcpStream::connect(addr).await.unwrap();
        http.write_all(format!("GET {path} HTTP/1.1\r\nHost: x\r\nUser-Agent: {agent}\r\nX-Brew-Mode: Terminal\r\nConnection: close\r\n\r\n").as_bytes()).await.unwrap();
        let mut response = Vec::new();
        http.read_to_end(&mut response).await.unwrap();
        let text = String::from_utf8_lossy(&response).to_string();
        let status = text.lines().next().unwrap_or_default().to_string();
        let body = text.split("\r\n\r\n").nth(1).unwrap_or_default().to_string();
        (status, body)
    }

    async fn ws(addr: std::net::SocketAddr, path: &str, agent: &str) -> Result<tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>, tokio_tungstenite::tungstenite::Error> {
        use tokio_tungstenite::tungstenite::client::IntoClientRequest;
        let mut request = format!("ws://{addr}{path}").into_client_request().unwrap();
        request.headers_mut().insert("User-Agent", agent.parse().unwrap());
        request.headers_mut().insert("X-Brew-Mode", "Terminal".parse().unwrap());
        tokio_tungstenite::connect_async(request).await.map(|(ws, _)| ws)
    }

    async fn eventually(what: &str, check: impl Fn() -> std::pin::Pin<Box<dyn std::future::Future<Output = bool> + Send>>) {
        let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(3);
        while !check().await {
            assert!(tokio::time::Instant::now() < deadline, "timed out waiting: {what}");
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
    }

    /// Whether the server closed this connection (within a few seconds).
    async fn closed_by_server<S: futures_util::Stream<Item = Result<tokio_tungstenite::tungstenite::Message, tokio_tungstenite::tungstenite::Error>> + Unpin>(ws: &mut S) -> bool {
        use futures_util::StreamExt;
        let wait = tokio::time::timeout(std::time::Duration::from_secs(3), async {
            loop {
                match ws.next().await {
                    None | Some(Err(_)) | Some(Ok(tokio_tungstenite::tungstenite::Message::Close(_))) => return,
                    Some(Ok(_)) => {}
                }
            }
        });
        wait.await.is_ok()
    }

    #[tokio::test]
    async fn a_blocked_app_is_closed_held_in_the_honeypot_and_let_back_in() {
        use futures_util::SinkExt;
        let state = super::AppState::for_test();
        let addr = listen(state.clone()).await;
        let clients = || { let s = state.clone(); Box::pin(async move { s.inner.read().await.clients.len() }) };

        // Connected while it is still allowed, with a radio registered.
        let mut before = ws(addr, "/brew", "TetraTerminal/1.4.2").await.unwrap();
        let _other = ws(addr, "/brew", "TetraDispatch/1.0.0").await.unwrap();
        eventually("both attached", || { let c = clients(); Box::pin(async move { c.await == 2 }) }).await;
        before.send(tokio_tungstenite::tungstenite::Message::Binary(crate::protocol::build_subscriber_message(crate::protocol::SUB_REGISTER, 2320972, &[]).into())).await.unwrap();
        eventually("registered", || { let s = state.clone(); Box::pin(async move { s.inner.read().await.subscribers.contains_key(&2320972) }) }).await;

        // Blocked: closed at once, the other app stays.
        state.app_block.set("TetraTerminal", true).unwrap();
        assert!(closed_by_server(&mut before).await, "the blocked app's connection was closed");
        eventually("only the other app left", || { let c = clients(); Box::pin(async move { c.await == 1 }) }).await;
        // Kept for the card with the radio it had registered; a drop is not counted as an attempt.
        let a = &state.app_block.attempts()[0];
        assert_eq!((a.outcome, a.agent.as_str(), a.issis.clone(), a.login.clone()), ("dropped", "TetraTerminal/1.4.2", vec![2320972], None));
        assert_eq!(state.app_block.refused("TetraTerminal").count, 0);
        assert_eq!(state.inner.read().await.client_agents.values().cloned().collect::<Vec<_>>(), vec!["TetraDispatch/1.0.0"]);

        // Any version comes back to an ordinary answer...
        let (status, body) = http_get(addr, "/brew", "TetraTerminal/2.0 (Android 14)").await;
        assert!(status.starts_with("HTTP/1.1 200"), "{status}");
        assert_eq!(body, "/brew");
        // ...and its upgrade is accepted, but it is never attached.
        let mut trapped = ws(addr, "/brew", "TetraTerminal/2.0 (Android 14)").await.expect("the honeypot accepts the upgrade");
        trapped.send(tokio_tungstenite::tungstenite::Message::Binary(vec![0u8; 16].into())).await.unwrap();
        eventually("held in the honeypot", || { let s = state.clone(); Box::pin(async move { s.app_block.trapped().len() == 1 }) }).await;
        tokio::time::sleep(std::time::Duration::from_millis(200)).await;
        assert_eq!(clients().await, 1, "a honeypot connection is never a client");
        let t = &state.app_block.trapped()[0];
        assert_eq!((t.name.as_str(), t.agent.as_str()), ("TetraTerminal", "TetraTerminal/2.0 (Android 14)"));
        // The discovery GET in front of it is not counted, the upgrade is.
        assert_eq!(state.app_block.refused("TetraTerminal").count, 1);

        // Unblocked: the honeypot lets it go, and it comes back in properly.
        state.app_block.set("TetraTerminal", false).unwrap();
        assert!(closed_by_server(&mut trapped).await, "the honeypot connection was closed");
        eventually("honeypot empty", || { let s = state.clone(); Box::pin(async move { s.app_block.trapped().is_empty() }) }).await;
        let _back = ws(addr, "/brew", "TetraTerminal/2.0").await.unwrap();
        eventually("attached again", || { let c = clients(); Box::pin(async move { c.await == 2 }) }).await;
    }

    #[tokio::test]
    async fn without_the_honeypot_a_blocked_app_gets_403() {
        let state = super::AppState::for_test();
        let addr = listen(state.clone()).await;
        state.app_block.set("TetraTerminal/1.0", true).unwrap();
        state.app_block.set_honeypot(false);

        let (status, _) = http_get(addr, "/brew", "tetraterminal/3.1").await;
        assert!(status.starts_with("HTTP/1.1 403"), "{status}");
        match ws(addr, "/brew", "TetraTerminal/3.1").await {
            Err(tokio_tungstenite::tungstenite::Error::Http(r)) => assert_eq!(r.status(), 403),
            other => panic!("expected 403, got {:?}", other.map(|_| ())),
        }
        assert_eq!(state.app_block.refused("TetraTerminal").count, 2);
        assert!(state.app_block.trapped().is_empty());
        assert!(state.inner.read().await.clients.is_empty());
        // Another app is not affected.
        let (status, _) = http_get(addr, "/brew", "TetraTerminalPro/1.0").await;
        assert!(status.starts_with("HTTP/1.1 200"), "{status}");
    }

    /// Status line, the WWW-Authenticate value and body of a GET with this
    /// User-Agent and, when given, this Authorization.
    async fn http_get_auth(addr: std::net::SocketAddr, path: &str, agent: &str, authorization: Option<&str>) -> (String, String, String) {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let mut http = tokio::net::TcpStream::connect(addr).await.unwrap();
        let auth = authorization.map(|a| format!("Authorization: {a}\r\n")).unwrap_or_default();
        http.write_all(format!("GET {path} HTTP/1.1\r\nHost: x\r\nUser-Agent: {agent}\r\nX-Brew-Mode: Terminal\r\n{auth}Connection: close\r\n\r\n").as_bytes()).await.unwrap();
        let mut response = Vec::new();
        http.read_to_end(&mut response).await.unwrap();
        let text = String::from_utf8_lossy(&response).to_string();
        let status = text.lines().next().unwrap_or_default().to_string();
        let challenge = text.lines().find_map(|l| l.strip_prefix("www-authenticate: ").or_else(|| l.strip_prefix("WWW-Authenticate: "))).unwrap_or_default().to_string();
        let body = text.split("\r\n\r\n").nth(1).unwrap_or_default().to_string();
        (status, challenge, body)
    }

    /// Discovery as a Brew client with a login does it: asked, then answered.
    async fn discover_with_login(addr: std::net::SocketAddr, agent: &str, user: &str, password: &str) -> (String, String) {
        let (status, challenge, _) = http_get_auth(addr, "/brew", agent, None).await;
        assert!(status.starts_with("HTTP/1.1 401"), "asked for a login first: {status}");
        let challenge = crate::sip::auth::parse_params(&challenge);
        let authz = crate::sip::auth::build_authorization(&challenge, user, password, "GET", "/brew", "0a4f113b", 1);
        let (status, _, body) = http_get_auth(addr, "/brew", agent, Some(&authz)).await;
        (status, body)
    }

    #[tokio::test]
    async fn with_a_login_required_the_honeypot_takes_any_login_and_keeps_it() {
        use futures_util::SinkExt;
        let state = super::AppState::for_test();
        state.brew_auth.store(true, std::sync::atomic::Ordering::SeqCst);
        state.logins.brew.write().unwrap().insert("2320972".into(), "right".into());
        let addr = listen(state.clone()).await;
        state.app_block.set("TetraTerminal", true).unwrap();

        // An allowed app is asked for its login as before.
        let (status, _) = http_get(addr, "/brew", "TetraDispatch/1.0.0").await;
        assert!(status.starts_with("HTTP/1.1 401"), "{status}");
        // The blocked one is asked too, and a wrong password gets it a session path all the same.
        let (status, path) = discover_with_login(addr, "TetraTerminal/1.4.2", "2320972", "wrong").await;
        assert!(status.starts_with("HTTP/1.1 200"), "{status}");
        assert!(path.starts_with("/brew/session/") && path.len() > 20, "{path}");
        let mut trapped = ws(addr, &path, "TetraTerminal/1.4.2").await.expect("accepted into the honeypot");
        eventually("held in the honeypot", || { let s = state.clone(); Box::pin(async move { s.app_block.trapped().len() == 1 }) }).await;
        assert!(state.inner.read().await.clients.is_empty());
        // What it registers is noted, and goes nowhere.
        trapped.send(tokio_tungstenite::tungstenite::Message::Binary(crate::protocol::build_subscriber_message(crate::protocol::SUB_REGISTER, 2320972, &[]).into())).await.unwrap();
        trapped.send(tokio_tungstenite::tungstenite::Message::Binary(crate::protocol::build_subscriber_message(crate::protocol::SUB_AFFILIATE, 2320972, &[2321]).into())).await.unwrap();
        eventually("its ISSI noted", || { let s = state.clone(); Box::pin(async move { s.app_block.trapped().first().is_some_and(|t| t.issis == vec![2320972]) }) }).await;
        assert!(state.inner.read().await.subscribers.is_empty(), "never registered for real");
        let a = &state.app_block.attempts()[0];
        assert_eq!((a.outcome, a.issis.clone()), ("honeypot", vec![2320972]));
        assert_eq!(a.login, Some(crate::app_block::Login { name: "2320972".into(), state: "wrong password" }));
        // The same made-up path is no way in for anyone else.
        match ws(addr, &path, "TetraDispatch/1.0.0").await {
            Err(tokio_tungstenite::tungstenite::Error::Http(r)) => assert_eq!(r.status(), 401),
            other => panic!("expected 401, got {:?}", other.map(|_| ())),
        }

        // Switching the honeypot off lets the held connection go; it then gets
        // 403 once it has given its login, which is kept too.
        state.app_block.set_honeypot(false);
        eventually("honeypot empty", || { let s = state.clone(); Box::pin(async move { s.app_block.trapped().is_empty() }) }).await;
        let (status, _) = discover_with_login(addr, "TetraTerminal/1.4.2", "2320972", "right").await;
        assert!(status.starts_with("HTTP/1.1 403"), "{status}");
        let (status, _) = discover_with_login(addr, "TetraTerminal/1.4.2", "7777777", "any").await;
        assert!(status.starts_with("HTTP/1.1 403"), "{status}");
        let a = state.app_block.attempts();
        assert_eq!((a[0].outcome, a[0].login.clone()), ("refused", Some(crate::app_block::Login { name: "7777777".into(), state: "unknown login" })));
        assert_eq!((a[1].outcome, a[1].login.clone()), ("refused", Some(crate::app_block::Login { name: "2320972".into(), state: "ok" })));
        assert_eq!(state.app_block.refused("TetraTerminal").count, 3);
    }

    #[tokio::test]
    async fn discovery_upgrade_uses_x_real_ip_from_configured_proxy() {
        use super::{brew_discovery, get, AppState, SocketAddr};
        use std::time::Duration;
        use tokio_tungstenite::tungstenite::client::IntoClientRequest;

        let mut state = AppState::for_test();
        std::sync::Arc::get_mut(&mut state).unwrap().config.proxy.trusted_ips =
            vec!["127.0.0.1".parse().unwrap()];
        assert!(!state.brew_auth_enabled());
        let app = axum::Router::new().route("/brew", get(brew_discovery)).with_state(state.clone());
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            axum::serve(listener, app.into_make_service_with_connect_info::<SocketAddr>()).await
        });

        let open = |xri: &'static str| {
            let mut request = format!("ws://{addr}/brew").into_client_request().unwrap();
            request.headers_mut().insert("X-Brew-Mode", "Terminal".parse().unwrap());
            request.headers_mut().insert("X-Real-IP", xri.parse().unwrap());
            tokio_tungstenite::connect_async(request)
        };
        let (_ws1, _) = open("198.51.100.44").await.unwrap();
        let (_ws2, _) = open("1.2.3.4:5678").await.unwrap();

        let deadline = tokio::time::Instant::now() + Duration::from_secs(2);
        while state.inner.read().await.clients.len() < 2 && tokio::time::Instant::now() < deadline {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        let inner = state.inner.read().await;
        let clients: Vec<_> = inner.clients.values().collect();
        assert_eq!(clients.len(), 2);
        let addresses: Vec<_> = clients.iter().map(|c| (c.remote_addr, c.client_ip)).collect();
        assert!(addresses.iter().any(|(_, ip)| *ip == Some("198.51.100.44".parse().unwrap())), "{addresses:?}");
        assert!(addresses.iter().all(|(peer, _)| peer.unwrap().ip().is_loopback()), "{addresses:?}");
        assert!(clients.iter().any(|c| c.display_remote_addr().as_deref() == Some("198.51.100.44")));
    }

}
