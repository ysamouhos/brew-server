use super::*;
use crate::config::BtsLocationConfig;
use crate::state::{Client, Subscriber};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

const ME: u32 = 2320972;
const FRIEND: u32 = 2320973;

/// Two stations; ME and FRIEND on the first, both with a position.
async fn network() -> Arc<AppState> {
    let mut c = crate::config::Config::default();
    c.storage.enabled = false;
    c.sms_center.enabled = false;
    c.auth.enabled = true;
    c.auth.users.insert("100001".into(), "secret".into());
    c.auth.users.insert("100002".into(), "other".into());
    c.bts_locations.insert("100001".into(), BtsLocationConfig { name: "Kahlenberg <A>".into(), lat: 48.2767, lon: 16.3336, icon: None });
    c.bts_locations.insert("100002".into(), BtsLocationConfig { name: "Bisamberg".into(), lat: 48.3300, lon: 16.3800, icon: None });
    c.issi_names.insert(FRIEND.to_string(), "OE1TST".into());
    let state = Arc::new(AppState::new(c, "test.toml".into()).0);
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
fn me() -> Asker { Asker { issis: vec![ME] } }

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
    assert!(one.contains("OE1TST 2320973<br>Alter: 7 min<br>JN88ge 48.20820 16.50000<br>Von dir: 9,4 km O<br>"), "{one}");
    assert!(get(&state, &c, &format!("radios/{FRIEND}"), &me()).await.1.contains("/brew/wap/positions/2320973"));
    // Another radio and an unknown one stay out.
    assert_eq!(get(&state, &c, "positions", &Asker { issis: vec![FRIEND] }).await.0, 403);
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

#[tokio::test]
async fn own_pages_and_links_join_the_menu() {
    let state = network().await;
    let mut c = cfg();
    let item = |id: &str, kind, html: &str, url: &str| WapItem { id: id.into(), title: id.into(), kind, for_all: true, issis: vec![], hidden: false, html: html.into(), url: url.into() };
    c.items = vec![item("info", Kind::Page, "Runde <a href=\"plan\">Plan</a>", ""), item("plan", Kind::Page, "<HTML><body>Ä</body></HTML>", ""), item("orf", Kind::Link, "", "https://orf.at/?a=1&b=2")];
    c.validate().unwrap();
    assert!(get(&state, &c, "", &me()).await.1.contains("<a href=\"https://orf.at/?a=1&amp;b=2\">orf</a>"));
    assert!(get(&state, &c, "info", &me()).await.1.contains("<body>Runde <a href=\"plan\">Plan</a><br><a href=\"/brew/wap\">Menü</a></body>"));
    assert_eq!(get(&state, &c, "plan", &me()).await.1, "<HTML><body>Ä<br><a href=\"/brew/wap\">Menü</a></body></HTML>");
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
