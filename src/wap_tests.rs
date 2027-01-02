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
        inner.clients.insert(id, Client { tx, mode: ClientMode::Basestation, version: Default::default(), version_announced: true, remote_addr: None, client_ip: None, connected_at_ms: 0, username: Some("100001".into()) });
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

/// The pages in German and as text: a test of the look for a radio sets it.
fn cfg() -> WapConfig { WapConfig { language: Language::De, look: Look::Text, ..Default::default() } }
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
    assert!(list.contains("<body>Positionen 2<br>") && list.contains("OE1TST</a> 7 min, 9,4 km O<br>"), "{list}");
    let (_, one) = get(&state, &c, &format!("positions/{FRIEND}"), &me()).await;
    let at = positions(&state).await.iter().find(|f| f.issi == FRIEND).unwrap().at_ms;
    let time = DE.time(&c, at, crate::telemetry::now_ms());
    assert_eq!(time.len(), "24.12. 04:11:50 UTC".len(), "without the year: {time}");
    let page = format!(
        "<body>OE1TST <a href=\"/brew/wap/positions/2320972\">&gt;</a><br>2320973 (1 von 2)<br>9,4 km O von dir<br>{time}<br>Alter: 7 min<br>JN88ge<br>48.20820 N<br>16.50000 O<br>\
         <a href=\"/brew/wap/positions/2320973/map\">Karte</a><br><a href=\"/brew/wap/positions\">Zurück</a> | <a href=\"/brew/wap\">Menü</a></body>"
    );
    assert!(one.contains(&page), "{one}");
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
    assert!(list.contains("<body>Stationen 2<br><a href=\"/brew/wap/stations/100001\">Kahlenberg &lt;A&gt;</a> 8,2 km N<br>"), "{list}");
    assert!(list.contains("Bisamberg</a> offline<br>"), "{list}");
    let (_, one) = get(&state, &cfg(), "stations/100001", &me()).await;
    assert!(one.contains("&gt;</a><br>1 von 2<br>Funkgeräte: 2<br>8,2 km N von dir<br>JN88eg<br>48.27670 N<br>16.33360 O<br>"), "{one}");
    // A radio that has no position sees no distances
    let (_, list) = get(&state, &cfg(), "stations", &Asker::default()).await;
    assert!(list.contains("Kahlenberg &lt;A&gt;</a><br>"), "{list}");
    assert!(get(&state, &cfg(), "radios", &me()).await.1.contains("<body>Funkgeräte 2<br>"));
    let (_, r) = get(&state, &cfg(), &format!("radios/{FRIEND}"), &me()).await;
    assert!(r.contains("&lt;</a> OE1TST<br>2320973 (2 von 2)<br>Station: Kahlenberg &lt;A&gt;<br>Gruppen: 91<br>"), "{r}");
    // Without a name the number is the name
    let (_, r) = get(&state, &cfg(), &format!("radios/{ME}"), &me()).await;
    assert!(r.contains("<body>2320972 <a href=\"/brew/wap/radios/2320973\">&gt;</a><br>1 von 2<br>Station: "), "{r}");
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
    c.items.push(WapItem { id: "net".into(), title: "Netze".into(), kind: Kind::Networks, for_all: false, issis: vec![ME], issi_groups: Vec::new(), hidden: false, html: String::new(), url: String::new(), picture: String::new(), pictures: Vec::new() });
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
    assert!(menu.contains(">Netze</a> &gt;<br>") && !menu.contains(" an<br>") && !menu.contains(" aus<br>"), "the menu names the entry and nothing of its state: {menu}");
    let (_, list) = get(&state, &c, &link(&menu, "Netze"), &me()).await;
    assert!(list.contains(">Zurück</a>") && !list.contains("Menü") && !list.contains("Alle Netze"), "{list}");
    assert!(list.contains(">Tetra &lt;Pack&gt;</a> an<br>") && list.contains(">Beta</a> an<br>"), "{list}");
    let one = link(&list, "Tetra &lt;Pack&gt;");
    let (_, page) = get(&state, &c, &one, &me()).await;
    assert!(page.contains("Status: an, nicht verbunden<br>"), "{page}");
    assert_eq!(page.matches(">Zurück</a> | <a href=").count(), 1, "both ways back on the last line: {page}");
    assert!(page.ends_with(">Menü</a></body></html>") && link(&page, "Zurück") == "net", "{page}");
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
    assert!(get(&state, &c, "", &me()).await.1.contains(">Netze</a> &gt;<br>"));
    assert!(get(&state, &c, "net", &me()).await.1.contains(">Tetra &lt;Pack&gt;</a> aus<br>"));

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
    assert!(get(&state, &c, "", &me()).await.1.contains(">Netze</a> &gt;<br>"), "also with the main switch off");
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
            inner.clients.insert(id, Client { tx, mode, version: Default::default(), version_announced: true, remote_addr: None, client_ip: None, connected_at_ms: 0, username: Some(login.into()) });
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
    let now = at + 3_600_000;
    assert_eq!(DE.time(&c, at, now), "23.12. 17:52:07 UTC");
    c.timezone = "Europe/Vienna".into();
    assert_eq!((DE.time(&c, at, now), EN.time(&c, at, now)), ("23.12. 18:52:07".into(), "23 Dec 18:52:07".into()));
    // The year is there once it is another one: in Vienna it is already 2027
    let new_year = "2026-12-31T23:30:00Z".parse::<jiff::Timestamp>().unwrap().as_millisecond() as u64;
    assert_eq!((DE.time(&c, at, new_year), EN.time(&c, at, new_year)), ("23.12.2026 18:52:07".into(), "23 Dec 2026 18:52:07".into()));
    assert_eq!(DE.time(&c, at, new_year - 3_600_000), "23.12. 18:52:07");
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
        assert!(first.contains("1 von 2") && last.contains("2 von 2"), "{first} {last}");
        let end = format!("<a href=\"/brew/wap/{list}\">Zurück</a> | <a href=\"/brew/wap\">Menü</a></body></html>");
        assert!(first.ends_with(&end) && last.ends_with(&end), "{first} {last}");
    }
}

#[tokio::test]
async fn a_station_shows_its_place() {
    let state = network().await;
    let c = cfg();
    let show = |login: &'static str| { let (state, c) = (state.clone(), c.clone()); async move { get(&state, &c, &format!("stations/{login}"), &me()).await.1 } };
    assert!(show("100001").await.contains(" von dir<br>JN88eg<br>48.27670 N<br>16.33360 O<br><a href="), "{}", show("100001").await);
    state.locations.write().unwrap().clear();
    assert!(show("100001").await.contains("Standort: nicht eingetragen<br>"));
    // It reports its place with a telemetry login of its own.
    let mut bts = crate::telemetry::TelemetryBts::new("tele-1".into(), None);
    bts.site_location = Some((48.1, 16.2));
    state.telemetry.write().await.stations.insert("tele-1".into(), bts);
    assert!(show("100001").await.contains("nicht eingetragen"));
    let hello: crate::fleet::Hello = serde_json::from_value(serde_json::json!({"protocol": 1, "version": "v1", "brew_login": "100001", "mcc": 232, "mnc": 20, "fleet_control": true, "capabilities": ["fleet-v1"]})).unwrap();
    state.fleet.lock().unwrap().hello("tele-1", &hello, 1, &|_| None);
    assert!(show("100001").await.contains(" von dir<br>JN88cc<br>48.10000 N<br>16.20000 O<br>"), "{}", show("100001").await);
}

#[tokio::test]
async fn own_pages_and_links_join_the_menu() {
    let state = network().await;
    let mut c = cfg();
    let item = |id: &str, kind, html: &str, url: &str| WapItem { id: id.into(), title: id.into(), kind, for_all: true, issis: vec![], issi_groups: Vec::new(), hidden: false, html: html.into(), url: url.into(), picture: String::new(), pictures: Vec::new() };
    c.items = vec![item("info", Kind::Page, "Runde <a href=\"plan\">Plan</a>", ""), item("plan", Kind::Page, "<HTML><body>Ä</body></HTML>", ""), item("orf", Kind::Link, "", "https://orf.at/?a=1&b=2")];
    c.validate().unwrap();
    assert!(get(&state, &c, "", &me()).await.1.contains("<a href=\"https://orf.at/?a=1&amp;b=2\">orf</a> (Web)<br>"));
    assert!(get(&state, &c, "", &me()).await.1.contains("<a href=\"/brew/wap/info\">info</a><br>"), "nothing behind an own page");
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
    w.items = vec![WapItem { id: "a".into(), title: "A".into(), kind: Kind::Page, for_all: false, issis: vec![ME], issi_groups: Vec::new(), hidden: true, html: "x\n\"\"\" 'y' \\".into(), url: String::new(), picture: String::new(), pictures: Vec::new() }];
    assert_eq!(toml::from_str::<WapConfig>(&toml::to_string(&w).unwrap()).unwrap(), w);
    let i: WapItem = toml::from_str("id = \"p\"\ntitle = \"P\"\nkind = \"positions\"").unwrap();
    assert!(!i.for_all, "closed when nothing is said");
}

#[tokio::test]
async fn positions_are_listed_nearest_first_and_the_asker_last() {
    let state = network().await;
    let mut c = cfg();
    c.items[2].for_all = true;
    let other = 2320975;
    state.telemetry.write().await.record_sds_position(other, 48.2100, 16.3900, crate::telemetry::now_ms(), String::new());
    let order = |list: &str| list.split("/brew/wap/positions/").skip(1).map(|s| s.split('"').next().unwrap().to_owned()).collect::<Vec<_>>();
    let (_, menu) = get(&state, &c, "", &me()).await;
    assert!(menu.contains(">Stationen</a> 2 &gt;<br>") && menu.contains(">Funkgeräte</a> 2 &gt;<br>") && menu.contains(">Positionen</a> 3 &gt;<br>"), "a number and an arrow where an entry opens a menu of its own: {menu}");
    let (_, list) = get(&state, &c, "positions", &me()).await;
    assert_eq!(order(&list), ["2320975", "2320973", "2320972"], "{list}");
    assert!(list.contains("<body>Positionen 3<br>") && list.contains(">2320975</a> 1,2 km O<br>") && list.contains(">2320972</a> 1 min, (du)<br>"), "{list}");
    // The pages go on in the same order
    let (_, one) = get(&state, &c, &format!("positions/{FRIEND}"), &me()).await;
    assert!(one.contains("/positions/2320975\">&lt;</a> OE1TST <a href=\"/brew/wap/positions/2320972\">&gt;</a><br>2320973 (2 von 3)<br>"), "{one}");
    // A radio that has sent no position gets the newest first, without distances
    let (_, list) = get(&state, &c, "positions", &Asker { issis: vec![2320999], ..Default::default() }).await;
    assert_eq!(order(&list), ["2320975", "2320972", "2320973"], "{list}");
    assert!(list.contains(">2320975</a> jetzt<br>") && list.contains(">OE1TST</a> 7 min<br>"), "{list}");
}

#[test]
fn places_and_directions() {
    assert_eq!(locator(48.2082, 16.3738), "JN88ee");
    assert_eq!(EN.way((48.0, 16.0), (48.0, 16.0)), "0 m");
    assert_eq!(EN.way((48.0, 16.0), (48.005, 16.0)), "560 m N");
    assert_eq!(EN.way((48.0, 16.0), (47.0, 14.9)), "139 km SW");
    assert_eq!(DE.way((48.0, 16.0), (47.95, 16.1)), "9,3 km SO");
    assert_eq!([EN.way((48.0, 16.0), (48.2, 16.15)), DE.way((48.0, 16.0), (48.0, 16.134))], ["25 km NE", "10 km O"], "whole kilometres from 10 km on");
    assert_eq!([EN.way((48.0, 16.0), (48.00896, 16.0)), EN.way((48.0, 16.0), (48.0089, 16.0))], ["1.0 km N", "990 m N"], "never 1000 m");
    let dress = Dress::default();
    let mut south_west = Lines { base: "", id: "", t: &DE, back: None, out: String::new(), rows: Vec::new(), dress: &dress, icon: "", strip: crate::wap_map::STRIP_OCTETS };
    south_west.place(-33.5, -70.6);
    assert_eq!(south_west.out, "FF46qm<br>33.50000 S<br>70.60000 W<br>");
    assert_eq!([0, 59, 60 * 60, 49 * 3600].map(|s| EN.age(s * 1000)), ["now", "now", "1 h", "2 d"]);
}

async fn http(addr: std::net::SocketAddr, path: &str, extra: &str) -> String {
    let mut s = tokio::net::TcpStream::connect(addr).await.unwrap();
    s.write_all(format!("GET {path} HTTP/1.1\r\nHost: x\r\nConnection: close\r\n{extra}\r\n").as_bytes()).await.unwrap();
    let mut out = Vec::new();
    s.read_to_end(&mut out).await.unwrap();
    String::from_utf8_lossy(&out).into_owned()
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

/// An entry names an ISSI group: whoever is in the group at the moment has the entry.
#[tokio::test]
async fn an_entry_follows_its_issi_groups() {
    use crate::group_access::{set_issi_group, IssiGroupRequest};
    let path = std::env::temp_dir().join(format!("brew-wap-igroups-{}.toml", uuid::Uuid::new_v4().simple()));
    let state = network_at(path.clone()).await;
    let group = |name: &str, issis: &str, from: Option<&str>, delete: bool| set_issi_group(State(state.clone()), Json(IssiGroupRequest { name: name.into(), issis: issis.into(), rename_from: from.map(Into::into), delete }));
    let text = |r: Response| async { String::from_utf8(axum::body::to_bytes(r.into_body(), 1 << 20).await.unwrap().to_vec()).unwrap() };
    let (ok, bad) = (StatusCode::OK, StatusCode::BAD_REQUEST);

    let mut c = with_networks(&state);
    c.items[2].issi_groups = vec![" Team ".into(), "Team".into()];
    c.items[3].issis.clear();
    c.items[3].issi_groups = vec!["Team".into()];
    let refused = api_set(State(state.clone()), Json(c.clone())).await;
    assert_eq!(refused.status(), bad, "the group has to exist");
    assert!(text(refused).await.contains("no ISSI group 'Team'"));
    assert!(state.wap.read().unwrap().items.len() == 3, "nothing was taken over");
    assert_eq!(group("Team", &FRIEND.to_string(), None, false).await.status(), ok);
    assert_eq!(api_set(State(state.clone()), Json(c.clone())).await.status(), ok);
    assert_eq!(state.wap.read().unwrap().items[2].issi_groups, ["Team"]);

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let app = crate::server::routes(&state);
    tokio::spawn(async move { axum::serve(listener, app.into_make_service_with_connect_info::<std::net::SocketAddr>()).await });
    // Position list and network switching, as the radio gets them over its station.
    let gets = |issi: u32| async move {
        let mut out = Vec::new();
        for path in ["/brew/wap/positions", "/brew/wap/net"] {
            out.push(as_station(addr, path, "100001", "secret", &format!("X-Brew-Issi: {issi}\r\n")).await[9..12].to_owned());
        }
        let menu = as_station(addr, "/brew/wap", "100001", "secret", &format!("X-Brew-Issi: {issi}\r\n")).await;
        assert_eq!(menu.contains("/brew/wap/net"), out[1] == "200", "the menu shows what is open");
        out
    };
    let (open, closed) = (["200", "200"], ["403", "403"]);
    assert_eq!((gets(ME).await, gets(FRIEND).await), (closed.map(String::from).to_vec(), open.map(String::from).to_vec()));
    // Added to the group: open at once, without touching the entry. Removed: closed at once.
    assert_eq!(group("Team", &format!("{ME} {FRIEND}"), Some("Team"), false).await.status(), ok);
    assert_eq!((gets(ME).await, gets(FRIEND).await), (open.map(String::from).to_vec(), open.map(String::from).to_vec()));
    assert_eq!(group("Team", &ME.to_string(), Some("Team"), false).await.status(), ok);
    assert_eq!((gets(ME).await, gets(FRIEND).await), (open.map(String::from).to_vec(), closed.map(String::from).to_vec()));
    // The preview looks the same way at settings that are not saved yet.
    for (issi, status) in [(ME, "200"), (FRIEND, "403")] {
        let r = api_preview(State(state.clone()), Json(PreviewRequest { config: c.clone(), path: "/brew/wap/positions".into(), issi })).await;
        assert!(text(r).await.contains(&format!("\"status\":{status}")), "{issi}");
    }

    // Renamed: the entries follow, and the file keeps the name, not the radios.
    let renamed = group("Crew", &ME.to_string(), Some("Team"), false).await;
    assert_eq!(renamed.status(), ok);
    let renamed: serde_json::Value = serde_json::from_str(&text(renamed).await).unwrap();
    assert_eq!(renamed["wap"], serde_json::json!({ "Crew": ["Positions", "Netze"] }), "for the Directory page");
    assert_eq!(gets(ME).await, open);
    let saved = crate::config::Config::load(&path).unwrap();
    assert_eq!((saved.wap.items[2].issi_groups.clone(), saved.wap.items[2].issis.len()), (vec!["Crew".to_string()], 0));

    // In use: not deleted. An entry that is open for all radios does not hold it back and forgets the name.
    let kept = group("Crew", "", None, true).await;
    assert_eq!(kept.status(), bad);
    let kept = text(kept).await;
    assert!(kept.contains("WAP entry Positions, Netze: take it out there first"), "{kept}");
    let mut c = state.wap.read().unwrap().clone();
    c.items[2].for_all = true;
    c.items[3].issi_groups.clear();
    assert_eq!(api_set(State(state.clone()), Json(c)).await.status(), ok);
    assert_eq!(group("Crew", "", None, true).await.status(), ok);
    assert!(state.wap.read().unwrap().items[2].issi_groups.is_empty());
    assert!(crate::config::Config::load(&path).is_ok(), "the file still loads");
    let _ = std::fs::remove_file(&path);
}

#[test]
fn a_config_with_an_unknown_issi_group_does_not_load() {
    let entry = "[[wap.items]]\nid = \"p\"\ntitle = \"P\"\nkind = \"positions\"\nissi_groups = [\"Team\"]\n";
    assert!(format!("{:#}", crate::config::Config::parse(entry).unwrap_err()).contains("no ISSI group 'Team'"));
    let c = crate::config::Config::parse(&format!("[issi_groups]\nTeam = [1, 2]\n{entry}")).unwrap();
    assert_eq!(crate::config::Config::parse(&toml::to_string(&c).unwrap()).unwrap().wap, c.wap);
    let mut w = c.wap;
    w.write_out(&Default::default());
    assert!(!w.items[0].open_for(&Asker { issis: vec![1], ..Default::default() }), "a group that is gone opens nothing");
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
    for who in [Asker::default(), Asker { issis: vec![FRIEND], preview: true, ..Default::default() }] {
        assert!(get(&state, &c, "_de", &who).await.1.contains("Stationen"));
        assert!(get(&state, &c, "", &who).await.1.contains("Stations</a>"));
    }
    assert!(get(&state, &c, "", &friend).await.1.contains("Stations</a>"));
}

/// With `language_choice` off there is no link to the other language, in no look, and what a radio chose before or asks for does not count.
#[tokio::test]
async fn the_choice_of_the_language_can_be_switched_off() {
    let state = AppState::for_test();
    let c = WapConfig::default();
    assert!(c.language_choice && toml::from_str::<WapConfig>("language = \"de\"").unwrap().language_choice, "on when not set");
    assert!(get(&state, &c, "_de", &me()).await.1.contains(">English</a>"), "the radio chooses German");
    let off = WapConfig { language_choice: false, ..c.clone() };
    for path in ["", "_de", "_en"] {
        for who in [me(), passing(4096)] {
            let (status, menu) = get(&state, &off, path, &who).await;
            assert!(status == 200 && !menu.contains("Deutsch") && !menu.contains("English") && !menu.contains("/_de"), "{path}: {menu}");
        }
    }
    let german = WapConfig { language: Language::De, ..off };
    assert_eq!(get(&state, &german, "", &me()).await.1, get(&state, &german, "_en", &me()).await.1, "every radio gets the language of the settings");
    assert!(get(&state, &c, "", &me()).await.1.contains(">English</a>"), "on again: the earlier choice counts");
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

/// A radio behind a station that passes on pages built for the radio and has `room` octets for one.
fn passing(room: usize) -> Asker { Asker { room, ..me() } }

/// Status, whether the page is built for the radio, its style sheet and its content.
async fn dressed(state: &Arc<AppState>, cfg: &WapConfig, path: &str, who: &Asker) -> (u16, bool, String, String) {
    let r = render(state, cfg, "/brew/wap", path, who).await;
    let (status, is_ready) = (r.status().as_u16(), r.headers().get(wap_look::PAGE_HEADER).is_some_and(|v| v == wap_look::PAGE_READY));
    let html = String::from_utf8(axum::body::to_bytes(r.into_body(), 1 << 20).await.unwrap().to_vec()).unwrap();
    let part = |from: &str, to: &str| html.split_once(from).and_then(|(_, rest)| rest.split_once(to)).map(|(p, _)| p.to_owned()).unwrap_or_default();
    (status, is_ready, part("<style>", "</style>"), part("<body>", "</body>"))
}

/// Where the link `name` of a page built for the radio leads, below the menu and without its stamp.
fn way(body: &str, name: &str) -> String {
    let at = body.find(&format!("\">{name}</a>")).unwrap_or_else(|| panic!("no {name} in {body}"));
    let to = body[..at].rsplit("href=\"/brew/wap").next().unwrap();
    to.split('?').next().unwrap().trim_matches('/').to_owned()
}

/// Everything the menu can show, each kind of entry once.
fn every_kind(state: &AppState) -> WapConfig {
    let mut c = with_networks(state);
    c.items[2].issis = vec![ME];
    let item = |id: &str, title: &str, kind| WapItem { id: id.into(), title: title.into(), kind, for_all: true, issis: Vec::new(), issi_groups: Vec::new(), hidden: false, html: String::new(), url: String::new(), picture: String::new(), pictures: Vec::new() };
    c.items.extend([item("pics", "Bildtest", Kind::Pictures), WapItem { html: "<p>Montag 20 Uhr</p>".into(), ..item("runde", "Runde <Montag>", Kind::Page) }, WapItem { url: "https://example.org/a?b=1&c=2".into(), ..item("web", "Wetter", Kind::Link) }]);
    c.validate().unwrap();
    c
}

#[test]
fn the_markup_for_the_radios_has_a_name_in_the_config() {
    let read = |s: &str| toml::from_str::<WapConfig>(s).map(|c| c.markup);
    assert_eq!(read("").unwrap(), Markup::Auto, "a section written before the markup could be named");
    assert_eq!(WapConfig::default().markup, Markup::Auto);
    for (name, markup) in [("auto", Markup::Auto), ("xhtml", Markup::Xhtml), ("wml", Markup::Wml)] {
        assert_eq!(read(&format!("markup = \"{name}\"")).unwrap(), markup);
        assert_eq!(serde_json::to_value(markup).unwrap(), name);
        let c = WapConfig { markup, ..cfg() };
        assert_eq!(toml::from_str::<WapConfig>(&toml::to_string(&c).unwrap()).unwrap(), c);
    }
    assert!(read("markup = \"html\"").is_err());
}

#[tokio::test]
async fn a_named_markup_is_told_to_the_station() {
    let state = network().await;
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let app = crate::server::routes(&state);
    tokio::spawn(async move { axum::serve(listener, app.into_make_service_with_connect_info::<std::net::SocketAddr>()).await });
    // A station that passes on pages built for a radio.
    let extra = format!("X-Brew-Issi: {ME}\r\n{}: 1400\r\n", wap_look::ROOM_HEADER);
    let head = |answer: String| answer.split("\r\n\r\n").next().unwrap_or_default().to_ascii_lowercase();

    let auto = head(as_station(addr, "/brew/wap", "100001", "secret", &extra).await);
    assert!(auto.starts_with("http/1.1 200") && !auto.contains(MARKUP_HEADER) && auto.contains("x-brew-wap-page: ready"), "the station decides: {auto}");

    state.wap.write().unwrap().markup = Markup::Xhtml;
    let xhtml = head(as_station(addr, "/brew/wap", "100001", "secret", &extra).await);
    assert!(xhtml.contains("x-brew-wap-markup: xhtml") && xhtml.contains("x-brew-wap-page: ready"), "{xhtml}");

    state.wap.write().unwrap().markup = Markup::Wml;
    let wml = head(as_station(addr, "/brew/wap", "100001", "secret", &extra).await);
    // What the station names for a picture is read from its request.
    state.wap.write().unwrap().markup = Markup::Auto;
    let item = with_picture(&mut state.wap.write().unwrap(), Default::default());
    let whole = crate::wap_picture::file_of(&item, 0, crate::wap_map::PICTURE_OCTETS);
    let large = as_station(addr, "/brew/wap/mast", "100001", "secret", &format!("{extra}{}: 8188\r\n", wap_look::PICTURE_HEADER)).await;
    assert!(large.contains(&whole) && large.matches("src=\"/brew/wap/mast/").count() == 1, "{large}");
    let small = as_station(addr, "/brew/wap/mast", "100001", "secret", &extra).await;
    assert!(!small.contains(&whole) && small.matches("src=\"/brew/wap/mast/").count() > 1, "{small}");
    // Switched off on the server: small parts whatever the station names.
    state.wap.write().unwrap().large_pictures = false;
    let off = as_station(addr, "/brew/wap/mast", "100001", "secret", &format!("{extra}{}: 8188\r\n", wap_look::PICTURE_HEADER)).await;
    assert!(!off.contains(&whole) && off.matches("src=\"/brew/wap/mast/").count() > 1, "{off}");
    state.wap.write().unwrap().large_pictures = true;
    state.wap.write().unwrap().markup = Markup::Wml;
    assert!(wml.contains("x-brew-wap-markup: wml") && !wml.contains("x-brew-wap-page"), "text and links for a deck of WML: {wml}");
    // Also what is refused says so: the station follows the last page it got.
    let refused = head(as_station(addr, "/brew/wap/positions", "100002", "other", &extra).await);
    assert!(refused.starts_with("http/1.1 403") && refused.contains("x-brew-wap-markup: wml"), "{refused}");
}

#[tokio::test]
async fn a_deck_of_wml_stays_one_as_an_own_page() {
    let state = network().await;
    let mut c = cfg();
    let item = |id: &str, html: &str| WapItem { id: id.into(), title: id.into(), kind: Kind::Page, for_all: true, issis: vec![], issi_groups: Vec::new(), hidden: false, html: html.into(), url: String::new(), picture: String::new(), pictures: Vec::new() };
    let deck = "<?xml version=\"1.0\"?>\n<WML><card id=\"a\" title=\"Suche\"><p>Eins</p></card><card id=\"b\"><p>Wort: <input name=\"q\"/><anchor>Los<go href=\"http://search.example/find?q=$(q)\"/></anchor></p></CARD></WML>";
    c.items = vec![item("suche", deck), item("leer", "<wml></wml>"), item("seite", "<p>Kein Deck</p>")];
    c.validate().unwrap();
    let ask = |path: &'static str| { let (state, c) = (state.clone(), c.clone()); async move {
        let r = render(&state, &c, "/brew/wap", path, &me()).await;
        let kind = r.headers().get(header::CONTENT_TYPE).unwrap().to_str().unwrap().to_owned();
        (kind, String::from_utf8(axum::body::to_bytes(r.into_body(), 1 << 20).await.unwrap().to_vec()).unwrap())
    }};
    let (kind, body) = ask("suche").await;
    assert_eq!(kind, "text/vnd.wap.wml; charset=utf-8");
    assert_eq!(body, deck.replace("</p></CARD>", "</p><p><a href=\"/brew/wap\">Zurück</a></p></CARD>"), "the way back is in the last card, the rest is untouched");
    assert_eq!(ask("leer").await, ("text/vnd.wap.wml; charset=utf-8".to_owned(), "<wml></wml>".to_owned()), "a deck without a card stays as it is");
    let (kind, body) = ask("seite").await;
    assert!(kind.starts_with("text/html") && body.contains("<body><p>Kein Deck</p><br><a href=\"/brew/wap\">Zurück</a></body>"), "{kind} {body}");
}

#[tokio::test]
async fn the_preview_follows_the_markup_of_the_settings() {
    let state = network().await;
    let ask = |markup| api_preview(State(state.clone()), Json(PreviewRequest { config: WapConfig { look: Look::Colours, markup, ..cfg() }, path: String::new(), issi: ME }));
    let body = |r: Response| async { serde_json::from_slice::<serde_json::Value>(&axum::body::to_bytes(r.into_body(), 1 << 20).await.unwrap()).unwrap() };
    for markup in [Markup::Auto, Markup::Xhtml] { assert_eq!(body(ask(markup).await).await["ready"], true, "{markup:?}"); }
    let v = body(ask(Markup::Wml).await).await;
    assert!(v["ready"] == false && v["status"] == 200 && !v["html"].as_str().unwrap().contains("<style>."), "a radio that gets WML sees text and links: {v}");
}

#[test]
fn the_look_of_the_pages_has_a_name_in_the_config() {
    let read = |s: &str| toml::from_str::<WapConfig>(s).map(|c| c.look);
    assert_eq!(read("").unwrap(), Look::Colours, "a section written before there were looks");
    assert_eq!(WapConfig::default().look, Look::Colours);
    assert_eq!(read("look = \"icons\"").unwrap(), Look::Colours, "a look of an earlier version");
    for (name, look) in [("text", Look::Text), ("colours", Look::Colours)] {
        assert_eq!(read(&format!("look = \"{name}\"")).unwrap(), look);
        assert_eq!(serde_json::to_value(look).unwrap(), name);
        let c = WapConfig { look, ..cfg() };
        assert_eq!(toml::from_str::<WapConfig>(&toml::to_string(&c).unwrap()).unwrap(), c);
    }
    assert!(read("look = \"pink\"").is_err());
}

/// A station that names no room, as every station before the looks, gets the same octets whatever the look is.
#[tokio::test]
async fn a_station_that_passes_on_text_gets_text_in_both_looks() {
    let state = network().await;
    let mut text = every_kind(&state);
    text.map = false;
    let pages = ["", "stations", "stations/100001", "radios", "radios/2320973", "positions", "positions/2320973", "pics", "pics/width", "pics/style/key", "runde", "nothing", "_en"];
    let look = Look::Colours;
    let c = WapConfig { look, ..text.clone() };
    for path in pages {
        // Too little room is no room.
        for who in [me(), passing(wap_look::ROOM_MIN - 1)] {
            let (status, is_ready, ..) = dressed(&state, &c, path, &who).await;
            assert!(!is_ready, "{look:?} {path}");
            let (as_text, in_look) = (get(&state, &text, path, &me()).await, get(&state, &c, path, &who).await);
            let stampless = |s: &str| s.split("?").map(|p| p.trim_start_matches(|c: char| c.is_ascii_hexdigit())).collect::<String>();
            assert_eq!((status, stampless(&in_look.1)), (as_text.0, stampless(&as_text.1)), "{look:?} {path}");
        }
    }
    // And a station with room gets text as long as that is the look.
    for path in pages { assert!(!dressed(&state, &text, path, &passing(wap_look::ROOM_PREVIEW)).await.1, "{path}"); }
}

#[tokio::test]
async fn the_menu_comes_in_colours() {
    let state = network().await;
    let mut c = every_kind(&state);
    let who = passing(wap_look::ROOM_PREVIEW);

    c.look = Look::Colours;
    let (status, is_ready, style, body) = dressed(&state, &c, "", &who).await;
    assert!(status == 200 && is_ready, "{body}");
    let band = format!("<div class=\"t\"><img alt=\"\" src=\"/brew/wap/_i/t/{}.png\"/> Brew-Server</div>", wap_look::MENU_ICON);
    assert!(body.starts_with(&format!("{band}<table width=\"100%\"><tr><td><b>1</b> <a accesskey=\"1\" href=\"/brew/wap/stations\">Stationen</a></td><td align=\"right\">2&#160;&gt;</td></tr></table>")), "{body}");
    assert!(body.contains("<b>3</b> <a accesskey=\"3\" href=\"/brew/wap/positions\">Positionen</a></td><td align=\"right\">2&#160;&gt;</td>"), "{body}");
    assert!(body.contains(">Netze</a></td><td align=\"right\">&gt;</td>") && body.contains(">Runde &lt;Montag&gt;</a></p>"), "{body}");
    assert!(body.contains("<b>7</b> <a accesskey=\"7\" href=\"https://example.org/a?b=1&amp;c=2\">Wetter</a></td><td align=\"right\">(Web)</td>"), "{body}");
    assert!(body.ends_with("<b>8</b> <a accesskey=\"8\" href=\"/brew/wap/_en\">English</a></p>"), "the other language is the last entry: {body}");
    assert!(style.starts_with(".t{background-color:") && !style.contains(".g{") && !style.contains('<'), "{style}");
    state.networks.write().unwrap().enabled = false;
    assert!(dressed(&state, &c, "", &who).await.3.contains(">Netze</a></td><td align=\"right\">&gt;</td>"));

    assert_eq!(body.matches("<img").count(), 1, "the only symbol is the one of the title: {body}");

    // In the other language the ways lead on in it, the symbol stays where it is.
    let (_, is_ready, _, body) = dressed(&state, &c, "_en", &who).await;
    assert!(is_ready && body.starts_with(&band) && body.contains("href=\"/brew/wap/_en/radios\">Radios</a></td><td align=\"right\">2&#160;&gt;</td>") && body.ends_with("href=\"/brew/wap/_de\">Deutsch</a></p>"), "{body}");

    // Every symbol a title names is there, for every station.
    for (path, name, png) in wap_look::BAND_FILES.into_iter().map(|(name, png)| (format!("_i/t/{name}.png"), name, png)) {
        let r = render(&state, &c, "/brew/wap", &path, &Asker::default()).await;
        assert_eq!((r.status().as_u16(), r.headers()[header::CONTENT_TYPE].to_str().unwrap()), (200, "image/png"), "{name}");
        assert_eq!(&axum::body::to_bytes(r.into_body(), 9999).await.unwrap()[..], png);
        assert!(png.len() <= PICTURE_MAX, "{name} fits into one answer of every station");
    }
    for gone in ["_i", "_i/t", "_i/stations.png", "_i/t/nothing.png", "_i/t/stations", "_i/t/stations.png/x", "_i/t/back.png"] { assert_eq!(get(&state, &c, gone, &who).await.0, 404, "{gone}"); }
}

/// Every page that can be reached from the menu, for a short and a long answer.
#[tokio::test]
async fn every_page_of_a_look_fits_the_room_of_its_station() {
    let state = network().await;
    let mut c = every_kind(&state);
    c.map = false;
    c.title = "Österreich Tetra-Runde Süd & Öst".into();
    state.issi_names.write().unwrap().insert(ME.to_string(), "Ä".repeat(30));
    let look = Look::Colours;
    c.look = look;
    for room in [wap_look::ROOM_MIN, wap_look::ROOM_PREVIEW] {
        let who = passing(room);
        let (mut open, mut seen, mut ready) = (vec![String::new()], std::collections::BTreeSet::new(), 0);
        while let Some(path) = open.pop() {
            if !seen.insert(path.clone()) { continue; }
            let (status, is_ready, style, body) = dressed(&state, &c, &path, &who).await;
            assert!(status == 200 || path == "web", "{look:?} {path}: {status}");
            // The operator's own page and the link to the web are not the server's to dress.
            assert_eq!(is_ready, !["web", "runde"].contains(&path.as_str()), "{look:?} {path}");
            if !is_ready { continue; }
            ready += 1;
            assert!(style.len() + wap_look::wire(&body) <= room, "{look:?} {path}: {} octets for {room}", style.len() + wap_look::wire(&body));
            assert!(body.is_ascii() && style.is_ascii(), "{look:?} {path}: {body}");
            assert!(!body.contains("<br>") && body.matches("<img ").count() == body.matches("\"/>").count(), "XHTML: {look:?} {path}: {body}");
            assert!(path.is_empty() || path.starts_with("pics/style") || body.contains("href=\"/brew/wap"), "{look:?} {path} leads nowhere: {body}");
            for to in body.split("href=\"/brew/wap").skip(1).map(|p| p.split(['"', '?']).next().unwrap().trim_matches('/').to_owned()) {
                // Each answer makes a new question; one is enough.
                if to.contains("/yes/") || to.starts_with('_') { continue; }
                open.push(to);
            }
        }
        assert!(ready >= 22 && seen.contains("net/1/off") && seen.contains("pics/style/2") && seen.contains(&format!("positions/{FRIEND}")), "{look:?} {room}: {seen:?}");
    }
}

#[tokio::test]
async fn lists_and_places_in_colours_have_names_and_keys() {
    let state = network().await;
    let mut c = every_kind(&state);
    c.map = false;
    c.look = Look::Colours;
    let who = passing(wap_look::ROOM_PREVIEW);

    let (_, _, _, list) = dressed(&state, &c, "positions", &who).await;
    assert!(list.starts_with("<div class=\"t\"><img alt=\"\" src=\"/brew/wap/_i/t/positions.png\"/> Positionen 2</div><div><b>1</b> <a accesskey=\"1\" href=\"/brew/wap/positions/2320973\">OE1TST</a></div><p class=\"d\">7 min, 9,4 km O</p>"), "{list}");
    assert!(list.ends_with("<p><b>0</b> <a accesskey=\"0\" href=\"/brew/wap\">Zur&#252;ck</a></p>"), "key 0 leads back: {list}");

    let (_, _, style, one) = dressed(&state, &c, &way(&list, "OE1TST"), &who).await;
    assert!(one.starts_with("<div class=\"t\"><img alt=\"\" src=\"/brew/wap/_i/t/positions.png\"/> OE1TST <a href=\"/brew/wap/positions/2320972\">&gt;</a> 1/2</div><p>2320973</p>"), "{one}");
    for field in ["<div class=\"o\">Entfernung</div><p>9,4 km O</p>", "<div class=\"o\">Zeit</div><p>", "<div class=\"o\">Alter</div><p>7 min</p>", "<div class=\"o\">Locator</div><p>JN88ge</p>", "<div class=\"o\">Breite / L&#228;nge</div><p>48.20820 N<br/>16.50000 O</p>"] {
        assert!(one.contains(field), "{field} in {one}");
    }
    assert!(one.ends_with("<b>0</b> <a accesskey=\"0\" href=\"/brew/wap/positions\">Zur&#252;ck</a> | <a href=\"/brew/wap\">Men&#252;</a></p>"), "{one}");
    assert!(style.contains(".o{background-color:") && !style.replace("background-color:", "").contains("color:"), "{style}");
}

#[tokio::test]
async fn a_long_menu_in_colours_comes_in_parts() {
    let state = network().await;
    let mut c = cfg();
    c.look = Look::Colours;
    for n in 0..14 { c.items.push(WapItem { id: format!("p{n}"), title: format!("Seite {n}"), kind: Kind::Page, for_all: true, issis: Vec::new(), issi_groups: Vec::new(), hidden: false, html: "x".into(), url: String::new(), picture: String::new(), pictures: Vec::new() }); }
    let who = passing(wap_look::ROOM_PREVIEW);
    let (_, _, _, first) = dressed(&state, &c, "", &who).await;
    assert!(first.contains("<b>9</b> <a accesskey=\"9\" href=\"/brew/wap/p6\">Seite 6</a>") && !first.contains("Seite 7") && first.contains("1/2 <a href=\"/brew/wap/~1\">&gt;</a></p>"), "{first}");
    let (status, is_ready, _, second) = dressed(&state, &c, "~1", &who).await;
    assert!(status == 200 && is_ready && second.contains("<b>1</b> <a accesskey=\"1\" href=\"/brew/wap/p7\">Seite 7</a>") && second.contains("<a href=\"/brew/wap\">&lt;</a> 2/2</p>"), "{second}");
    assert!(second.contains("href=\"/brew/wap/_en\">English</a>") && second.starts_with("<div class=\"t\">"), "{second}");
    // A part of a page in the other language, and a part of a list.
    assert!(dressed(&state, &c, "_en/~1", &who).await.3.contains("<a href=\"/brew/wap/_en\">&lt;</a> 2/2</p>"));
    assert_eq!(dressed(&state, &c, "stations/~0", &who).await.3, dressed(&state, &c, "stations", &who).await.3);
    // As text there are no parts: the station cuts the page itself.
    assert_eq!(get(&state, &c, "~1", &me()).await.1, get(&state, &c, "", &me()).await.1);
    assert_eq!(get(&state, &c, "stations/~x", &who).await.0, 404);
}

#[tokio::test]
async fn a_network_is_switched_from_a_page_in_colours() {
    let file = std::env::temp_dir().join(format!("wap-look-{}.toml", uuid::Uuid::new_v4()));
    let state = network_at(file.clone()).await;
    let mut c = with_networks(&state);
    c.look = Look::Colours;
    let who = passing(wap_look::ROOM_PREVIEW);
    let on = |i: usize| state.networks.read().unwrap().networks[i].enabled;

    let (_, _, _, menu) = dressed(&state, &c, "", &who).await;
    let (_, is_ready, style, list) = dressed(&state, &c, &way(&menu, "Netze"), &who).await;
    assert!(is_ready && list.starts_with("<div class=\"t\"><img alt=\"\" src=\"/brew/wap/_i/t/networks.png\"/> Netze</div><table width=\"100%\"><tr><td><b>1</b> <a accesskey=\"1\" href=\"/brew/wap/net/1?"), "{list}");
    assert!(list.contains("\">Tetra &lt;Pack&gt;</a></td><td align=\"right\"><b class=\"g\">an</b></td>") && list.contains("\">Beta</a></td><td align=\"right\"><b class=\"g\">an</b></td>") && style.contains(".g{"), "{list}");
    assert_eq!(list.matches('?').count(), 3, "every address is new: {list}");
    let (_, _, _, page) = dressed(&state, &c, &way(&list, "Tetra &lt;Pack&gt;"), &who).await;
    assert!(page.contains("/> Tetra &lt;Pack&gt; <a href=\"/brew/wap/net/2?") && page.contains("&gt;</a> 1/2</div><div class=\"o\">Status</div><p>an, nicht verbunden</p>"), "{page}");
    assert!(page.contains("<b>1</b> <a accesskey=\"1\" href=\"/brew/wap/net/1/on?") && page.contains("\">Aus</a></p>"), "{page}");
    let (_, _, _, ask) = dressed(&state, &c, &way(&page, "Aus"), &who).await;
    assert!(ask.contains("Tetra &lt;Pack&gt;</div><p>Ausschalten?</p>") && on(0), "{ask}");
    assert_eq!(way(&ask, "Nein"), "net/1");
    let (_, is_ready, _, done) = dressed(&state, &c, &way(&ask, "Ja"), &who).await;
    assert!(is_ready && done.contains("<p>ist jetzt aus</p>") && !on(0) && on(1), "{done}");
    assert!(dressed(&state, &c, &way(&done, "Status"), &who).await.3.contains("<div class=\"o\">Status</div><p>aus</p>"));
    assert!(dressed(&state, &c, "net", &who).await.3.contains("\">Tetra &lt;Pack&gt;</a></td><td align=\"right\">aus</td>"));
    // What is not there says so as text, in every look.
    let (status, is_ready, ..) = dressed(&state, &c, "net/9", &who).await;
    assert!(status == 404 && !is_ready);
    let _ = std::fs::remove_file(file);
}

#[tokio::test]
async fn a_map_in_a_look_has_its_strips_below_the_zooms() {
    use crate::wap_map::{View, WIDE};
    let state = network().await;
    let mut c = cfg();
    c.items[2].issis = vec![ME];
    state.wap_maps.fill(View::at(48.2082, 16.5, WIDE).unwrap(), |x, y| if (x * 7919 + y * 104_729 + x * y * 31) % 97 < 9 { [60; 3] } else { [230; 3] });
    let text = get(&state, &c, "positions/2320973/map", &me()).await.1;
    let strips = text.matches("<img ").count();
    for (look, room) in [(Look::Colours, wap_look::ROOM_PREVIEW), (Look::Colours, wap_look::ROOM_MIN)] {
        c.look = look;
        let (_, is_ready, style, body) = dressed(&state, &c, "positions/2320973/map", &passing(room)).await;
        assert!(is_ready && body.starts_with("<div class=\"t\"><img alt=\"\" src=\"/brew/wap/_i/t/map.png\"/> OE1TST 2320973</div>"), "{body}");
        assert!(body.contains("><b>1</b>Weit <b>2</b><a accesskey=\"2\" href=\"/brew/wap/positions/2320973/mid\">Mittel</a> <b>3</b><a accesskey=\"3\" href=\"/brew/wap/positions/2320973/near\">Nah</a><"), "keys 1, 2, 3 for the zooms: {body}");
        let (_, _, _, near) = dressed(&state, &c, "positions/2320973/near", &passing(room)).await;
        assert!(near.contains("<b>1</b><a accesskey=\"1\" href=\"/brew/wap/positions/2320973/map\">Weit</a> <b>2</b><a accesskey=\"2\" href=\"/brew/wap/positions/2320973/mid\">Mittel</a> <b>3</b>Nah<"), "each key keeps its zoom: {near}");
        assert!(near.contains("accesskey=\"0\"") && near.matches("accesskey=\"").count() == 3, "0 goes back: {near}");
        assert_eq!(body.matches("<img alt=\"\" src=\"/brew/wap/positions/map-").count(), strips, "all strips on one page: {body}");
        assert!(body.contains("&#169; OpenStreetMap") && body.contains("href=\"/brew/wap/positions/2320973\">Zur&#252;ck</a>") && !body.contains("Men&#252;"), "{body}");
        assert!(style.len() + wap_look::wire(&body) <= room);
    }
}

#[tokio::test]
async fn the_style_test_shows_what_a_radio_draws() {
    let state = network().await;
    let mut c = cfg();
    c.items.push(WapItem { id: "pics".into(), title: "Bildtest".into(), kind: Kind::Pictures, for_all: false, issis: vec![ME], issi_groups: Vec::new(), hidden: false, html: String::new(), url: String::new(), picture: String::new(), pictures: Vec::new() });
    assert!(get(&state, &c, "pics", &me()).await.1.contains("<a href=\"/brew/wap/pics/style\">Stiltest</a><br>"));
    // In every look, also as text: it is how to find out which look a radio can show.
    for look in [Look::Text, Look::Colours] {
        c.look = look;
        let who = passing(wap_look::ROOM_MIN);
        let (status, is_ready, style, first) = dressed(&state, &c, "pics/style", &who).await;
        assert!(status == 200 && is_ready, "{look:?}");
        assert!(first.starts_with("<div class=\"a\">1 Klasse: wei&#223; auf blau</div><div style=\"background-color:#c22;color:#fff\">2 inline") && first.contains("<td bgcolor=\"#ffcc00\">4 "), "{first}");
        assert!(first.ends_with("<a href=\"/brew/wap/pics/style/2\">8 - 14</a> | <a href=\"/brew/wap/pics\">Zur&#252;ck</a>"), "{first}");
        let (_, is_ready, other, second) = dressed(&state, &c, "pics/style/2", &who).await;
        assert!(is_ready && second.contains("<a accesskey=\"5\" href=\"/brew/wap/pics/style/key\">11 Taste 5 dr&#252;cken</a>") && second.contains("<img alt=\"\" src=\"/brew/wap/_i/t/stations.png\"/> 12 Symbol"), "{second}");
        assert!(second.ends_with("<a href=\"/brew/wap/pics/style\">1 - 7</a> | <a href=\"/brew/wap/pics\">Zur&#252;ck</a>"), "{second}");
        for (style, body) in [(&style, &first), (&other, &second)] {
            assert!(style.len() + wap_look::wire(body) <= wap_look::ROOM_MIN, "{} octets", style.len() + wap_look::wire(body));
            assert!(body.is_ascii() && !body.contains("<br>"), "{body}");
            for class in body.split("class=\"").skip(1).map(|p| p.split('"').next().unwrap()) { assert!(style.contains(&format!(".{class}{{")), "{class} in {style}"); }
        }
        for n in 1..=7 { assert!(first.contains(&format!(">{n} ")), "{n} in {first}"); }
        for n in 8..=14 { assert!(second.contains(&format!(">{n} ")) || second.contains(&format!(" {n} ")), "{n} in {second}"); }
        assert!(get(&state, &c, "pics/style/key", &who).await.1.contains("Die Zifferntaste geht"));
        // The pages around it have their name in the title band of a look.
        for (path, name) in [("pics", "Bildtest"), ("pics/width", "Breite"), ("pics/strips", "Karte in Streifen"), ("pics/style/key", "Stiltest")] {
            let (_, is_ready, _, body) = dressed(&state, &c, path, &passing(wap_look::ROOM_PREVIEW)).await;
            assert_eq!(is_ready, look != Look::Text, "{path}");
            assert!(!is_ready || body.starts_with(&format!("<div class=\"t\"><img alt=\"\" src=\"/brew/wap/_i/t/pictures.png\"/> {name}</div>")), "{path}: {body}");
        }
    }
    // A station that passes on text says so, and the test keeps the right of the picture test.
    c.look = Look::Colours;
    for path in ["pics/style", "pics/style/2"] {
        let (status, is_ready, _, _) = dressed(&state, &c, path, &me()).await;
        assert!(status == 200 && !is_ready);
        assert!(get(&state, &c, path, &me()).await.1.contains("Diese Station gibt nur Text weiter<br><a href=\"/brew/wap/pics\">Zurück</a> | "), "{path}");
        assert_eq!(get(&state, &c, path, &Asker { room: 2000, ..Default::default() }).await.0, 403);
    }
    c.language = Language::En;
    assert!(dressed(&state, &c, "pics/style", &passing(1000)).await.3.contains("1 class: white on blue"));
}

#[tokio::test]
async fn a_station_names_its_room_with_the_request() {
    let state = network().await;
    state.wap.write().unwrap().look = Look::Colours;
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let app = crate::server::routes(&state);
    tokio::spawn(async move { axum::serve(listener, app.into_make_service_with_connect_info::<std::net::SocketAddr>()).await });
    let ask = |extra: &'static str| async move { as_station(addr, "/brew/wap/stations", "100001", "secret", &format!("X-Brew-Issi: {ME}\r\n{extra}")).await };

    let page = ask("X-Brew-Wap-Room: 1324\r\n").await;
    assert!(page.starts_with("HTTP/1.1 200") && page.to_ascii_lowercase().contains("\r\nx-brew-wap-page: ready\r\n"), "{page}");
    assert!(page.contains("<style>.t{") && page.contains("<body><div class=\"t\"><img alt=\"\" src=\"/brew/wap/_i/t/stations.png\"/> Stations 2</div><div><b>1</b> "), "{page}");
    for old in ["", "X-Brew-Wap-Room: 899\r\n", "X-Brew-Wap-Room: lots\r\n", "X-Brew-Wap-Room: -5\r\n"] {
        let page = ask(old).await;
        assert!(page.starts_with("HTTP/1.1 200") && !page.to_ascii_lowercase().contains("x-brew-wap-page") && page.contains("<body>Stations 2<br><a href="), "{old}: {page}");
    }
    // The symbols need the login of a station, but no radio.
    let symbol = as_station(addr, "/brew/wap/_i/t/stations.png", "100001", "secret", "").await;
    assert!(symbol.starts_with("HTTP/1.1 200") && symbol.to_ascii_lowercase().contains("content-type: image/png"), "{}", &symbol[..200.min(symbol.len())]);
    assert!(http(addr, "/brew/wap/_i/t/stations.png", "").await.starts_with("HTTP/1.1 401"));
}

#[tokio::test]
async fn the_preview_shows_the_look_of_the_settings() {
    let state = network().await;
    let ask = |look, path: &str| api_preview(State(state.clone()), Json(PreviewRequest { config: WapConfig { look, ..cfg() }, path: path.into(), issi: ME }));
    let body = |r: Response| async { serde_json::from_slice::<serde_json::Value>(&axum::body::to_bytes(r.into_body(), 1 << 20).await.unwrap()).unwrap() };
    let v = body(ask(Look::Text, "").await).await;
    assert!(v["ready"] == false && !v["html"].as_str().unwrap().contains("<style>."), "{v}");
    let v = body(ask(Look::Colours, "").await).await;
    let html = v["html"].as_str().unwrap();
    assert!(v["ready"] == true && html.contains("<style>.t{background-color:") && html.contains("<div class=\"t\"><img alt=\"\" src=\"data:image/png;base64,"), "{v}");
    assert!(!html.contains("src=\"/brew/wap/"), "the symbol comes with the page: {html}");
    assert_eq!(*state.wap.read().unwrap(), WapConfig::default(), "nothing was saved");
}

/// An entry with an own picture: a photo of 416 x 312 pixels as a dashboard uploads it. Returns what the config keeps of it.
fn with_picture(c: &mut WapConfig, look: crate::wap_picture::Look) -> String {
    use crate::wap_picture::tests::{photo, upload};
    let text = crate::wap_picture::prepare(&upload(416, 312, photo), look, Default::default()).unwrap().text().unwrap();
    c.items.push(WapItem { id: "mast".into(), title: "Sendemast".into(), kind: Kind::Picture, for_all: true, issis: Vec::new(), issi_groups: Vec::new(), hidden: false, html: String::new(), url: String::new(), picture: text.clone(), pictures: Vec::new() });
    text
}

/// A station names how large a picture may be for its radio: map and own picture come in fewer
/// pictures, in one where it fits. A station that names nothing gets the strips of one small packet.
#[tokio::test]
async fn larger_pictures_for_a_radio_whose_station_names_the_room() {
    use crate::wap_map::{View, HEIGHT, PICTURE_OCTETS, STRIP_OCTETS, WIDE, WIDTH};
    let state = network().await;
    let mut c = cfg();
    c.items[2].issis = vec![ME];
    let text = with_picture(&mut c, Default::default());
    c.tidy();
    let area = View::at(48.2082, 16.5, WIDE).unwrap();
    state.wap_maps.fill(area, |x, y| if (x * 7919 + y * 104_729 + x * y * 31) % 97 < 9 { [60; 3] } else { [230; 3] });
    let size = |png: &[u8]| {
        let reader = png::Decoder::new(std::io::Cursor::new(png)).read_info().unwrap();
        (reader.info().width as usize, reader.info().height as usize)
    };
    let own = crate::wap_picture::Picture::kept(&text).unwrap();
    let mut counts = Vec::new();
    for (named, octets) in [(0, STRIP_OCTETS), (545, STRIP_OCTETS), (1396, 1300), (8188, PICTURE_OCTETS)] {
        let who = Asker { picture: named, ..me() };
        let mut all = Vec::new();
        for path in ["positions/2320973/map", "mast"] {
            let page = get(&state, &c, path, &who).await.1;
            let files: Vec<String> = page.split("src=\"/brew/wap/").skip(1).map(|p| p.split('"').next().unwrap().to_owned()).collect();
            assert!(!files.is_empty(), "{path}: {page}");
            let mut rows = 0;
            for f in &files {
                assert_eq!(f.ends_with(&format!("-{octets}.png")), octets != STRIP_OCTETS, "{f}");
                // The picture is the same whoever asks for it: the station that keeps it names no room.
                let res = render(&state, &c, "/brew/wap", f, &me()).await;
                assert_eq!((res.status(), res.headers()[header::CONTENT_TYPE].to_str().unwrap()), (StatusCode::OK, "image/png"), "{f}");
                let png = axum::body::to_bytes(res.into_body(), 99_999).await.unwrap();
                assert!(png.len() <= octets, "{f}: {}", png.len());
                rows += size(&png).1;
            }
            all.push((files.len(), rows));
        }
        counts.push(all);
    }
    // Nothing named, or one small packet: as before.
    assert_eq!(counts[0], counts[1]);
    assert!(counts[0][0].0 > 1 && counts[0][1].0 > 1, "{counts:?}");
    // A larger packet: fewer strips of the same picture.
    assert!(counts[2][0].0 < counts[0][0].0 && counts[2][1].0 < counts[0][1].0, "{counts:?}");
    assert_eq!(counts[2][1].1, own.height, "{counts:?}");
    // Answers of several packets: the whole map and the whole picture, each as one.
    assert_eq!(counts[3], [(1, HEIGHT), (1, own.height)], "{counts:?}");
    assert_eq!(WIDTH, 208);
    // A size that this server does not give out is no address of a picture.
    for bad in [format!("positions/{}", area.file_of(c.map_look, 0, 1234)), format!("mast/{}", crate::wap_picture::file_of(&text, 0, 1234)), format!("mast/{}", crate::wap_picture::file_of(&text, 1, PICTURE_OCTETS))] {
        assert_eq!(get(&state, &c, &bad, &me()).await.0, 404, "{bad}");
    }
}

#[tokio::test]
async fn an_own_picture_comes_in_strips_that_join_to_it() {
    let state = network().await;
    let mut c = cfg();
    let text = with_picture(&mut c, Default::default());
    c.tidy();
    assert_eq!(c.validate(), Ok(()));
    let (_, menu) = get(&state, &c, "", &me()).await;
    assert!(menu.contains("<a href=\"/brew/wap/mast\">Sendemast</a><br>"), "{menu}");
    let (status, page) = get(&state, &c, "mast", &me()).await;
    let files: Vec<&str> = page.split("<img src=\"/brew/wap/").skip(1).map(|s| s.split('"').next().unwrap()).collect();
    let strips = crate::wap_picture::Picture::kept(&text).unwrap().strips().unwrap();
    assert!(status == 200 && (2..=8).contains(&files.len()) && files.len() == strips.len(), "{page}");
    assert!(page.contains("<a href=\"/brew/wap\">"), "the way back: {page}");
    for (n, file) in files.iter().enumerate() {
        let r = render(&state, &c, "/brew/wap", file, &me()).await;
        assert_eq!((r.status(), r.headers()["content-type"].to_str().unwrap()), (StatusCode::OK, "image/png"), "{file}");
        let bytes = axum::body::to_bytes(r.into_body(), 9999).await.unwrap();
        assert!(bytes.len() <= PICTURE_MAX && bytes[..] == strips[n][..], "{file}: {}", bytes.len());
    }
    // A strip of another picture, or one too many, is not there: a radio never mixes two pictures.
    for bad in ["mast/00000000-0.png".to_owned(), format!("mast/{}", crate::wap_picture::file(&text, strips.len())), "mast/sample.png".into()] {
        assert_eq!(get(&state, &c, &bad, &me()).await.0, 404, "{bad}");
    }
    // Closed for a radio that is not on its list.
    c.items.last_mut().unwrap().for_all = false;
    assert_eq!(get(&state, &c, files[0], &me()).await.0, 403);
    assert!(!get(&state, &c, "", &me()).await.1.contains("Sendemast"));
}

#[tokio::test]
async fn an_own_picture_has_its_place_in_the_look_for_a_radio() {
    let state = network().await;
    let look = Look::Colours;
    let mut c = WapConfig { look, ..cfg() };
    let text = with_picture(&mut c, crate::wap_picture::Look::Grey);
    let strips = crate::wap_picture::Picture::kept(&text).unwrap().strips().unwrap().len();
    let (status, is_ready, _, body) = dressed(&state, &c, "mast", &passing(wap_look::ROOM_PREVIEW)).await;
    assert!(status == 200 && is_ready, "{look:?}: {body}");
    assert!(body.starts_with("<div class=\"t\"><img alt=\"\" src=\"/brew/wap/_i/t/pictures.png\"/> Sendemast</div>"), "{look:?}: {body}");
    assert_eq!(body.matches("<img alt=\"\" src=\"/brew/wap/mast/").count(), strips, "{look:?}: {body}");
    let (_, _, _, menu) = dressed(&state, &c, "", &passing(wap_look::ROOM_PREVIEW)).await;
    assert!(menu.contains("href=\"/brew/wap/mast\">Sendemast</a>"), "{look:?}: {menu}");
    // The dashboard gets the strips with the page.
    let mut c = cfg();
    let text = with_picture(&mut c, crate::wap_picture::Look::BlackWhite);
    let r = api_preview(State(state.clone()), Json(PreviewRequest { config: c, path: "mast".into(), issi: ME })).await;
    let v: serde_json::Value = serde_json::from_slice(&axum::body::to_bytes(r.into_body(), 1 << 20).await.unwrap()).unwrap();
    let html = v["html"].as_str().unwrap();
    assert_eq!(html.matches("src=\"data:image/png;base64,").count(), crate::wap_picture::Picture::kept(&text).unwrap().strips().unwrap().len(), "{html}");
    assert!(!html.contains("src=\"/brew/wap/"), "{html}");
}

/// An own page with pictures between its text and its links. What is typed line by line stays in lines.
#[tokio::test]
async fn an_own_page_shows_pictures_text_and_links() {
    let state = network().await;
    let mut c = cfg();
    let first = with_picture(&mut c, crate::wap_picture::Look::Grey);
    let second = with_picture(&mut c, crate::wap_picture::Look::BlackWhite);
    c.items.truncate(c.items.len() - 2);
    let html = "Unser Mast\n<img src=\"picture1\">\nMehr: <a href=\"https://example.org/\">Verein</a>\n<IMG alt='x' src='picture3'/>\n<img src=\"https://example.org/a.png\"> <img src=\"picture9\">Ende";
    c.items.push(WapItem { id: "mast".into(), title: "Mast".into(), kind: Kind::Page, for_all: true, issis: vec![], issi_groups: Vec::new(), hidden: false, html: html.into(), url: String::new(), picture: String::new(), pictures: vec![first.clone(), second.clone(), second.clone(), first.clone()] });
    c.tidy();
    assert_eq!(c.items.last().unwrap().pictures, [first.clone(), String::new(), second.clone()], "what the page does not show is not kept, and the numbers stay");
    assert_eq!(c.validate(), Ok(()));
    assert_eq!(toml::from_str::<WapConfig>(&toml::to_string(&c).unwrap()).unwrap(), c);
    for (named, one) in [(0, false), (8188, true)] {
        let (status, page) = get(&state, &c, "mast", &Asker { picture: named, ..me() }).await;
        let files: Vec<&str> = page.split("<img src=\"/brew/wap/").skip(1).map(|s| s.split('"').next().unwrap()).collect();
        assert!(status == 200 && (files.len() == 2) == one && files.len() >= 2, "{page}");
        let (text, link, end) = (page.find("Unser Mast<br><img src=\"/brew/wap/mast/").unwrap(), page.find("<br>Mehr: <a href=\"https://example.org/\">Verein</a><br><img src=\"/brew/wap/mast/").unwrap(), page.find("Ende<br><a href=\"/brew/wap\">").unwrap());
        assert!(text < link && link < end && !page.contains("src='picture3'"), "{page}");
        for f in files {
            let r = render(&state, &c, "/brew/wap", f, &me()).await;
            assert_eq!((r.status(), r.headers()["content-type"].to_str().unwrap()), (StatusCode::OK, "image/png"), "{f}");
        }
    }
    assert_eq!(get(&state, &c, "mast/00000000-0.png", &me()).await.0, 404);
    // The dashboard gets the pictures with the page.
    let r = api_preview(State(state.clone()), Json(PreviewRequest { config: c.clone(), path: "mast".into(), issi: ME })).await;
    let v: serde_json::Value = serde_json::from_slice(&axum::body::to_bytes(r.into_body(), 1 << 20).await.unwrap()).unwrap();
    assert_eq!(v["html"].as_str().unwrap().matches("src=\"data:image/png;base64,").count(), [&first, &second].map(|p| crate::wap_picture::Picture::kept(p).unwrap().strips().unwrap().len()).iter().sum::<usize>(), "{v}");
    assert!(!v["html"].as_str().unwrap().contains("src=\"/brew/wap/"), "{v}");
    // Closed for a radio that is not on its list, with its pictures.
    let file = format!("mast/{}", crate::wap_picture::file(&first, 0));
    assert_eq!(render(&state, &c, "/brew/wap", &file, &me()).await.status(), StatusCode::OK);
    c.items.last_mut().unwrap().for_all = false;
    assert_eq!(get(&state, &c, &file, &me()).await.0, 403);
    let bad = |pictures: Vec<String>| { let mut c = c.clone(); c.items.last_mut().unwrap().pictures = pictures; c.validate().unwrap_err() };
    assert!(bad(vec!["x".repeat(40)]).starts_with("Mast, picture 1: "));
    assert_eq!(bad(vec![String::new(); PICTURES_MAX + 1]), format!("Mast: at most {PICTURES_MAX} pictures on a page"));
}

#[test]
fn lines_of_typed_text_stay_and_those_of_html_do_not() {
    assert_eq!(with_lines("eins\r\n<b>zwei</b>\n\n<a href=\"/x\">drei</a>\n"), "eins<br><b>zwei</b><br><br><a href=\"/x\">drei</a>");
    for html in ["<p>eins</p>\n<p>zwei</p>", "eins<br>\nzwei", "<!-- x -->\neins", "a < b\nc"] { assert_eq!(with_lines(html), html); }
    assert_eq!(with_pictures("<img src=picture0><img src=\"picture1\"", |n| Some(n.to_string())), "<img src=picture0><img src=\"picture1\"");
}

#[test]
fn an_entry_for_a_picture_needs_one_that_a_radio_can_load() {
    let mut c = cfg();
    let text = with_picture(&mut c, Default::default());
    c.items.last_mut().unwrap().picture.clear();
    assert_eq!(c.validate().unwrap_err(), "Sendemast: choose a picture");
    c.items.last_mut().unwrap().picture = "x".repeat(40);
    assert!(c.validate().unwrap_err().starts_with("Sendemast: "));
    // The config file keeps it as it is, and an entry of another kind keeps none.
    c.items.last_mut().unwrap().picture = text;
    let file = toml::to_string(&c).unwrap();
    assert!(file.contains("kind = \"picture\"") && file.contains("picture = \""), "{file}");
    assert_eq!(toml::from_str::<WapConfig>(&file).unwrap(), c);
    c.items.last_mut().unwrap().kind = Kind::Page;
    c.tidy();
    assert!(c.items.last().unwrap().picture.is_empty());
}

#[tokio::test]
async fn the_dashboard_gets_an_upload_back_as_radios_will_see_it() {
    use base64::Engine;
    use crate::wap_picture::tests::{photo, upload};
    let png = base64::engine::general_purpose::STANDARD.encode(upload(416, 312, photo));
    let answer = |r: Response| async { (r.status(), axum::body::to_bytes(r.into_body(), 1 << 20).await.unwrap()) };
    for (look, size, most) in [("colours", "large", 8), ("grey", "small", 4), ("black-white", "small", 4)] {
        let req: PictureRequest = serde_json::from_value(serde_json::json!({"png": format!("data:image/png;base64,{png}"), "look": look, "size": size})).unwrap();
        let (status, bytes) = answer(api_picture(Json(req)).await).await;
        assert_eq!(status, StatusCode::OK, "{look}");
        let v: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        let picture = crate::wap_picture::Picture::kept(v["picture"].as_str().unwrap()).unwrap();
        let strips = picture.strips().unwrap();
        assert!(strips.len() <= most && v["parts"] == strips.len() && v["width"] == picture.width && v["height"] == picture.height, "{look}: {v}");
        assert_eq!(v["octets"], strips.iter().map(Vec::len).sum::<usize>());
    }
    // Look and size have a default, and what is no picture is said so.
    let req: PictureRequest = serde_json::from_value(serde_json::json!({"png": png})).unwrap();
    assert_eq!(answer(api_picture(Json(req)).await).await.0, StatusCode::OK);
    for bad in ["", "no picture", "aGVsbG8="] {
        let (status, text) = answer(api_picture(Json(PictureRequest { png: bad.into(), look: Default::default(), size: Default::default() })).await).await;
        assert!(status == StatusCode::BAD_REQUEST && !text.is_empty(), "{bad}");
    }
}

/// The menu of [`cfg`] with the weather, open for all.
fn with_weather() -> WapConfig {
    let mut c = cfg();
    c.items.push(WapItem { id: "wetter".into(), title: "Weather".into(), kind: Kind::Weather, for_all: true, issis: Vec::new(), issi_groups: Vec::new(), hidden: false, html: String::new(), url: String::new(), picture: String::new(), pictures: Vec::new() });
    c
}

/// The forecast of the lab is known for the node of the grid next to a place.
fn forecast_at(state: &AppState, lat: f64, lon: f64, accuracy: u32) -> crate::wap_weather::Spot {
    let spot = crate::wap_weather::Spot::at(lat, lon, accuracy).unwrap();
    state.wap_weather.set(spot, crate::wap_weather::Report::parse(crate::wap_weather::ANSWER.as_bytes()));
    spot
}

#[tokio::test]
async fn the_weather_is_the_one_where_the_radio_is() {
    let state = network().await;
    let mut c = with_weather();
    assert!(get(&state, &c, "", &me()).await.1.contains("<a href=\"/brew/wap/wetter\">Wetter</a><br>"), "its name in the language of the page, nothing behind it");
    // Asked by an unknown radio: a known one would keep the language for its next pages
    assert!(get(&state, &c, "_en", &Asker::default()).await.1.contains("<a href=\"/brew/wap/_en/wetter\">Weather</a><br>"));
    let spot = forecast_at(&state, 48.2082, 16.3738, 500);
    state.wap_weather.set_name(spot, "de", Some("Wien, Innere Stadt"));
    state.wap_weather.set_name(spot, "en", Some("Vienna, Innere Stadt"));
    // Now, the high and the low of today, how likely rain is, and four days: the 25th of December 2026 is a Friday
    let (s, page) = get(&state, &c, "wetter", &me()).await;
    assert_eq!(s, 200);
    let days = "Sa 8/4° 20% Bedeckt<br>So 0/-10° 100% Schnee<br>Mo 7/4° Wolkig<br>Di 9/4° 8% Klar<br>";
    let all = format!("<body>Wien, Innere Stadt<br>Jetzt: 7,5 °C, Regen<br>Höchst / Tiefst: 9 °C / 5 °C<br>Regen: 58 %<br>Vorhersage<br>{days}Open-Meteo.com, © OpenStreetMap<br><a href=\"/brew/wap\">Zurück</a></body>");
    assert!(page.contains(&all), "{page}");
    let (_, page) = get(&state, &c, "_en/wetter", &me()).await;
    let days = "Sat 8/4° 20% Overcast<br>Sun 0/-10° 100% Snow<br>Mon 7/4° Partly cloudy<br>Tue 9/4° 8% Clear<br>";
    let all = format!("<body>Vienna, Innere Stadt<br>Now: 7.5 °C, Rain<br>High / Low: 9 °C / 5 °C<br>Rain: 58 %<br>Forecast<br>{days}Open-Meteo.com, © OpenStreetMap<br><a href=\"/brew/wap/_en\">Back</a></body>");
    assert!(page.contains(&all), "{page}");

    // Without the name of the place its locator stands there, and OpenStreetMap is not named
    c.weather_place = false;
    let (_, page) = get(&state, &c, "wetter", &me()).await;
    assert!(page.contains(&format!("<body>{}<br>Jetzt: ", locator(spot.lat(), spot.lon()))) && page.contains("<br>Open-Meteo.com<br>") && !page.contains("Wien"), "{page}");
    c.weather_place = true;

    // The settings say how exact the place is that is asked for: another grid, another node
    let coarse = crate::wap_weather::Spot::at(48.2082, 16.3738, 1000).unwrap();
    assert_ne!(coarse, spot);
    state.wap_weather.set(coarse, None);
    state.wap_weather.set_name(coarse, "de", None);
    c.weather_accuracy = 1000;
    let (s, page) = get(&state, &c, "wetter", &me()).await;
    assert!(s == 200 && page.contains("<body>Wetter gerade nicht erreichbar<br><a href=\"/brew/wap\">Zurück</a></body>"), "{page}");
    c.weather_accuracy = 500;

    // Closed for a radio that is not on its list
    c.items.last_mut().unwrap().for_all = false;
    assert_eq!(get(&state, &c, "wetter", &me()).await.0, 403);
    assert!(!get(&state, &c, "", &me()).await.1.contains("wetter"));
}

#[tokio::test]
async fn a_radio_without_a_position_gets_the_weather_of_its_station() {
    let state = network().await;
    let c = with_weather();
    let quiet = |station: Option<&str>| Asker { issis: vec![2320999], station: station.map(str::to_owned), ..Default::default() };
    let spot = forecast_at(&state, 48.2767, 16.3336, 500);
    state.wap_weather.set_name(spot, "de", Some("Wien, Döbling"));
    let (_, page) = get(&state, &c, "wetter", &quiet(Some("100001"))).await;
    assert!(page.contains("<body>Wien, Döbling<br>Standort: Kahlenberg &lt;A&gt;<br>Jetzt: 7,5 °C, Regen<br>"), "{page}");
    // Its own position counts before the one of the station
    let own = forecast_at(&state, 48.2082, 16.3738, 500);
    state.wap_weather.set_name(own, "de", None);
    let (_, page) = get(&state, &c, "wetter", &Asker { station: Some("100001".into()), ..me() }).await;
    assert!(page.contains(&format!("<body>{}<br>Jetzt: ", locator(own.lat(), own.lon()))) && !page.contains("Standort"), "{page}");
    // A station without a place, or none: nothing is asked for
    for who in [quiet(Some("100009")), quiet(None), Asker::default()] {
        let (s, page) = get(&state, &c, "wetter", &who).await;
        assert!(s == 200 && page.contains("<body>Keine Position. Bitte GPS einschalten.<br><a href=\"/brew/wap\">Zurück</a></body>"), "{page}");
    }
    // The preview of the dashboard has no station: it shows the weather of the first one with a place
    let (_, page) = get(&state, &c, "wetter", &Asker { preview: true, ..Default::default() }).await;
    assert!(page.contains("<body>Wien, Döbling<br>Standort: Kahlenberg &lt;A&gt;<br>"), "{page}");
}

#[tokio::test]
async fn the_weather_comes_in_colours_with_a_symbol_for_each_day() {
    let state = network().await;
    let c = WapConfig { look: Look::Colours, ..with_weather() };
    let spot = forecast_at(&state, 48.2082, 16.3738, 500);
    state.wap_weather.set_name(spot, "de", Some("Wien, Innere Stadt"));
    let (s, is_ready, style, body) = dressed(&state, &c, "wetter", &passing(wap_look::ROOM_PREVIEW)).await;
    assert!(s == 200 && is_ready, "{body}");
    let day = |symbol: &str, name: &str, more: &str| format!("<table width=\"100%\"><tr><td><img alt=\"\" src=\"/brew/wap/_i/w/{symbol}.png\"/> {name}</td><td align=\"right\">{more}</td></tr></table>");
    let all = format!(
        "<div class=\"t\"><img alt=\"\" src=\"/brew/wap/_i/t/weather.png\"/> Wetter</div><p>Wien, Innere Stadt</p>\
         <div class=\"o\">Jetzt</div><p>7,5 &#176;C, Regen</p><div class=\"o\">H&#246;chst / Tiefst</div><p>9 &#176;C / 5 &#176;C</p><div class=\"o\">Regen</div><p>58 %</p>\
         <div class=\"o\">Vorhersage</div>{}{}{}{}<p class=\"o\">Open-Meteo.com, &#169; OpenStreetMap</p><p><b>0</b> <a accesskey=\"0\" href=\"/brew/wap\">Zur&#252;ck</a></p>",
        day("cloud", "Sa", "8/4&#176;&#160;20%"), day("snow", "So", "0/-10&#176;&#160;100%"), day("fair", "Mo", "7/4&#176;"), day("sun", "Di", "9/4&#176;&#160;8%"),
    );
    assert_eq!(body, all);
    // The whole page is one answer
    assert!(wap_look::wire(&style) + wap_look::wire(&body) <= wap_look::ROOM_PREVIEW, "{}", wap_look::wire(&style) + wap_look::wire(&body));

    // Every symbol a page can name is there, for every station; nothing else is
    let file = |path: String| { let (state, c) = (state.clone(), c.clone()); async move { render(&state, &c, "/brew/wap", &path, &Asker::default()).await } };
    for (name, _) in crate::wap_weather::SKY_FILES {
        let r = file(format!("_i/w/{name}.png")).await;
        assert_eq!((r.status().as_u16(), r.headers().get(header::CONTENT_TYPE).unwrap().to_str().unwrap()), (200, "image/png"), "{name}");
        let png = axum::body::to_bytes(r.into_body(), 1 << 20).await.unwrap();
        assert!(png.starts_with(b"\x89PNG") && png.len() <= 300, "{name}: {} octets", png.len());
    }
    assert_eq!(file("_i/t/weather.png".into()).await.status().as_u16(), 200);
    for path in ["_i/w/weather.png", "_i/t/rain.png", "_i/w/rain", "_i/w/../t/weather.png"] { assert_eq!(file(path.into()).await.status().as_u16(), 404, "{path}"); }
}

#[test]
fn the_place_for_the_weather_is_rounded_as_the_settings_say() {
    let c = WapConfig::default();
    assert_eq!((c.weather_accuracy, c.weather_place), (500, true), "500 m and the name of the place unless set");
    assert!(!c.items.iter().any(|i| i.kind == Kind::Weather), "nobody's place leaves the server until the entry is made");
    let c: WapConfig = toml::from_str("weather_accuracy = 100\nweather_place = false\n[[items]]\nid = \"w\"\ntitle = \"Weather\"\nkind = \"weather\"\nfor_all = true\n").unwrap();
    assert_eq!((c.weather_accuracy, c.weather_place, c.items[0].kind), (100, false, Kind::Weather));
    assert_eq!(c.validate(), Ok(()));
    assert_eq!(toml::from_str::<WapConfig>(&toml::to_string(&c).unwrap()).unwrap(), c);
    for metres in [0, 50, 250, 5000] {
        assert!(WapConfig { weather_accuracy: metres, ..WapConfig::default() }.validate().is_err(), "{metres}");
    }
    for metres in crate::wap_weather::ACCURACIES { assert_eq!(WapConfig { weather_accuracy: metres, ..WapConfig::default() }.validate(), Ok(())); }
}
