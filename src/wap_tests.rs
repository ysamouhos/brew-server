use super::*;
use crate::config::BtsLocationConfig;
use crate::state::{Client, Subscriber};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

const ME: u32 = 2320972;
const FRIEND: u32 = 2320973;

/// Two stations; ME and FRIEND on the first, both with a position.
async fn network() -> Arc<AppState> { network_at("test.toml".into()).await }

async fn network_at(file: std::path::PathBuf) -> Arc<AppState> {
    let mut c = crate::config::Config::default();
    c.storage.enabled = false;
    c.sms_center.enabled = false;
    c.auth.enabled = true;
    c.auth.users.insert("100001".into(), "secret".into());
    c.auth.users.insert("100002".into(), "other".into());
    c.bts_locations.insert("100001".into(), BtsLocationConfig { name: "Kahlenberg <A>".into(), lat: 48.2767, lon: 16.3336, icon: None });
    c.bts_locations.insert("100002".into(), BtsLocationConfig { name: "Bisamberg".into(), lat: 48.3300, lon: 16.3800, icon: None });
    c.issi_names.insert(FRIEND.to_string(), "OE1TST".into());
    let state = Arc::new(AppState::new(c, file).0);
    let id = uuid::Uuid::new_v4();
    {
        let mut inner = state.inner.write().await;
        let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
        std::mem::forget(rx);
        inner.clients.insert(id, Client { tx, mode: ClientMode::Basestation, version: Default::default(), version_announced: true, remote_addr: None, connected_at_ms: 0, username: Some("100001".into()) });
        for (issi, g) in [(ME, 1), (FRIEND, 91)] {
            inner.subscribers.insert(issi, Subscriber { client_id: id, groups: [g].into(), mode: ClientMode::Basestation, route: Default::default() });
        }
    }
    let now = crate::telemetry::now_ms();
    let mut t = state.telemetry.write().await;
    t.record_sds_position(ME, 48.2082, 16.3738, now - 60_000, String::new());
    t.record_sds_position(FRIEND, 48.2082, 16.5000, now - 7 * 60_000, String::new());
    drop(t);
    state
}

fn cfg() -> WapConfig { WapConfig { language: Language::De, ..Default::default() } }
fn me() -> Asker { Asker { issis: vec![ME], ..Default::default() } }

async fn get(state: &Arc<AppState>, cfg: &WapConfig, path: &str, who: &Asker) -> (u16, String) {
    let r = render(state, cfg, "/brew/wap", path, who).await;
    let s = r.status().as_u16();
    (s, String::from_utf8(axum::body::to_bytes(r.into_body(), 1 << 20).await.unwrap().to_vec()).unwrap())
}

#[tokio::test]
async fn positions_stay_closed_until_the_radio_is_on_the_list() {
    let state = network().await;
    let mut c = cfg();
    let (_, menu) = get(&state, &c, "", &me()).await;
    assert!(menu.contains("/brew/wap/stations") && menu.contains("/brew/wap/radios") && !menu.contains("/brew/wap/positions"), "{menu}");
    assert_eq!(get(&state, &c, "positions", &me()).await.0, 403);
    let (s, one) = get(&state, &c, &format!("positions/{FRIEND}"), &me()).await;
    assert!(s == 403 && !one.contains("48."), "{one}");
    assert!(!get(&state, &c, &format!("radios/{FRIEND}"), &me()).await.1.contains("positions"), "no link to it either");

    c.items[2].issis = vec![ME];
    assert!(get(&state, &c, "", &me()).await.1.contains("/brew/wap/positions"));
    let (s, list) = get(&state, &c, "positions", &me()).await;
    assert_eq!(s, 200);
    assert!(list.contains("OE1TST</a> 7 min, 9,4 km O<br>"), "{list}");
    let (_, one) = get(&state, &c, &format!("positions/{FRIEND}"), &me()).await;
    let at = positions(&state).await.iter().find(|f| f.issi == FRIEND).unwrap().at_ms;
    assert!(one.contains(&format!("OE1TST 2320973<br>{}<br>", DE.time(&c, at))) && one.contains(" UTC<br>Alter: 7 min<br>JN88ge<br>48.20820<br>16.50000<br>Von dir: 9,4 km O<br><a href=\"/brew/wap/positions/2320973/map\">Karte</a><br><a href=\"/brew/wap/positions\">Zurück</a><br><a href=\"/brew/wap\">Menü</a>"), "{one}");
    assert!(get(&state, &c, &format!("radios/{FRIEND}"), &me()).await.1.contains("/brew/wap/positions/2320973"));
    // Another radio and an unknown one stay out.
    assert_eq!(get(&state, &c, "positions", &Asker { issis: vec![FRIEND], ..Default::default() }).await.0, 403);
    assert_eq!(get(&state, &c, "positions", &Asker::default()).await.0, 403);
    c.items[2].hidden = true;
    assert_eq!(get(&state, &c, "positions", &me()).await.0, 404);
}

#[tokio::test]
async fn stations_and_radios_are_listed_with_their_details() {
    let state = network().await;
    let (_, list) = get(&state, &cfg(), "stations", &me()).await;
    assert!(list.contains("<a href=\"/brew/wap/stations/100001\">Kahlenberg &lt;A&gt;</a><br>"), "{list}");
    assert!(list.contains("Bisamberg</a> offline<br>"), "{list}");
    let (_, one) = get(&state, &cfg(), "stations/100001", &me()).await;
    assert!(one.contains("Funkgeräte: 2<br>") && one.contains("Von dir: 8,2 km N<br>"), "{one}");
    let (_, r) = get(&state, &cfg(), &format!("radios/{FRIEND}"), &me()).await;
    assert!(r.contains("OE1TST 2320973<br>Station: Kahlenberg &lt;A&gt;<br>Gruppen: 91<br>"), "{r}");
    for gone in ["stations/7", "radios/7", "nothing", "stations/100001/x"] { assert_eq!(get(&state, &cfg(), gone, &me()).await.0, 404, "{gone}"); }
}

/// The address behind the link `name`, below the menu and without its stamp.
fn link(html: &str, name: &str) -> String {
    let at = html.find(&format!("\">{name}</a>")).unwrap_or_else(|| panic!("no {name} in {html}"));
    let (path, stamp) = html[..at].rsplit("<a href=\"/brew/wap").next().unwrap().split_once('?').unwrap();
    assert!(!stamp.is_empty());
    path.trim_matches('/').to_owned()
}

fn with_networks(state: &AppState) -> WapConfig {
    let net = |name: &str| crate::config::NetworkConfig { name: name.into(), enabled: true, remote_host: "127.0.0.1:9".into(), username: "1".into(), password: "pw".into(), ..Default::default() };
    *state.networks.write().unwrap() = crate::config::MultiNetworkConfig { networks: vec![net("Tetra <Pack>"), net("Beta")], ..Default::default() };
    let mut c = cfg();
    c.items.push(WapItem { id: "net".into(), title: "Netze".into(), kind: Kind::Networks, for_all: false, issis: vec![ME], hidden: false, html: String::new(), url: String::new() });
    c.validate().unwrap();
    c
}

#[tokio::test]
async fn a_listed_radio_switches_a_network_after_a_question() {
    let file = std::env::temp_dir().join(format!("wap-net-{}.toml", uuid::Uuid::new_v4()));
    let state = network_at(file.clone()).await;
    let c = with_networks(&state);
    let on = |i: usize| state.networks.read().unwrap().networks[i].enabled;

    let (_, menu) = get(&state, &c, "", &me()).await;
    let (_, list) = get(&state, &c, &link(&menu, "Netze"), &me()).await;
    assert!(list.contains(">Zurück</a>") && !list.contains("Menü") && !list.contains("Alle Netze"), "{list}");
    let one = link(&list, "Tetra &lt;Pack&gt;");
    let (_, page) = get(&state, &c, &one, &me()).await;
    assert!(page.contains("Status: an, nicht verbunden<br>"), "{page}");
    let (_, ask) = get(&state, &c, &link(&page, "Aus"), &me()).await;
    assert!(ask.contains("Tetra &lt;Pack&gt;</b><br>Ausschalten?<br>") && on(0), "the question alone switches nothing: {ask}");
    assert_eq!(link(&ask, "Nein"), one);
    let yes = link(&ask, "Ja");

    // Somebody else cannot answer it, and it stays open for the radio that was asked.
    let mut both = c.clone();
    both.items[3].issis.push(FRIEND);
    assert!(get(&state, &both, &yes, &Asker { issis: vec![FRIEND], ..Default::default() }).await.1.contains("gilt nicht mehr") && on(0));
    let (_, done) = get(&state, &c, &yes, &me()).await;
    assert!(done.contains("ist jetzt aus<br>"), "{done}");
    assert_eq!((on(0), on(1)), (false, true), "only this network");
    assert_eq!(state.networks.read().unwrap().networks[0].password, "pw", "its settings stay");
    assert!(!crate::config::Config::parse(&std::fs::read_to_string(&file).unwrap()).unwrap().multi_network.networks[0].enabled, "written to the config file");
    assert!(get(&state, &c, &link(&done, "Status"), &me()).await.1.contains("Status: aus<br>"));

    // The same address again, e.g. from the history of the radio, does nothing.
    state.networks.write().unwrap().networks[0].enabled = true;
    assert!(get(&state, &c, &yes, &me()).await.1.contains("gilt nicht mehr") && on(0));

    // From one network to the next and back.
    let (_, page) = get(&state, &c, &one, &me()).await;
    let next = link(&page, "&gt;");
    let (_, page) = get(&state, &c, &next, &me()).await;
    assert!(link(&page, "&lt;").starts_with(one.split('?').next().unwrap()) && !page.contains("&gt;</a>"), "{page}");
    // The main switch is not for radios, they only see it.
    state.networks.write().unwrap().enabled = false;
    for p in ["net", one.as_str()] { assert!(get(&state, &c, p, &me()).await.1.contains("am Server ausgeschaltet"), "{p}"); }
    for gone in ["net/0", "net/0/on", "net/9", "net/x", "net/1/maybe"] { assert_eq!(get(&state, &c, gone, &me()).await.0, 404, "{gone}"); }
    let _ = std::fs::remove_file(file);
}

#[tokio::test]
async fn networks_are_never_switched_by_others_or_from_the_preview() {
    let state = network().await;
    let mut c = with_networks(&state);
    for who in [Asker::default(), Asker { issis: vec![FRIEND], ..Default::default() }] {
        assert!(!get(&state, &c, "", &who).await.1.contains("Netze"));
        for path in ["net", "net/1", "net/1/off", "net/yes/x"] { assert_eq!(get(&state, &c, path, &who).await.0, 403, "{path}"); }
    }
    let (_, ask) = get(&state, &c, "net/1/off", &Asker { preview: true, ..me() }).await;
    assert!(ask.contains("nichts geschaltet") && !ask.contains("/yes/"), "{ask}");
    c.items[3].for_all = true;
    assert!(c.validate().is_err(), "not for all");
    assert_eq!(get(&state, &c, "net", &Asker { issis: vec![FRIEND], ..Default::default() }).await.0, 403, "not even with a hand-written file");
}

#[tokio::test]
async fn bridges_are_neither_stations_nor_radios() {
    let state = network().await;
    let mut c = cfg();
    c.items[2].for_all = true;
    let (link, own_net, app) = (uuid::Uuid::new_v4(), uuid::Uuid::new_v4(), uuid::Uuid::new_v4());
    {
        let mut inner = state.inner.write().await;
        for (id, mode, login, issi) in [(link, ClientMode::Basestation, "123100", 2358203), (own_net, ClientMode::Network, "Tetra", 9001000), (app, ClientMode::Terminal, "2320100", 2320100)] {
            let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
            std::mem::forget(rx);
            inner.clients.insert(id, Client { tx, mode, version: Default::default(), version_announced: true, remote_addr: None, connected_at_ms: 0, username: Some(login.into()) });
            inner.subscribers.insert(issi, Subscriber { client_id: id, groups: [1].into(), mode, route: Default::default() });
        }
    }
    let now = crate::telemetry::now_ms();
    for issi in [2358203, 2320100] { state.telemetry.write().await.record_sds_position(issi, 47.0, 15.0, now, String::new()); }
    let page = |path: &'static str| { let (state, c) = (state.clone(), c.clone()); async move { get(&state, &c, path, &me()).await.1 } };

    assert!(page("stations").await.contains("123100"), "logs in like a station");
    state.inner.write().await.client_agents.insert(link, "brew-server/2.0.12".into());
    assert!(!page("stations").await.contains("123100"), "the link of another server is none");
    state.inner.write().await.client_agents.clear();

    state.issi_kinds.write().unwrap().insert("123100".into(), "bridge".into());
    assert!(!page("stations").await.contains("123100"), "set to Bridge");
    let radios = page("radios").await;
    assert!(!radios.contains("2358203") && !radios.contains("9001000"), "{radios}");
    assert!(radios.contains("2320100") && radios.contains(&FRIEND.to_string()), "apps and radios stay: {radios}");
    let positions = page("positions").await;
    assert!(!positions.contains("2358203") && positions.contains("2320100") && positions.contains("OE1TST"), "{positions}");

    // A single number set to Bridge, on a real station.
    state.issi_kinds.write().unwrap().insert(FRIEND.to_string(), "bridge".into());
    for p in ["radios", "positions"] { assert!(!page(p).await.contains(&FRIEND.to_string()), "{p}"); }
    assert!(page("stations/100001").await.contains("Funkgeräte: 1<br>"), "not counted either");

    // The name of an app's login is not an offline station.
    state.locations.write().unwrap().insert("2320555".into(), BtsLocationConfig { name: "App".into(), lat: 0.0, lon: 0.0, icon: None });
    assert!(!page("stations").await.contains("App"));
}

#[tokio::test]
async fn test_pictures_fit_into_one_answer() {
    let state = network().await;
    let mut c = cfg();
    let mut item = c.items[0].clone();
    (item.id, item.kind, item.for_all, item.issis) = ("pics".into(), Kind::Pictures, false, vec![2320972]);
    c.items.push(item);
    let mut shown = 0;
    for page in ["pics", "pics/width", "pics/strips"] {
        let (status, html) = get(&state, &c, page, &me()).await;
        assert_eq!(status, StatusCode::OK);
        for src in html.split("<img src=\"/brew/wap/").skip(1).map(|s| s.split('"').next().unwrap()) {
            let r = render(&state, &c, "/brew/wap", src, &me()).await;
            assert_eq!(r.status(), StatusCode::OK, "{src}");
            assert!(r.headers()["content-type"].to_str().unwrap().starts_with("image/"));
            let bytes = axum::body::to_bytes(r.into_body(), 9999).await.unwrap();
            assert!(!bytes.is_empty() && bytes.len() <= PICTURE_MAX, "{src}: {}", bytes.len());
            shown += 1;
        }
    }
    assert_eq!(shown, PICTURES.len());
    assert_eq!(get(&state, &c, "pics/../x.png", &me()).await.0, StatusCode::NOT_FOUND);
    assert_eq!(render(&state, &c, "/brew/wap", "pics/sample.png", &Asker::default()).await.status(), StatusCode::FORBIDDEN);
}

#[test]
fn times_are_in_the_zone_of_the_settings() {
    let mut c = cfg();
    let at = "2026-12-23T17:52:07Z".parse::<jiff::Timestamp>().unwrap().as_millisecond() as u64;
    assert_eq!(DE.time(&c, at), "23.12.2026 17:52:07 UTC");
    c.timezone = "Europe/Vienna".into();
    assert_eq!((DE.time(&c, at), EN.time(&c, at)), ("23.12.2026 18:52:07".into(), "2026-12-23 18:52:07".into()));
    assert!(c.validate().is_ok());
    c.timezone = "Wien".into();
    assert!(c.validate().unwrap_err().contains("time zone"));
}

#[tokio::test]
async fn pages_lead_back_and_to_the_next_entry() {
    let state = network().await;
    let mut c = cfg();
    c.items[2].for_all = true;
    for list in ["stations", "radios", "positions"] {
        let (_, html) = get(&state, &c, list, &me()).await;
        assert!(html.contains("<br><a href=\"/brew/wap\">Zurück</a></body>"), "{html}");
        let keys: Vec<&str> = html.split(&format!("/brew/wap/{list}/")).skip(1).map(|s| s.split('"').next().unwrap()).collect();
        assert_eq!(keys.len(), 2, "{html}");
        let (first, last) = (get(&state, &c, &format!("{list}/{}", keys[0]), &me()).await.1, get(&state, &c, &format!("{list}/{}", keys[1]), &me()).await.1);
        assert!(first.contains(&format!(" <a href=\"/brew/wap/{list}/{}\">&gt;</a><br>", keys[1])) && !first.contains(">&lt;</a>"), "{first}");
        assert!(last.contains(&format!("<body><a href=\"/brew/wap/{list}/{}\">&lt;</a> ", keys[0])) && !last.contains(">&gt;</a>"), "{last}");
    }
}

#[tokio::test]
async fn a_station_shows_its_place() {
    let state = network().await;
    let c = cfg();
    let show = |login: &'static str| { let (state, c) = (state.clone(), c.clone()); async move { get(&state, &c, &format!("stations/{login}"), &me()).await.1 } };
    assert!(show("100001").await.contains("Standort:<br>JN88eg<br>48.27670<br>16.33360<br>Von dir: "), "{}", show("100001").await);
    state.locations.write().unwrap().clear();
    assert!(show("100001").await.contains("Standort: nicht eingetragen<br>"));
    // It reports its place with a telemetry login of its own.
    let mut bts = crate::telemetry::TelemetryBts::new("tele-1".into(), None);
    bts.site_location = Some((48.1, 16.2));
    state.telemetry.write().await.stations.insert("tele-1".into(), bts);
    assert!(show("100001").await.contains("nicht eingetragen"));
    let hello: crate::fleet::Hello = serde_json::from_value(serde_json::json!({"protocol": 1, "version": "v1", "brew_login": "100001", "mcc": 232, "mnc": 20, "fleet_control": true, "capabilities": ["fleet-v1"]})).unwrap();
    state.fleet.lock().unwrap().hello("tele-1", &hello, 1, &|_| None);
    assert!(show("100001").await.contains("Standort:<br>JN88cc<br>48.10000<br>16.20000<br>"), "{}", show("100001").await);
}

#[tokio::test]
async fn own_pages_and_links_join_the_menu() {
    let state = network().await;
    let mut c = cfg();
    let item = |id: &str, kind, html: &str, url: &str| WapItem { id: id.into(), title: id.into(), kind, for_all: true, issis: vec![], hidden: false, html: html.into(), url: url.into() };
    c.items = vec![item("info", Kind::Page, "Runde <a href=\"plan\">Plan</a>", ""), item("plan", Kind::Page, "<HTML><body>Ä</body></HTML>", ""), item("orf", Kind::Link, "", "https://orf.at/?a=1&b=2")];
    c.validate().unwrap();
    assert!(get(&state, &c, "", &me()).await.1.contains("<a href=\"https://orf.at/?a=1&amp;b=2\">orf</a>"));
    assert!(get(&state, &c, "info", &me()).await.1.contains("<body>Runde <a href=\"plan\">Plan</a><br><a href=\"/brew/wap\">Zurück</a></body>"));
    assert_eq!(get(&state, &c, "plan", &me()).await.1, "<HTML><body>Ä<br><a href=\"/brew/wap\">Zurück</a></body></HTML>");
}

#[test]
fn bad_settings_are_refused() {
    let bad = |f: fn(&mut WapConfig)| { let mut c = WapConfig::default(); f(&mut c); c.validate().is_err() };
    assert!(!bad(|_| {}));
    assert!(bad(|c| c.title.clear()));
    assert!(bad(|c| c.items[0].id = "../x".into()));
    assert!(bad(|c| c.items[1].id = "stations".into()));
    assert!(bad(|c| c.items[0].issis = vec![0]));
    assert!(bad(|c| { c.items[0].kind = Kind::Page; c.items[0].html = "x".repeat(HTML_MAX + 1); }));
    for url in ["", "javascript:alert(1)", "https://", "https:///x", "http://a:b@host/"] {
        let mut c = WapConfig::default();
        c.items[0].kind = Kind::Link;
        c.items[0].url = url.into();
        assert!(c.validate().is_err(), "{url}");
    }
}

#[test]
fn the_section_survives_the_config_file() {
    let c: crate::config::Config = toml::from_str("[wap]\nlanguage = \"de\"\n").unwrap();
    assert_eq!((c.wap.enabled, c.wap.items.len(), c.wap.language), (true, 3, Language::De));
    assert!(!toml::to_string(&crate::config::Config::default()).unwrap().contains("[wap"), "nothing is written until it is changed");
    let mut w = c.wap.clone();
    w.items.clear();
    assert_eq!(toml::from_str::<WapConfig>(&toml::to_string(&w).unwrap()).unwrap(), w, "an empty menu stays empty");
    w.items = vec![WapItem { id: "a".into(), title: "A".into(), kind: Kind::Page, for_all: false, issis: vec![ME], hidden: true, html: "x\n\"\"\" 'y' \\".into(), url: String::new() }];
    assert_eq!(toml::from_str::<WapConfig>(&toml::to_string(&w).unwrap()).unwrap(), w);
    let i: WapItem = toml::from_str("id = \"p\"\ntitle = \"P\"\nkind = \"positions\"").unwrap();
    assert!(!i.for_all, "closed when nothing is said");
}

#[test]
fn places_and_directions() {
    assert_eq!(locator(48.2082, 16.3738), "JN88ee");
    assert_eq!(EN.way((48.0, 16.0), (48.0, 16.0)), "0 m");
    assert_eq!(EN.way((48.0, 16.0), (48.005, 16.0)), "560 m N");
    assert_eq!(EN.way((48.0, 16.0), (47.0, 14.9)), "139 km SW");
    assert_eq!(DE.way((48.0, 16.0), (47.95, 16.1)), "9,3 km SO");
    assert_eq!([0, 59, 60 * 60, 49 * 3600].map(|s| EN.age(s * 1000)), ["now", "now", "1 h", "2 d"]);
}

async fn http(addr: std::net::SocketAddr, path: &str, extra: &str) -> String {
    let mut s = tokio::net::TcpStream::connect(addr).await.unwrap();
    s.write_all(format!("GET {path} HTTP/1.1\r\nHost: x\r\nConnection: close\r\n{extra}\r\n").as_bytes()).await.unwrap();
    let mut out = String::new();
    s.read_to_string(&mut out).await.unwrap();
    out
}

/// With the digest login of `user`, as a station does it.
async fn as_station(addr: std::net::SocketAddr, path: &str, user: &str, password: &str, extra: &str) -> String {
    let first = http(addr, path, "").await;
    assert!(first.starts_with("HTTP/1.1 401"), "{first}");
    let part = |k: &str| first.split(&format!("{k}=\"")).nth(1).unwrap().split('"').next().unwrap().to_owned();
    let (realm, nonce) = (part("realm"), part("nonce"));
    let md5 = |s: String| format!("{:x}", md5::compute(s));
    let response = md5(format!("{}:{nonce}:00000001:c:auth:{}", md5(format!("{user}:{realm}:{password}")), md5(format!("GET:{path}"))));
    http(addr, path, &format!("Authorization: Digest username=\"{user}\", realm=\"{realm}\", nonce=\"{nonce}\", uri=\"{path}\", response=\"{response}\", qop=auth, nc=00000001, cnonce=\"c\"\r\n{extra}")).await
}

#[tokio::test]
async fn only_a_station_login_gets_pages_and_only_for_its_own_radios() {
    let state = network().await;
    state.wap.write().unwrap().items[2].issis = vec![ME];
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let app = crate::server::routes(&state);
    tokio::spawn(async move { axum::serve(listener, app.into_make_service_with_connect_info::<std::net::SocketAddr>()).await });

    let path = "/brew/wap/positions";
    let me = format!("X-Brew-Issi: {ME}\r\n");
    assert!(!http(addr, path, &me).await.contains("OE1TST"), "no login, no page");
    assert!(as_station(addr, path, "100001", "wrong", &me).await.starts_with("HTTP/1.1 401"));
    let ok = as_station(addr, path, "100001", "secret", &me).await;
    assert!(ok.starts_with("HTTP/1.1 200") && ok.contains("OE1TST"), "{ok}");
    // Another login cannot ask in the name of a radio that is not registered over it.
    assert!(as_station(addr, path, "100002", "other", &me).await.starts_with("HTTP/1.1 403"));
    assert!(as_station(addr, path, "100001", "secret", "").await.starts_with("HTTP/1.1 403"));
    for menu in ["/brew/wap", "/brew/wap/"] { assert!(as_station(addr, menu, "100001", "secret", &me).await.contains("/brew/wap/positions"), "{menu}"); }

    state.wap.write().unwrap().enabled = false;
    assert!(http(addr, path, &me).await.starts_with("HTTP/1.1 404"));
    state.wap.write().unwrap().enabled = true;
    state.brew_auth.store(false, std::sync::atomic::Ordering::SeqCst);
    assert!(http(addr, path, &me).await.starts_with("HTTP/1.1 403"), "without Brew logins the pages stay closed");
}

#[tokio::test]
async fn the_preview_shows_unsaved_settings_as_one_radio() {
    let state = network().await;
    let ask = |issi, issis: Vec<u32>| { let mut config = cfg(); config.items[2].issis = issis; api_preview(State(state.clone()), Json(PreviewRequest { config, path: "/brew/wap/positions".into(), issi })) };
    let body = |r: Response| async { serde_json::from_slice::<serde_json::Value>(&axum::body::to_bytes(r.into_body(), 1 << 20).await.unwrap()).unwrap() };
    assert_eq!(body(ask(ME, vec![]).await).await["status"], 403);
    let v = body(ask(ME, vec![ME]).await).await;
    assert!(v["status"] == 200 && v["html"].as_str().unwrap().contains("OE1TST"), "{v}");
    assert_eq!(state.wap.read().unwrap().language, Language::En, "nothing was saved");
}

#[test]
fn the_look_of_the_map_has_a_name_in_the_config() {
    use crate::wap_map::Look;
    let read = |s: &str| toml::from_str::<WapConfig>(s).map(|c| c.map_look);
    assert_eq!(read("").unwrap(), Look::Grey);
    for (name, look) in [("black-white", Look::BlackWhite), ("grey", Look::Grey), ("colours-4", Look::Colours4), ("colours-8", Look::Colours8)] {
        assert_eq!(read(&format!("map_look = \"{name}\"")).unwrap(), look);
        assert_eq!(serde_json::to_value(look).unwrap(), name);
    }
    assert!(read("map_look = \"pink\"").is_err());
}

#[tokio::test]
async fn a_place_has_a_map_in_strips() {
    use crate::wap_map::{Look, View, MAX_STRIPS, MID, STRIP_OCTETS, WIDE};
    let state = network().await;
    let mut c = cfg();
    c.items[2].issis = vec![ME];
    let area = View::at(48.2082, 16.5, WIDE).unwrap();
    state.wap_maps.fill(area, |x, y| if (x * 7919 + y * 104_729 + x * y * 31) % 97 < 9 { [60; 3] } else { [230; 3] });
    state.wap_maps.fail(View::at(48.2082, 16.5, MID).unwrap());

    let page = get(&state, &c, "positions/2320973/map", &me()).await.1;
    let files: Vec<&str> = page.split("src=\"/brew/wap/").skip(1).map(|p| p.split('"').next().unwrap()).collect();
    assert!((2..=MAX_STRIPS).contains(&files.len()) && page.contains("OE1TST 2320973<br>Weit <a href=\"/brew/wap/positions/2320973/mid\">Mittel</a> <a href=\"/brew/wap/positions/2320973/near\">Nah</a><br><img ") && page.contains("© OpenStreetMap<br>"), "{page}");
    assert!(page.contains("© OpenStreetMap<br><a href=\"/brew/wap/positions/2320973\">Zurück</a>") && !page.contains("Menü"), "{page}");
    for f in &files {
        let res = render(&state, &c, "/brew/wap", f, &me()).await;
        assert_eq!(res.headers()[header::CONTENT_TYPE], "image/png");
        assert!(axum::body::to_bytes(res.into_body(), 9999).await.unwrap().len() <= STRIP_OCTETS);
    }
    assert_eq!(get(&state, &c, &format!("positions/{}", area.file(Look::Grey, 99)), &me()).await.0, 404);

    // Every look has its own pictures, and those of a page shown before stay.
    c.map_look = Look::BlackWhite;
    let other = get(&state, &c, "positions/2320973/map", &me()).await.1;
    assert!(other.contains(&area.file(Look::BlackWhite, 0)) && !other.contains(files[0]) && page.contains(&area.file(Look::Grey, 0)), "{other}");
    assert_eq!(render(&state, &c, "/brew/wap", files[0], &me()).await.status(), 200);
    c.map_look = Look::Grey;

    // Without OpenStreetMap the page says so and leads on.
    let page = get(&state, &c, "positions/2320973/mid", &me()).await.1;
    assert!(page.contains("Karte gerade nicht erreichbar<br>") && page.contains("/map\">Weit</a> Mittel <a ") && !page.contains("<img"), "{page}");

    // A long name does not push the last strip off the page.
    state.issi_names.write().unwrap().insert(FRIEND.to_string(), "Ä".repeat(30));
    assert!(get(&state, &c, "positions/2320973/map", &me()).await.1.contains(&format!("<body>{}<br>Weit ", "Ä".repeat(10))));

    // The strips have the right of the positions.
    let other = Asker { issis: vec![FRIEND], ..Default::default() };
    for path in [files[0], "positions/2320973/map"] { assert_eq!(get(&state, &c, path, &other).await.0, 403); }

    // The dashboard gets the pictures with the page.
    let req = PreviewRequest { config: c.clone(), path: "positions/2320973/map".into(), issi: ME };
    let shown = axum::body::to_bytes(api_preview(State(state.clone()), Json(req)).await.into_body(), 1 << 20).await.unwrap();
    let shown: serde_json::Value = serde_json::from_slice(&shown).unwrap();
    let shown = shown["html"].as_str().unwrap();
    assert_eq!(shown.matches("src=\"data:image/png;base64,").count(), files.len(), "{}", &shown[..900.min(shown.len())]);

    // Switched off there is neither a link nor a picture.
    c.map = false;
    assert!(!get(&state, &c, "positions/2320973", &me()).await.1.contains("Karte"));
    for path in [files[0], "positions/2320973/map"] { assert_eq!(get(&state, &c, path, &me()).await.0, 404); }
}

#[tokio::test]
async fn a_radio_chooses_its_language_and_keeps_it() {
    let state = network().await;
    let mut c = WapConfig::default();
    c.items[2].title = "Wo?".into();
    c.items[2].issis = vec![ME];

    let menu = get(&state, &c, "", &me()).await.1;
    assert!(menu.contains(">Radios</a>") && menu.ends_with("<a href=\"/brew/wap/_de\">Deutsch</a><br></body></html>"), "{menu}");

    // The menu in the other language; a name of one's own stays, and every address keeps the language.
    let menu = get(&state, &c, "_de", &me()).await.1;
    for part in ["<a href=\"/brew/wap/_de/radios\">Funkgeräte</a>", "/_de/positions\">Wo?</a>", "<a href=\"/brew/wap/_en\">English</a>"] { assert!(menu.contains(part), "{part}: {menu}"); }
    let page = get(&state, &c, "_de/radios", &me()).await.1;
    assert!(page.contains("<title>Funkgeräte</title>") && page.contains("href=\"/brew/wap/_de\">Zurück</a>"), "{page}");

    // Kept for this radio only, also from the start page of the station.
    let start = get(&state, &c, "", &me()).await.1;
    assert!(start.contains("/_de/stations\">Stationen</a>"), "{start}");
    let friend = Asker { issis: vec![FRIEND], ..Default::default() };
    assert!(get(&state, &c, "", &friend).await.1.contains("/brew/wap/stations\">Stations</a>"));
    assert!(get(&state, &c, "_en", &me()).await.1.contains("/_en/stations\">Stations</a>"));
    assert!(get(&state, &c, "", &me()).await.1.contains("Deutsch"));

    // An unknown radio can use it but nothing is kept, and a look on the dashboard changes nothing.
    for who in [Asker::default(), Asker { issis: vec![FRIEND], preview: true }] {
        assert!(get(&state, &c, "_de", &who).await.1.contains("Stationen"));
        assert!(get(&state, &c, "", &who).await.1.contains("Stations</a>"));
    }
    assert!(get(&state, &c, "", &friend).await.1.contains("Stations</a>"));
}

#[test]
fn chosen_languages_survive_a_restart() {
    let storage = std::env::temp_dir().join(format!("wap-languages-{}", uuid::Uuid::new_v4()));
    let file = std::path::PathBuf::from(format!("{}.wap-languages", storage.display()));
    Languages::load(Some(&storage)).choose(ME, Language::De);
    let again = Languages::load(Some(&storage));
    assert_eq!((again.of(ME), again.of(FRIEND)), (Some(Language::De), None));
    std::fs::write(&file, "{").unwrap();
    assert_eq!(Languages::load(Some(&storage)).of(ME), None, "a broken file is no obstacle");
    std::fs::remove_file(file).unwrap();
}
