//! The weather for the place of a radio, on the WAP pages.
//!
//! The forecast comes from Open-Meteo (<https://open-meteo.com>, no key, free for non-commercial use, data under
//! CC BY 4.0), the name of the place from OpenStreetMap's Nominatim. Both see the place that is asked for, so it is
//! rounded first: to a grid of 100 m, 500 m or 1 km, as the settings say.
//!
//! Nominatim has a usage policy (<https://operations.osmfoundation.org/policies/nominatim/>): at most one request a
//! second, an own User-Agent, results are kept and not asked for again. So a name is asked for once per place and
//! language, one request after the other with a second between two.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// The grids a place can be rounded to, in metres.
pub const ACCURACIES: [u32; 3] = [100, 500, 1000];
pub const ACCURACY_DEFAULT: u32 = 500;
/// Days of the forecast after today.
pub const DAYS: usize = 4;
/// Below the symbols ([`crate::wap_look::ICONS`]): the ones of the weather.
pub const SKY_ICONS: &str = "w";
/// The model of the forecast has a new run about every quarter of an hour.
const KEEP_REPORT: Duration = Duration::from_secs(15 * 60);
const KEEP_FAILURE: Duration = Duration::from_secs(60);
/// A place keeps its name.
const KEEP_NAME: Duration = Duration::from_secs(30 * 24 * 3600);
const KEEP_NO_NAME: Duration = Duration::from_secs(10 * 60);
const REPORTS_MAX: usize = 500;
const NAMES_MAX: usize = 2000;
/// A radio waits for its page.
const WAIT: Duration = Duration::from_secs(6);
/// Between two requests for a name: the usage policy of Nominatim.
const NAME_GAP: Duration = Duration::from_secs(1);
const NAME_MAX: usize = 40;
/// Metres of a degree of latitude.
const DEGREE_M: f64 = 111_320.0;

/// The symbols of the weather, name and PNG of 16 x 16 pixels on white: they stand in lines that are not shaded.
pub const SKY_FILES: [(&str, &[u8]); 7] = [
    ("sun", include_bytes!("../assets/wap/icons/sky/sun.png")),
    ("fair", include_bytes!("../assets/wap/icons/sky/fair.png")),
    ("cloud", include_bytes!("../assets/wap/icons/sky/cloud.png")),
    ("fog", include_bytes!("../assets/wap/icons/sky/fog.png")),
    ("rain", include_bytes!("../assets/wap/icons/sky/rain.png")),
    ("snow", include_bytes!("../assets/wap/icons/sky/snow.png")),
    ("storm", include_bytes!("../assets/wap/icons/sky/storm.png")),
];

/// A place on the grid of an accuracy, in 1/100000 of a degree. It is what leaves the server.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Spot { lat: i32, lon: i32 }

impl Spot {
    /// The node of the grid of `accuracy` metres that is nearest to the place.
    pub fn at(lat: f64, lon: f64, accuracy: u32) -> Option<Self> {
        if !crate::fedroute::valid_position(lat, lon) || !ACCURACIES.contains(&accuracy) { return None; }
        let step = f64::from(accuracy) / DEGREE_M;
        let lat = ((lat / step).round() * step).clamp(-90.0, 90.0);
        // A degree of longitude gets shorter towards the poles
        let across = step / lat.to_radians().cos().max(0.01);
        let lon = ((lon / across).round() * across).clamp(-180.0, 180.0);
        Some(Self { lat: (lat * 1e5).round() as i32, lon: (lon * 1e5).round() as i32 })
    }
    pub fn lat(self) -> f64 { f64::from(self.lat) / 1e5 }
    pub fn lon(self) -> f64 { f64::from(self.lon) / 1e5 }
}

/// What the sky does, from the WMO code of the forecast.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Sky { Clear, MostlyClear, PartlyCloudy, Overcast, Fog, Drizzle, FreezingDrizzle, Rain, FreezingRain, Snow, Showers, SnowShowers, Storm, Unknown }

impl Sky {
    /// WMO code 4677 as Open-Meteo gives it.
    pub fn of(code: u64) -> Self {
        match code {
            0 => Self::Clear,
            1 => Self::MostlyClear,
            2 => Self::PartlyCloudy,
            3 => Self::Overcast,
            45 | 48 => Self::Fog,
            51 | 53 | 55 => Self::Drizzle,
            56 | 57 => Self::FreezingDrizzle,
            61 | 63 | 65 => Self::Rain,
            66 | 67 => Self::FreezingRain,
            71 | 73 | 75 | 77 => Self::Snow,
            80..=82 => Self::Showers,
            85 | 86 => Self::SnowShowers,
            95..=99 => Self::Storm,
            _ => Self::Unknown,
        }
    }
    /// Its symbol in [`SKY_FILES`].
    pub fn icon(self) -> &'static str {
        match self {
            Self::Clear | Self::MostlyClear => "sun",
            Self::PartlyCloudy => "fair",
            Self::Overcast | Self::Unknown => "cloud",
            Self::Fog => "fog",
            Self::Drizzle | Self::FreezingDrizzle | Self::Rain | Self::FreezingRain | Self::Showers => "rain",
            Self::Snow | Self::SnowShowers => "snow",
            Self::Storm => "storm",
        }
    }
    /// Its place in the words of a language.
    pub fn word(self) -> usize { self as usize }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Day {
    pub date: jiff::civil::Date,
    pub sky: Sky,
    /// Degrees Celsius.
    pub high: f64,
    pub low: f64,
    /// How likely rain or snow is, in percent. Not every model of the forecast says it.
    pub rain: Option<u8>,
}

/// The weather of a place: now, and day by day from today on.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Report { pub now: Option<(f64, Sky)>, pub days: Vec<Day> }

impl Report {
    /// The answer of Open-Meteo. A day without its temperatures is left out, and the days after it.
    pub fn parse(json: &[u8]) -> Option<Self> {
        let all: serde_json::Value = serde_json::from_slice(json).ok()?;
        let now = all.get("current").and_then(|c| Some((c.get("temperature_2m")?.as_f64()?, Sky::of(c.get("weather_code")?.as_u64()?))));
        let daily = all.get("daily")?;
        let list = |name: &str| daily.get(name).and_then(|v| v.as_array());
        let (dates, codes, highs, lows) = (list("time")?, list("weather_code")?, list("temperature_2m_max")?, list("temperature_2m_min")?);
        let rain = list("precipitation_probability_max");
        let mut days = Vec::new();
        for (i, date) in dates.iter().enumerate().take(DAYS + 1) {
            let day = (|| Some(Day {
                date: date.as_str()?.parse().ok()?,
                sky: codes.get(i)?.as_u64().map_or(Sky::Unknown, Sky::of),
                high: highs.get(i)?.as_f64()?,
                low: lows.get(i)?.as_f64()?,
                rain: rain.and_then(|r| r.get(i)?.as_f64()).map(|p| p.round().clamp(0.0, 100.0) as u8),
            }))();
            match day { Some(d) => days.push(d), None => break }
        }
        if days.is_empty() { return None; }
        Some(Self { now, days })
    }
}

/// The name of a place from the answer of Nominatim: the village or town, and its part where it has one.
pub fn place_name(json: &[u8]) -> Option<String> {
    let all: serde_json::Value = serde_json::from_slice(json).ok()?;
    let address = all.get("address")?;
    let first = |names: &[&str]| names.iter().find_map(|n| address.get(*n)?.as_str()).map(str::trim).filter(|s| !s.is_empty());
    let town = first(&["city", "town", "village", "municipality", "hamlet", "county"])?;
    let part = first(&["suburb", "city_district", "borough", "quarter"]).filter(|p| *p != town);
    let name = part.map_or_else(|| town.to_owned(), |p| format!("{town}, {p}"));
    let name = if name.chars().count() > NAME_MAX { town.to_owned() } else { name };
    Some(name.chars().take(NAME_MAX).collect())
}

type Kept<K, V> = Mutex<HashMap<K, (Instant, Option<V>)>>;

/// Forecasts and names of places, kept so that they are asked for once.
#[derive(Default)]
pub struct Weather {
    reports: Kept<Spot, Arc<Report>>,
    names: Kept<(Spot, &'static str), String>,
    /// One name after the other; when the last one was asked for.
    turn: tokio::sync::Mutex<Option<Instant>>,
}

fn kept<K: Eq + std::hash::Hash, V: Clone>(map: &Kept<K, V>, key: &K, good: Duration, bad: Duration) -> Option<Option<V>> {
    let map = map.lock().unwrap_or_else(|e| e.into_inner());
    let (at, value) = map.get(key)?;
    (at.elapsed() < if value.is_some() { good } else { bad }).then(|| value.clone())
}

fn keep<K: Clone + Eq + std::hash::Hash, V>(map: &Kept<K, V>, max: usize, key: K, value: Option<V>) {
    let mut map = map.lock().unwrap_or_else(|e| e.into_inner());
    while map.len() >= max {
        let Some(oldest) = map.iter().min_by_key(|(_, v)| v.0).map(|(k, _)| k.clone()) else { break };
        map.remove(&oldest);
    }
    map.insert(key, (Instant::now(), value));
}

async fn get(url: &str) -> anyhow::Result<Vec<u8>> {
    // The tests ask nobody: what they need they put there with `set` and `set_name`
    if cfg!(test) { anyhow::bail!("no request in a test"); }
    tokio::time::timeout(WAIT, crate::callsign_db::http_get(url)).await.map_err(|_| anyhow::anyhow!("no answer in {} s", WAIT.as_secs()))?
}

impl Weather {
    /// The forecast for a place; `None` when it cannot be loaded.
    pub async fn report(&self, spot: Spot) -> Option<Arc<Report>> {
        if let Some(known) = kept(&self.reports, &spot, KEEP_REPORT, KEEP_FAILURE) { return known; }
        let url = format!(
            "https://api.open-meteo.com/v1/forecast?latitude={:.5}&longitude={:.5}&current=temperature_2m,weather_code\
             &daily=weather_code,temperature_2m_max,temperature_2m_min,precipitation_probability_max&forecast_days={}&timezone=auto",
            spot.lat(), spot.lon(), DAYS + 1,
        );
        let report = match get(&url).await.and_then(|b| Report::parse(&b).ok_or_else(|| anyhow::anyhow!("answer without a forecast"))) {
            Ok(r) => Some(Arc::new(r)),
            Err(e) => {
                tracing::warn!(error = %e, "weather for a radio: forecast not loaded");
                None
            }
        };
        keep(&self.reports, REPORTS_MAX, spot, report.clone());
        report
    }

    /// The name of a place in `language` (`de`, `en`); `None` when there is none or it cannot be loaded.
    pub async fn name(&self, spot: Spot, language: &'static str) -> Option<String> {
        let key = (spot, language);
        if let Some(known) = kept(&self.names, &key, KEEP_NAME, KEEP_NO_NAME) { return known; }
        let mut turn = self.turn.lock().await;
        // Another radio at the same place may have asked while this one waited
        if let Some(known) = kept(&self.names, &key, KEEP_NAME, KEEP_NO_NAME) { return known; }
        if let Some(wait) = turn.and_then(|last| NAME_GAP.checked_sub(last.elapsed())) { tokio::time::sleep(wait).await; }
        let url = format!("https://nominatim.openstreetmap.org/reverse?lat={:.5}&lon={:.5}&format=jsonv2&zoom=13&accept-language={language}", spot.lat(), spot.lon());
        // Counted from the start of the request, so that one that is given up counts as well
        *turn = Some(Instant::now());
        let name = match get(&url).await {
            Ok(b) => place_name(&b),
            Err(e) => {
                tracing::warn!(error = %e, "weather for a radio: name of the place not loaded");
                None
            }
        };
        keep(&self.names, NAMES_MAX, key, name.clone());
        name
    }

    /// For tests: what is known about a place without asking for it.
    #[cfg(test)]
    pub fn set(&self, spot: Spot, report: Option<Report>) { keep(&self.reports, REPORTS_MAX, spot, report.map(Arc::new)); }
    #[cfg(test)]
    pub fn set_name(&self, spot: Spot, language: &'static str, name: Option<&str>) { keep(&self.names, NAMES_MAX, (spot, language), name.map(str::to_owned)); }
}

/// An answer of Open-Meteo, as it came for a place in a lab.
#[cfg(test)]
pub const ANSWER: &str = r#"{"latitude":48.2,"longitude":16.36,"generationtime_ms":0.28,"utc_offset_seconds":3600,"timezone":"Europe/Vienna","timezone_abbreviation":"GMT+1","elevation":194.0,
    "current_units":{"time":"iso8601","interval":"seconds","temperature_2m":"°C","weather_code":"wmo code"},
    "current":{"time":"2026-12-25T03:00","interval":900,"temperature_2m":7.5,"weather_code":61},
    "daily_units":{"time":"iso8601","weather_code":"wmo code","temperature_2m_max":"°C","temperature_2m_min":"°C","precipitation_probability_max":"%"},
    "daily":{"time":["2026-12-25","2026-12-26","2026-12-27","2026-12-28","2026-12-29"],"weather_code":[61,3,71,2,0],
    "temperature_2m_max":[9.4,7.8,-0.4,7.4,9.3],"temperature_2m_min":[5.4,3.6,-10.2,3.7,3.8],"precipitation_probability_max":[58,20,100,null,8]}}"#;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_answer_of_the_forecast_is_read() {
        let r = Report::parse(ANSWER.as_bytes()).unwrap();
        assert_eq!(r.now, Some((7.5, Sky::Rain)));
        assert_eq!(r.days.len(), DAYS + 1);
        assert_eq!(r.days[0], Day { date: "2026-12-25".parse().unwrap(), sky: Sky::Rain, high: 9.4, low: 5.4, rain: Some(58) });
        assert_eq!((r.days[2].sky, r.days[2].low, r.days[2].rain), (Sky::Snow, -10.2, Some(100)));
        // A model that does not say how likely rain is
        assert_eq!((r.days[3].sky, r.days[3].rain), (Sky::PartlyCloudy, None));
        // No days, no forecast; an error of the service is none either
        assert_eq!(Report::parse(br#"{"current":{"temperature_2m":1.0,"weather_code":0},"daily":{"time":[],"weather_code":[],"temperature_2m_max":[],"temperature_2m_min":[]}}"#), None);
        assert_eq!(Report::parse(br#"{"error":true,"reason":"Latitude must be in range of -90 to 90"}"#), None);
        assert_eq!(Report::parse(b"<html>"), None);
        // A day without its temperatures ends the list; without the weather of now the days still count
        let r = Report::parse(br#"{"daily":{"time":["2026-12-25","2026-12-26","2026-12-27"],"weather_code":[1,null,3],"temperature_2m_max":[1.0,2.0,null],"temperature_2m_min":[0.0,1.0,2.0]}}"#).unwrap();
        assert_eq!((r.now, r.days.len(), r.days[1].sky), (None, 2, Sky::Unknown));
    }

    #[test]
    fn every_code_of_the_forecast_has_a_sky_and_a_symbol() {
        for (codes, sky, icon) in [
            (&[0][..], Sky::Clear, "sun"), (&[1], Sky::MostlyClear, "sun"), (&[2], Sky::PartlyCloudy, "fair"), (&[3], Sky::Overcast, "cloud"), (&[45, 48], Sky::Fog, "fog"),
            (&[51, 53, 55], Sky::Drizzle, "rain"), (&[56, 57], Sky::FreezingDrizzle, "rain"), (&[61, 63, 65], Sky::Rain, "rain"), (&[66, 67], Sky::FreezingRain, "rain"),
            (&[71, 73, 75, 77], Sky::Snow, "snow"), (&[80, 81, 82], Sky::Showers, "rain"), (&[85, 86], Sky::SnowShowers, "snow"), (&[95, 96, 97, 99], Sky::Storm, "storm"),
            (&[4, 100], Sky::Unknown, "cloud"),
        ] {
            for code in codes { assert_eq!((Sky::of(*code), Sky::of(*code).icon()), (sky, icon), "{code}"); }
        }
        for sky in [Sky::Clear, Sky::Fog, Sky::Storm, Sky::Unknown] { assert!(SKY_FILES.iter().any(|(name, png)| *name == sky.icon() && png.starts_with(b"\x89PNG")), "{sky:?}"); }
        assert_eq!((Sky::Clear.word(), Sky::Unknown.word()), (0, 13));
    }

    /// What leaves the server is a node of the grid: never further from the place than the grid allows, and the
    /// same for every place around it.
    #[test]
    fn a_place_is_rounded_to_the_grid_of_the_accuracy() {
        let far = |a: Spot, lat: f64, lon: f64| crate::fleet_bulk::distance_km((a.lat(), a.lon()), (lat, lon)) * 1000.0;
        for (lat, lon) in [(48.20849, 16.37208), (-33.86785, 151.20732), (64.14667, -21.94), (0.0002, 0.0002)] {
            for accuracy in ACCURACIES {
                let spot = Spot::at(lat, lon, accuracy).unwrap();
                // Half a cell in both directions is the furthest a place is from its node
                let most = f64::from(accuracy) * 0.5 * std::f64::consts::SQRT_2 + 3.0;
                assert!(far(spot, lat, lon) <= most, "{lat} {lon} {accuracy}: {} m", far(spot, lat, lon));
                // 20 m on it is the same node or the next one. The row above is shifted by up to half a cell.
                let near = Spot::at(lat + 0.00018, lon, accuracy).unwrap();
                assert!(far(near, spot.lat(), spot.lon()) <= f64::from(accuracy) * 1.2 + 3.0, "{lat} {lon} {accuracy}");
            }
        }
        // With 1 km two places 220 m apart in one cell ask for the same node, with 100 m they do not
        assert_eq!(Spot::at(48.2085, 16.3740, 1000), Spot::at(48.2100, 16.3760, 1000));
        assert_ne!(Spot::at(48.2085, 16.3740, 100), Spot::at(48.2100, 16.3760, 100));
        // The node has no more digits than the grid needs
        let spot = Spot::at(48.20849, 16.37208, 500).unwrap();
        assert!((spot.lat() - 48.20849).abs() > 1e-4 || (spot.lon() - 16.37208).abs() > 1e-4, "{spot:?}");
        // No place, no node; no other grid
        assert_eq!(Spot::at(91.0, 0.0, 500), None);
        assert_eq!(Spot::at(48.0, 16.0, 250), None);
        assert_eq!(Spot::at(f64::NAN, 16.0, 500), None);
    }

    #[test]
    fn the_name_of_a_place_is_its_town_and_its_part() {
        let name = |address: &str| place_name(format!(r#"{{"name":"x","display_name":"x","address":{address}}}"#).as_bytes());
        assert_eq!(name(r#"{"suburb":"Innere Stadt","city_district":"Innere Stadt","city":"Wien","country":"Österreich"}"#).as_deref(), Some("Wien, Innere Stadt"));
        assert_eq!(name(r#"{"village":"Musterdorf","municipality":"Gemeinde Musterdorf","county":"Bezirk Muster","state":"Land"}"#).as_deref(), Some("Musterdorf"));
        assert_eq!(name(r#"{"city":"Wien","suburb":"Wien"}"#).as_deref(), Some("Wien"));
        assert_eq!(name(r#"{"county":"Bezirk Muster","state":"Land"}"#).as_deref(), Some("Bezirk Muster"));
        // Too long with its part: the town alone
        assert_eq!(name(r#"{"town":"Sankt Musterstadt an der Langen Ache","suburb":"Unterlangenache"}"#).as_deref(), Some("Sankt Musterstadt an der Langen Ache"));
        // The sea has no name, an error of the service has none
        assert_eq!(name(r#"{"country":"Land"}"#), None);
        assert_eq!(place_name(br#"{"error":"Unable to geocode"}"#), None);
    }

    #[tokio::test]
    async fn what_is_known_is_not_asked_for_again() {
        let weather = Weather::default();
        let spot = Spot::at(48.2085, 16.3721, 500).unwrap();
        weather.set(spot, Report::parse(ANSWER.as_bytes()));
        weather.set_name(spot, "de", Some("Wien, Innere Stadt"));
        assert_eq!(weather.report(spot).await.unwrap().days.len(), DAYS + 1);
        assert_eq!(weather.name(spot, "de").await.as_deref(), Some("Wien, Innere Stadt"));
        // A failure is kept too, for a short while
        let other = Spot::at(47.0, 15.0, 500).unwrap();
        weather.set(other, None);
        weather.set_name(other, "en", None);
        assert_eq!(weather.report(other).await, None);
        assert_eq!(weather.name(other, "en").await, None);
    }
}
