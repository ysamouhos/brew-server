//! The looks of the WAP pages (`look` in `[wap]`).
//!
//! `text` is what every station passes on: text, links and small pictures, which the station cuts
//! into answers for the radio itself. `colours` and `icons` are pages built for the browser of a
//! radio, with a style sheet. A station that passes such a page on as it is says so with the room of
//! one answer in `X-Brew-Wap-Room`. The page is then made to fit that room (what is longer comes in
//! parts with a way to the next one) and marked with `X-Brew-Wap-Page: ready`. Every other station
//! gets `text`, so an older one shows the pages as before.
//!
//! The room counts the style sheet and the content as the station sends them: ASCII with numeric
//! entities, and [`ADDRESS_OCTETS`] for the address of each link and picture, which the station
//! replaces by a short path of its own. What a radio really draws of a look is up to its browser:
//! each look still reads well as plain text.
//!
//! The style sheet keeps to what the browser of a Motorola MTP6650 (UP.Browser 6.3) draws: the
//! background of a block and of `<b>`, borders and the number keys. That browser leaves the colour,
//! the weight and the size of the text as they are, so every background is a light one.

use crate::dashboard::html_escape as esc;
use serde::{Deserialize, Serialize};
use std::fmt::Write;

/// Set by a station that passes on a page built for the radio: octets of one answer for the style sheet and the content.
pub const ROOM_HEADER: &str = "X-Brew-Wap-Room";
/// Marks such a page.
pub const PAGE_HEADER: &str = "X-Brew-Wap-Page";
pub const PAGE_READY: &str = "ready";
/// Of the path a station gives a link or a picture: `/u/` and eight hex digits.
pub const ADDRESS_OCTETS: usize = 11;
/// With less room a menu would come in many small parts: such a station gets `text`.
pub const ROOM_MIN: usize = 900;
/// What a station names for a radio that takes answers of 1400 octets. For the preview on the dashboard.
pub const ROOM_PREVIEW: usize = 1324;
/// Left free of the room.
const SPARE: usize = 16;
/// Entries of one part in `colours`: each has a number key.
const ENTRIES_MAX: usize = 9;
/// First part of the address of the symbols, below the menu.
pub const ICONS: &str = "_i";
/// Below [`ICONS`]: the symbols of the titles.
pub const BAND_ICONS: &str = "t";
/// The colour of the title band.
const BAND: &str = "#9cf";
/// In the title band of the menu.
pub const MENU_ICON: &str = "stations";

/// For [`Look::Icons`] and the titles: name and PNG of 16 x 16 pixels.
pub const ICON_FILES: [(&str, &[u8]); 10] = [
    ("stations", include_bytes!("../assets/wap/icons/stations.png")),
    ("radios", include_bytes!("../assets/wap/icons/radios.png")),
    ("positions", include_bytes!("../assets/wap/icons/positions.png")),
    ("networks", include_bytes!("../assets/wap/icons/networks.png")),
    ("pictures", include_bytes!("../assets/wap/icons/pictures.png")),
    ("page", include_bytes!("../assets/wap/icons/page.png")),
    ("link", include_bytes!("../assets/wap/icons/link.png")),
    ("language", include_bytes!("../assets/wap/icons/language.png")),
    ("map", include_bytes!("../assets/wap/icons/map.png")),
    ("back", include_bytes!("../assets/wap/icons/back.png")),
];

/// The same symbols on the colour of the title band, for the titles: a radio draws a symbol with its own background.
pub const BAND_FILES: [(&str, &[u8]); 10] = [
    ("stations", include_bytes!("../assets/wap/icons/band/stations.png")),
    ("radios", include_bytes!("../assets/wap/icons/band/radios.png")),
    ("positions", include_bytes!("../assets/wap/icons/band/positions.png")),
    ("networks", include_bytes!("../assets/wap/icons/band/networks.png")),
    ("pictures", include_bytes!("../assets/wap/icons/band/pictures.png")),
    ("page", include_bytes!("../assets/wap/icons/band/page.png")),
    ("link", include_bytes!("../assets/wap/icons/band/link.png")),
    ("language", include_bytes!("../assets/wap/icons/band/language.png")),
    ("map", include_bytes!("../assets/wap/icons/band/map.png")),
    ("back", include_bytes!("../assets/wap/icons/band/back.png")),
];

/// `look` in `[wap]`: `text`, `colours` (title band, lines, number keys on yellow) or `icons` (title band, a symbol in front of each entry).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Look {
    #[default]
    Text,
    Colours,
    Icons,
}

/// What a page is made of. `to` and `src` are addresses as in the page of look `text`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Row {
    /// The name of the page. `more`: how many entries it has, or where it is in its list. `before` and
    /// `after`: the ways to its neighbours there.
    Title { name: String, more: String, icon: &'static str, before: Option<String>, after: Option<String> },
    /// A way on, and what is behind it. `on`: a switch that is on or off, in the words of `more`.
    Entry { to: String, name: String, more: String, icon: &'static str, on: Option<bool> },
    /// A value with its name. `plain`: the lines of it in a look without names.
    Field { label: String, value: Vec<String>, plain: Vec<String> },
    Picture { label: String, src: String },
    /// Ways on one line. The one without an address is where the radio is.
    Ways(Vec<(Option<String>, String)>),
    /// The ways back, at the end of the page.
    Foot(Vec<(String, String)>),
}

impl Row {
    pub fn text(line: impl Into<String>) -> Self {
        let line = line.into();
        Row::Field { label: String::new(), value: vec![line.clone()], plain: vec![line] }
    }
}

/// How a page is dressed for the station that asks.
#[derive(Debug, Clone, Default)]
pub struct Dress {
    pub look: Look,
    /// From [`ROOM_HEADER`]; 0: the station passes on text.
    pub room: usize,
    /// Address of the menu without a language, for the symbols.
    pub menu: String,
    /// Address of the page, for its parts `<own>/~<n>`.
    pub own: String,
    /// What follows the address of a part: `?` and a stamp where every address has to be new.
    pub query: String,
    pub part: usize,
}

/// HTML text in ASCII, as a station sends it: other characters as numeric entities.
pub fn asc(text: &str) -> String {
    let mut out = String::new();
    for c in esc(text).chars() {
        if c.is_ascii() { out.push(c) } else { let _ = write!(out, "&#{};", c as u32); }
    }
    out
}

/// Octets of `markup` at the radio: each address counts [`ADDRESS_OCTETS`].
pub fn wire(markup: &str) -> usize {
    let mut octets = markup.len();
    for start in ["href=\"", "src=\""] {
        for (at, _) in markup.match_indices(start) {
            let address = markup[at + start.len()..].find('"').unwrap_or(0);
            octets = octets + ADDRESS_OCTETS - address;
        }
    }
    octets
}

/// The style sheet: only the rules a page uses. Nothing floats: on a display of 14 characters what does not fit
/// beside a name would land in the line of the next entry.
#[derive(Default, Clone, Copy)]
struct Rules { lines: bool, shade: bool, keys: bool, on: bool }

impl Rules {
    fn sheet(&self) -> String {
        let mut css = format!(".t{{background-color:{BAND};border-bottom:2px solid #249;padding:1px 2px}}");
        for (used, rule) in [
            (self.lines, "p{margin:0;border-bottom:1px solid #99b}"),
            (self.shade, ".o{background-color:#def}"),
            (self.keys, "b{background-color:#fc0;padding:0 3px}"),
            (self.on, ".g{background-color:#9d9}"),
        ] {
            if used { css.push_str(rule); }
        }
        css
    }
}

/// What is counted on while a page is written: the number key of the next entry, its lines, the rules it uses.
#[derive(Default)]
struct Pen { key: u8, lines: usize, rules: Rules }

impl Pen {
    /// For the size of a row wherever it lands: with a number key and shaded.
    fn widest() -> Self { Self { key: 1, lines: 1, rules: Rules::default() } }
}

impl Dress {
    /// Whether the page goes out in a look of its own: the station passes it on and has the room.
    pub fn is_ready(&self) -> bool { self.look != Look::Text && self.room >= ROOM_MIN }

    fn icon(&self, name: &str) -> String {
        if name.is_empty() { String::new() } else { format!("<img alt=\"\" src=\"{}/{ICONS}/{name}.png\"/> ", esc(&self.menu)) }
    }

    /// The symbol of a title, on the colour of its band.
    fn band_icon(&self, name: &str) -> String { self.icon(name).replacen(&format!("/{ICONS}/"), &format!("/{ICONS}/{BAND_ICONS}/"), 1) }

    fn link(to: &str, name: &str, attributes: &str) -> String { format!("<a{attributes} href=\"{}\">{}</a>", esc(to), asc(name)) }

    /// A line of the page. In `colours` it has a rule below it, and every second one is shaded.
    fn line(&self, inner: String, pen: &mut Pen) -> String {
        if self.look != Look::Colours { return format!("{inner}<br/>"); }
        pen.rules.lines = true;
        pen.lines += 1;
        if pen.lines % 2 == 1 { return format!("<p>{inner}</p>"); }
        pen.rules.shade = true;
        format!("<p class=\"o\">{inner}</p>")
    }

    fn row(&self, row: &Row, pen: &mut Pen) -> String {
        let colours = self.look == Look::Colours;
        match row {
            Row::Title { name, more, icon, before, after } => {
                let way = |to: &Option<String>, sign: &str| to.as_ref().map(|to| format!("<a href=\"{}\">{sign}</a>", esc(to)));
                let parts = [way(before, "&lt;"), Some(asc(name)), way(after, "&gt;"), Some(asc(more)).filter(|m| !m.is_empty())];
                format!("<div class=\"t\">{}{}</div>", self.band_icon(icon), parts.into_iter().flatten().collect::<Vec<_>>().join(" "))
            }
            Row::Entry { to, name, more, on, .. } if colours => {
                let (number, attributes) = match pen.key {
                    k @ 1..=9 => { pen.key += 1; pen.rules.keys = true; (format!("<b>{k}</b> "), format!(" accesskey=\"{k}\"")) }
                    _ => Default::default(),
                };
                let more = match (more.is_empty(), on) {
                    (true, _) => String::new(),
                    (false, Some(true)) => { pen.rules.on = true; format!(" <b class=\"g\">{}</b>", asc(more)) }
                    (false, _) => format!(" {}", asc(more)),
                };
                self.line(format!("{number}{}{more}", Self::link(to, name, &attributes)), pen)
            }
            Row::Entry { to, name, more, icon, .. } => {
                self.line(format!("{}{}{}{}", self.icon(icon), Self::link(to, name, ""), if more.is_empty() { "" } else { " " }, asc(more)), pen)
            }
            Row::Field { label, value, .. } if colours => {
                let value = value.iter().map(|v| asc(v)).collect::<Vec<_>>().join("<br/>");
                if label.is_empty() { return self.line(value, pen); }
                // The name on a shaded band, the value below it: the line after it is not shaded.
                (pen.rules.lines, pen.rules.shade, pen.lines) = (true, true, 0);
                format!("<div class=\"o\">{}</div><p>{value}</p>", asc(label))
            }
            Row::Field { plain, .. } => plain.iter().map(|p| format!("{}<br/>", asc(p))).collect(),
            Row::Picture { label, src } => {
                format!("{}<img alt=\"\" src=\"{}\"/><br/>", if label.is_empty() { String::new() } else { format!("{}<br/>", asc(label)) }, esc(src))
            }
            Row::Ways(ways) => {
                let ways: Vec<String> = ways.iter().map(|(to, name)| to.as_ref().map_or_else(|| asc(name), |to| Self::link(to, name, ""))).collect();
                self.line(ways.join(" "), pen)
            }
            // The last line of the page: in `colours` key 0 goes back, else a symbol stands in front of the way back.
            Row::Foot(ways) => {
                let mut links: Vec<String> = ways.iter().map(|(to, name)| Self::link(to, name, "")).collect();
                match (colours, ways.first(), links.first_mut()) {
                    (true, Some((to, name)), Some(first)) => { pen.rules.keys = true; *first = format!("<b>0</b> {}", Self::link(to, name, " accesskey=\"0\"")); }
                    (false, _, Some(first)) => *first = format!("{}{first}", self.icon("back")),
                    _ => {}
                }
                if colours { self.line(links.join(" | "), pen) } else { links.join(" | ") }
            }
        }
    }

    /// The way to the parts before and after part `at` of `of`.
    fn parts(&self, at: usize, of: usize, pen: &mut Pen) -> String {
        let to = |part: usize| format!("{}{}{}", esc(&self.own), if part == 0 { String::new() } else { format!("/~{part}") }, esc(&self.query));
        let before = (at > 0).then(|| format!("<a href=\"{}\">&lt;</a> ", to(at - 1))).unwrap_or_default();
        let after = (at + 1 < of).then(|| format!(" <a href=\"{}\">&gt;</a>", to(at + 1))).unwrap_or_default();
        self.line(format!("{before}{}/{of}{after}", at + 1), pen)
    }

    /// Style sheet and content of the page in its look, cut to the room. `None`: the page goes out as text.
    pub fn page(&self, rows: &[Row]) -> Option<(String, String)> {
        if !self.is_ready() { return None; }
        let (head, rest) = match rows.split_first() { Some((t @ Row::Title { .. }, rest)) => (Some(t), rest), _ => (None, rows) };
        let (foot, middle) = match rest.split_last() { Some((f @ Row::Foot(_), middle)) => (Some(f), middle), _ => (None, rest) };
        // What every part has around its rows: the rules of the whole page, its name and the ways back.
        let mut all = Pen::widest();
        for row in rows { self.row(row, &mut all); }
        // A part in the middle has a way to both sides.
        let between = wire(&self.parts(97, 99, &mut all));
        let around: usize = head.iter().chain(foot.iter()).map(|r| wire(&self.row(r, &mut Pen::widest()))).sum();
        let fixed = all.rules.sheet().len() + around + SPARE;
        let entries_max = if self.look == Look::Colours { ENTRIES_MAX } else { usize::MAX };
        let cut = |room: usize| {
            let mut parts: Vec<Vec<&Row>> = vec![Vec::new()];
            let (mut octets, mut entries) = (0, 0);
            for row in middle {
                let is_entry = matches!(row, Row::Entry { .. });
                let size = wire(&self.row(row, &mut Pen::widest()));
                let full = octets + size > room || (is_entry && entries == entries_max);
                if full && !parts.last().is_some_and(Vec::is_empty) {
                    parts.push(Vec::new());
                    (octets, entries) = (0, 0);
                }
                parts.last_mut().expect("there is always one").push(row);
                octets += size;
                entries += is_entry as usize;
            }
            parts
        };
        let mut parts = cut(self.room.saturating_sub(fixed));
        if parts.len() > 1 { parts = cut(self.room.saturating_sub(fixed + between)); }
        let at = self.part.min(parts.len() - 1);
        let (mut pen, mut body) = (Pen { key: 1, ..Default::default() }, String::new());
        if let Some(head) = head { body.push_str(&self.row(head, &mut pen)); }
        for row in &parts[at] { body.push_str(&self.row(row, &mut pen)); }
        if parts.len() > 1 { body.push_str(&self.parts(at, parts.len(), &mut pen)); }
        if let Some(foot) = foot { body.push_str(&self.row(foot, &mut pen)); }
        Some((pen.rules.sheet(), body))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dress(look: Look, room: usize) -> Dress { Dress { look, room, menu: "/brew/wap".into(), own: "/brew/wap/list".into(), query: String::new(), part: 0 } }
    fn entry(n: usize) -> Row { Row::Entry { to: format!("/brew/wap/list/{n}"), name: format!("Station {n}"), more: format!("{n} km"), icon: "stations", on: None } }
    fn list(entries: usize) -> Vec<Row> {
        let title = Row::Title { name: "Stationen".into(), more: entries.to_string(), icon: "stations", before: None, after: None };
        let foot = Row::Foot(vec![("/brew/wap".into(), "Zurück".into())]);
        std::iter::once(title).chain((1..=entries).map(entry)).chain([foot]).collect()
    }

    #[test]
    fn text_and_a_station_without_room_get_no_look() {
        assert!(dress(Look::Text, ROOM_PREVIEW).page(&list(3)).is_none());
        for look in [Look::Colours, Look::Icons] {
            assert!(dress(look, 0).page(&list(3)).is_none(), "an older station names no room");
            assert!(dress(look, ROOM_MIN - 1).page(&list(3)).is_none());
            assert!(dress(look, ROOM_MIN).page(&list(3)).is_some());
        }
    }

    #[test]
    fn address_counts_what_the_station_puts_there() {
        assert_eq!(wire("<a href=\"/brew/wap/stations\">x</a>"), "<a href=\"/u/12345678\">x</a>".len());
        assert_eq!(wire("<img alt=\"\" src=\"/brew/wap/_i/map.png\"/>"), "<img alt=\"\" src=\"/u/12345678\"/>".len());
        assert_eq!(wire("<a href=\"/a\">x</a>"), "<a href=\"/u/12345678\">x</a>".len(), "also a shorter one");
        assert_eq!(wire("<p>text</p>"), 11);
    }

    #[test]
    fn colours_number_the_entries_and_icons_draw_them() {
        let (style, body) = dress(Look::Colours, ROOM_PREVIEW).page(&list(3)).unwrap();
        assert!(body.starts_with("<div class=\"t\"><img alt=\"\" src=\"/brew/wap/_i/t/stations.png\"/> Stationen 3</div>"), "the symbol of a title is the one on the colour of the band: {body}");
        assert!(body.contains("<p><b>1</b> <a accesskey=\"1\" href=\"/brew/wap/list/1\">Station 1</a> 1 km</p>"), "{body}");
        assert!(body.contains("<p class=\"o\"><b>2</b> <a accesskey=\"2\" href=\"/brew/wap/list/2\">Station 2</a> 2 km</p>"), "every second line is shaded: {body}");
        assert!(body.ends_with("<b>0</b> <a accesskey=\"0\" href=\"/brew/wap\">Zur&#252;ck</a></p>"), "{body}");
        for rule in [".t{", "p{", ".o{", "b{"] { assert!(style.contains(rule), "{rule} in {style}"); }
        assert!(!style.contains(".g{"), "only the rules the page uses: {style}");
        let (style, body) = dress(Look::Icons, ROOM_PREVIEW).page(&list(3)).unwrap();
        assert!(body.contains("<img alt=\"\" src=\"/brew/wap/_i/stations.png\"/> <a href=\"/brew/wap/list/1\">Station 1</a> 1 km<br/>"), "{body}");
        assert!(body.ends_with("<img alt=\"\" src=\"/brew/wap/_i/back.png\"/> <a href=\"/brew/wap\">Zur&#252;ck</a>"), "{body}");
        assert!(!body.contains("accesskey") && !body.contains("<p"), "{body}");
        assert_eq!(style, Rules::default().sheet());
    }

    #[test]
    fn a_switch_shows_whether_it_is_on() {
        let net = |on| Row::Entry { to: "/n".into(), name: "OE".into(), more: if on { "an" } else { "aus" }.into(), icon: "networks", on: Some(on) };
        let (style, body) = dress(Look::Colours, ROOM_PREVIEW).page(&[net(true), net(false)]).unwrap();
        assert!(body.contains("</a> <b class=\"g\">an</b></p>") && body.contains("</a> aus</p>"), "{body}");
        assert!(style.contains(".g{background-color:"), "{style}");
    }

    /// The browser of an MTP6650 draws the background of a block and of `<b>` and borders. It leaves the colour, the
    /// weight and the size of the text alone, floats nothing and draws no background behind `<u>` or a link.
    #[test]
    fn the_sheet_has_only_what_a_radio_draws() {
        let all = Rules { lines: true, shade: true, keys: true, on: true }.sheet();
        for not_drawn in ["font-", "float", "text-decoration", "u{", "a{", "em{", "i{"] { assert!(!all.contains(not_drawn), "{not_drawn} in {all}"); }
        assert!(!all.replace("background-color:", "").contains("color:"), "text stays dark: {all}");
        // Dark text has to stay readable: no background is darker than the yellow of the keys.
        for (at, _) in all.match_indices("background-color:#") {
            let rgb: Vec<u32> = all[at + 18..at + 21].chars().map(|c| c.to_digit(16).unwrap() * 17).collect();
            assert!(rgb[0] * 3 + rgb[1] * 6 + rgb[2] >= 1700, "{} is too dark for dark text", &all[at..at + 21]);
        }
        for look in [Look::Colours, Look::Icons] {
            let (_, body) = dress(look, ROOM_PREVIEW).page(&list(3)).unwrap();
            for tag in ["<u>", "<em>", "<i>", "<strong>", "<small>", "class=\"w\""] { assert!(!body.contains(tag), "{tag} in {body}"); }
        }
    }

    #[test]
    fn a_value_has_its_name_above_it_in_colours_only() {
        let rows = [Row::Field { label: "Entfernung".into(), value: vec!["1,2 km".into()], plain: vec!["1,2 km von dir".into()] }, Row::text("SOS")];
        let (style, body) = dress(Look::Colours, ROOM_PREVIEW).page(&rows).unwrap();
        assert_eq!(body, "<div class=\"o\">Entfernung</div><p>1,2 km</p><p>SOS</p>");
        assert!(style.contains(".o{background-color:") && style.contains("p{margin:0;border-bottom:"), "{style}");
        let (_, body) = dress(Look::Icons, ROOM_PREVIEW).page(&rows).unwrap();
        assert_eq!(body, "1,2 km von dir<br/>SOS<br/>");
    }

    /// Every part with its style sheet fits the room the station has named, whatever the room and the length.
    #[test]
    fn long_page_comes_in_parts_that_fit_the_room() {
        for look in [Look::Colours, Look::Icons] {
            for room in [ROOM_MIN, 910, 1000, ROOM_PREVIEW, 4000] {
                for entries in [0, 1, 9, 10, 19, 40, 120] {
                    let rows = list(entries);
                    let mut seen = 0;
                    let mut at = 0;
                    loop {
                        let d = Dress { part: at, ..dress(look, room) };
                        let (style, body) = d.page(&rows).unwrap();
                        assert!(style.len() + wire(&body) <= room, "{look:?} room {room}, {entries} entries, part {at}: {} octets", style.len() + wire(&body));
                        assert!(body.starts_with("<div class=\"t\">") && body.contains(">Zur&#252;ck</a>"), "every part has the name and the way back: {body}");
                        let here = body.matches("\">Station ").count();
                        assert!(look != Look::Colours || here <= ENTRIES_MAX, "each entry of a part has a number key");
                        seen += here;
                        let next = format!("href=\"/brew/wap/list/~{}\">&gt;</a>", at + 1);
                        if !body.contains(&next) { break; }
                        assert!(here > 0, "no empty part");
                        at += 1;
                    }
                    assert_eq!(seen, entries, "{look:?} room {room}: every entry is in one part");
                    if at > 0 {
                        let last = Dress { part: at, ..dress(look, room) }.page(&rows).unwrap().1;
                        let before = if at == 1 { "href=\"/brew/wap/list\">&lt;</a>".to_owned() } else { format!("href=\"/brew/wap/list/~{}\">&lt;</a>", at - 1) };
                        assert!(last.contains(&before) && last.contains(&format!("{}/{}", at + 1, at + 1)), "{last}");
                        // A part that is not there is the last one.
                        assert_eq!(Dress { part: 9999, ..dress(look, room) }.page(&rows).unwrap().1, last);
                    }
                }
            }
        }
    }

    #[test]
    fn part_of_a_page_keeps_the_stamp_of_its_address() {
        let d = Dress { query: "?abc".into(), ..dress(Look::Colours, ROOM_MIN) };
        let (_, body) = d.page(&list(30)).unwrap();
        assert!(body.contains("href=\"/brew/wap/list/~1?abc\">&gt;</a>"), "{body}");
    }

    #[test]
    fn symbols_are_small_pictures() {
        for (name, png) in ICON_FILES.into_iter().chain(BAND_FILES) {
            assert!(png.starts_with(b"\x89PNG") && png.len() <= 300, "{name}: {} octets", png.len());
            assert!(name.bytes().all(|b| b.is_ascii_lowercase()), "{name}");
        }
    }

    /// A radio draws a symbol with its own background: in a title that is the colour of the band.
    #[test]
    fn symbols_of_the_titles_stand_on_the_colour_of_the_band() {
        let band: Vec<u8> = BAND[1..].chars().map(|c| c.to_digit(16).unwrap() as u8 * 17).collect();
        assert!(Rules::default().sheet().starts_with(&format!(".t{{background-color:{BAND};")));
        for ((name, _), (band_name, png)) in ICON_FILES.into_iter().zip(BAND_FILES) {
            assert_eq!(name, band_name, "every symbol has one for the titles");
            let (width, height, pixels) = crate::wap_picture::tests::pixels(png);
            assert_eq!((width, height), (16, 16), "{name}");
            for corner in [0, 15, 240, 255] { assert_eq!(pixels[corner][..], band[..], "{name}"); }
        }
        assert_eq!(ICON_FILES.len(), BAND_FILES.len());
    }
}
