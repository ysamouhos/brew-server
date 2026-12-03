//! Time schedule of a talkgroup pool: the weekly windows in which a pool
//! with a schedule switches. Outside its windows such a pool is paused, as
//! if switched off, and comes back by itself (see `pools::schedule_tick`).
//! Times are wall-clock times of the pool's time zone (IANA name, with
//! daylight saving); the zone data is built in.

use jiff::{Timestamp, Zoned, civil, tz::TimeZone};
use serde::{Deserialize, Serialize};

/// Most windows a pool may have.
pub const MAX_WINDOWS: usize = 32;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Day { Mon, Tue, Wed, Thu, Fri, Sat, Sun }

impl Day {
    /// Monday = 0.
    fn index(self) -> i8 { self as i8 }
}

/// One window: on the days in `days` (none = every day) from `from` to `to`
/// (`HH:MM`, 24 h). `to` at or before `from` ends on the next day; equal
/// times are 24 hours.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct PoolWindow {
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub days: Vec<Day>,
    pub from: String,
    pub to: String,
}

impl Default for PoolWindow {
    fn default() -> Self { Self { days: Vec::new(), from: "00:00".into(), to: "00:00".into() } }
}

/// `HH:MM` as minutes of the day.
fn minutes(s: &str) -> Option<i16> {
    let (h, m) = s.trim().split_once(':')?;
    if h.is_empty() || h.len() > 2 || m.len() != 2 { return None; }
    let (h, m): (i16, i16) = (h.parse().ok()?, m.parse().ok()?);
    (0..24).contains(&h).then_some(())?;
    (0..60).contains(&m).then_some(h * 60 + m)
}

impl PoolWindow {
    fn on_day(&self, day: i8) -> bool { self.days.is_empty() || self.days.iter().any(|d| d.index() == day) }

    /// Whether the window is open on weekday `day` (Monday = 0) at minute
    /// `m` of the day.
    fn open(&self, day: i8, m: i16) -> bool {
        let (Some(f), Some(t)) = (minutes(&self.from), minutes(&self.to)) else { return false };
        if f < t { return self.on_day(day) && (f..t).contains(&m); }
        (self.on_day(day) && m >= f) || (self.on_day((day + 6) % 7) && m < t)
    }
}

/// The zone of a schedule; empty = UTC.
pub fn zone(name: &str) -> Result<TimeZone, String> {
    let name = name.trim();
    if name.is_empty() { return Ok(TimeZone::UTC); }
    TimeZone::get(name).map_err(|_| format!("'{name}' is not a known time zone (use a name like Europe/Vienna)"))
}

/// Checks the schedule of the pool called `name`.
pub fn validate(name: &str, timezone: &str, windows: &[PoolWindow]) -> Result<(), String> {
    if windows.len() > MAX_WINDOWS { return Err(format!("pool '{name}' has more than {MAX_WINDOWS} time windows")); }
    if !windows.is_empty() || !timezone.trim().is_empty() { zone(timezone).map_err(|e| format!("pool '{name}': {e}"))?; }
    for w in windows {
        if minutes(&w.from).is_none() || minutes(&w.to).is_none() {
            return Err(format!("pool '{name}': a time window needs its times as HH:MM (00:00 to 23:59), not '{}' to '{}'", w.from, w.to));
        }
        let mut days = w.days.clone();
        days.sort_by_key(|d| d.index());
        days.dedup();
        if days.len() != w.days.len() { return Err(format!("pool '{name}': a time window lists a day twice")); }
    }
    Ok(())
}

fn open_in(windows: &[PoolWindow], z: &Zoned) -> bool {
    let (day, m) = (z.weekday().to_monday_zero_offset(), i16::from(z.hour()) * 60 + i16::from(z.minute()));
    windows.iter().any(|w| w.open(day, m))
}

/// Whether a pool with these windows switches at `at`. No windows = always.
/// An unknown zone (cannot be saved from the dashboard) counts as UTC.
pub fn open_at(timezone: &str, windows: &[PoolWindow], at: Timestamp) -> bool {
    if windows.is_empty() { return true; }
    open_in(windows, &at.to_zoned(zone(timezone).unwrap_or(TimeZone::UTC)))
}

/// When the schedule next opens or closes after `at` (looked for up to eight
/// days ahead); `None` without windows or when it never changes.
pub fn next_change(timezone: &str, windows: &[PoolWindow], at: Timestamp) -> Option<Timestamp> {
    if windows.is_empty() { return None; }
    let tz = zone(timezone).unwrap_or(TimeZone::UTC);
    let now = at.to_zoned(tz.clone());
    let open = open_in(windows, &now);
    let mut edges: Vec<Timestamp> = Vec::new();
    for d in 0..=8i64 {
        let Ok(date) = now.date().checked_add(jiff::Span::new().days(d)) else { continue };
        for w in windows {
            for t in [&w.from, &w.to] {
                let Some(m) = minutes(t) else { continue };
                let Ok(time) = civil::Time::new((m / 60) as i8, (m % 60) as i8, 0, 0) else { continue };
                if let Ok(z) = date.to_datetime(time).to_zoned(tz.clone()) { edges.push(z.timestamp()); }
            }
        }
    }
    edges.sort();
    edges.into_iter().filter(|e| *e > at).find(|e| open_in(windows, &e.to_zoned(tz.clone())) != open)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn win(days: &[Day], from: &str, to: &str) -> PoolWindow { PoolWindow { days: days.to_vec(), from: from.into(), to: to.into() } }
    fn at(s: &str) -> Timestamp { s.parse().unwrap() }

    #[test]
    fn weekly_window_opens_only_on_its_day_and_time() {
        // 2026-12-02 is a Wednesday; Vienna is UTC+1 in winter.
        let w = [win(&[Day::Wed], "20:00", "21:00")];
        assert!(!open_at("Europe/Vienna", &w, at("2026-12-02T18:59:59Z")));
        assert!(open_at("Europe/Vienna", &w, at("2026-12-02T19:00:00Z")));
        assert!(open_at("Europe/Vienna", &w, at("2026-12-02T19:59:59Z")));
        assert!(!open_at("Europe/Vienna", &w, at("2026-12-02T20:00:00Z")));
        assert!(!open_at("Europe/Vienna", &w, at("2026-12-03T19:30:00Z")), "Thursday");
    }

    #[test]
    fn window_follows_daylight_saving_time() {
        // 2026-07-01 is a Wednesday; Vienna is UTC+2 in summer.
        let w = [win(&[Day::Wed], "20:00", "21:00")];
        assert!(open_at("Europe/Vienna", &w, at("2026-07-01T18:30:00Z")));
        assert!(!open_at("Europe/Vienna", &w, at("2026-07-01T19:30:00Z")));
        assert!(open_at("", &w, at("2026-07-01T20:30:00Z")), "no zone = UTC");
    }

    #[test]
    fn window_over_midnight_belongs_to_the_day_it_starts_on() {
        let w = [win(&[Day::Fri], "22:00", "02:00")];
        assert!(open_at("", &w, at("2026-12-04T23:00:00Z")), "Friday evening");
        assert!(open_at("", &w, at("2026-12-05T01:59:00Z")), "Saturday early");
        assert!(!open_at("", &w, at("2026-12-05T02:00:00Z")));
        assert!(!open_at("", &w, at("2026-12-04T01:00:00Z")), "Friday early belongs to Thursday");
        assert!(!open_at("", &w, at("2026-12-05T23:00:00Z")), "Saturday evening");
    }

    #[test]
    fn no_days_means_every_day_and_no_windows_means_always() {
        let w = [win(&[], "08:00", "16:00")];
        for d in 1..=7 { assert!(open_at("", &w, at(&format!("2026-12-0{d}T12:00:00Z")))); }
        assert!(!open_at("", &w, at("2026-12-01T07:00:00Z")));
        assert!(open_at("", &[], at("2026-12-01T07:00:00Z")));
        assert!(open_at("", &[win(&[Day::Mon], "06:00", "06:00")], at("2026-12-01T05:00:00Z")), "equal times: 24 hours from Monday 06:00");
        assert!(!open_at("", &[win(&[Day::Mon], "06:00", "06:00")], at("2026-12-01T06:00:00Z")));
    }

    #[test]
    fn next_change_is_the_next_opening_or_closing() {
        let w = [win(&[Day::Wed], "20:00", "21:00")];
        assert_eq!(next_change("Europe/Vienna", &w, at("2026-12-01T10:00:00Z")), Some(at("2026-12-02T19:00:00Z")));
        assert_eq!(next_change("Europe/Vienna", &w, at("2026-12-02T19:10:00Z")), Some(at("2026-12-02T20:00:00Z")));
        assert_eq!(next_change("Europe/Vienna", &w, at("2026-12-02T20:00:00Z")), Some(at("2026-12-09T19:00:00Z")));
        // Two windows that touch are one stretch.
        let w = [win(&[], "08:00", "12:00"), win(&[], "12:00", "16:00")];
        assert_eq!(next_change("", &w, at("2026-12-01T09:00:00Z")), Some(at("2026-12-01T16:00:00Z")));
        assert_eq!(next_change("", &[win(&[], "00:00", "00:00")], at("2026-12-01T09:00:00Z")), None, "always open");
        assert_eq!(next_change("", &[], at("2026-12-01T09:00:00Z")), None);
    }

    #[test]
    fn validation_names_what_is_wrong() {
        assert!(validate("A", "Europe/Vienna", &[win(&[Day::Wed], "20:00", "21:00")]).is_ok());
        assert!(validate("A", "", &[]).is_ok());
        assert!(validate("A", "Mars/Olympus", &[win(&[], "20:00", "21:00")]).unwrap_err().contains("time zone"));
        assert!(validate("A", "", &[win(&[], "24:00", "21:00")]).unwrap_err().contains("HH:MM"));
        assert!(validate("A", "", &[win(&[], "8", "21:00")]).unwrap_err().contains("HH:MM"));
        assert!(validate("A", "", &[win(&[Day::Wed, Day::Wed], "20:00", "21:00")]).unwrap_err().contains("twice"));
    }

    #[test]
    fn window_is_written_as_readable_toml() {
        #[derive(Serialize, Deserialize)]
        struct T { schedule: Vec<PoolWindow> }
        let s = toml::to_string(&T { schedule: vec![win(&[Day::Wed, Day::Sun], "20:00", "21:00")] }).unwrap();
        assert!(s.contains("days = [\"wed\", \"sun\"]") && s.contains("from = \"20:00\""), "{s}");
        let back: T = toml::from_str(&s).unwrap();
        assert_eq!(back.schedule[0].days, vec![Day::Wed, Day::Sun]);
    }
}
