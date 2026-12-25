//! The looks of the WAP pages (`look` in `[wap]`).
//!
//! `text` is what every station passes on: text, links and small pictures, which the station cuts
//! into answers for the radio itself. `colours` is a page built for the browser of a radio, with a
//! style sheet. A station that passes such a page on as it is says so with the room of
//! one answer in `X-Brew-Wap-Room`. The page is then made to fit that room (what is longer comes in
//! parts with a way to the next one) and marked with `X-Brew-Wap-Page: ready`. Every other station
//! gets `text`, so an older one shows the pages as before.
//!
//! The room counts the style sheet and the content as the station sends them: ASCII with numeric
//! entities, and [`ADDRESS_OCTETS`] for the address of each link and picture, which the station
//! replaces by a short path of its own. What a radio really draws of the look is up to its browser:
//! it still reads well as plain text.
//!
//! The style sheet keeps to what the browser of a Motorola MTP6650 (UP.Browser 6.3) draws: the
//! background of a block and of `<b>`, borders and the number keys. That browser leaves the colour,
//! the weight and the size of the text as they are, so every background is a light one.

use crate::dashboard::html_escape as esc;
use serde::{Deserialize, Serialize};
use std::fmt::Write;

/// Set by a station that passes on a page built for the radio: octets of one answer for the style sheet and the content.
pub const ROOM_HEADER: &str = "X-Brew-Wap-Room";
/// Set by a station that can pass on a picture larger than one packet, or knows that its radio takes
/// larger packets: octets of the largest picture for this radio.
pub const PICTURE_HEADER: &str = "X-Brew-Wap-Picture";
/// Marks such a page.
pub const PAGE_HEADER: &str = "X-Brew-Wap-Page";
pub const PAGE_READY: &str = "ready";
/// Of the path a station gives a link or a picture: `/u/` and eight hex digits.
pub const ADDRESS_OCTETS: usize = 11;
/// With less room a menu would come in many small parts: such a station gets `text`.
pub const ROOM_MIN: usize = 900;
/// The room of two packets of 1400 octets, which a station names for a browser that takes an answer in several
/// packets. The preview on the dashboard has it too: nine entries with what is behind them fit into it.
pub const ROOM_PREVIEW: usize = 2720;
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

/// The symbols of the titles, name and PNG of 16 x 16 pixels, on the colour of the title band: a radio draws a
/// symbol with its own background.
pub const BAND_FILES: [(&str, &[u8]); 9] = [
    ("stations", include_bytes!("../assets/wap/icons/band/stations.png")),
    ("radios", include_bytes!("../assets/wap/icons/band/radios.png")),
    ("positions", include_bytes!("../assets/wap/icons/band/positions.png")),
    ("networks", include_bytes!("../assets/wap/icons/band/networks.png")),
    ("pictures", include_bytes!("../assets/wap/icons/band/pictures.png")),
    ("page", include_bytes!("../assets/wap/icons/band/page.png")),
    ("link", include_bytes!("../assets/wap/icons/band/link.png")),
    ("map", include_bytes!("../assets/wap/icons/band/map.png")),
    ("weather", include_bytes!("../assets/wap/icons/band/weather.png")),
];

/// `look` in `[wap]`: `colours` (title band, lines, number keys on yellow) or `text`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Look {
    Text,
    /// Also for `icons`, a look of an earlier version.
    #[default]
    #[serde(alias = "icons")]
    Colours,
}

/// What a page is made of. `to` and `src` are addresses as in the page of look `text`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Row {
    /// The name of the page. `more`: how many entries it has, or where it is in its list. `before` and
    /// `after`: the ways to its neighbours there.
    Title { name: String, more: String, icon: &'static str, before: Option<String>, after: Option<String> },
    /// A way on, and what is behind it. `on`: a switch that is on or off, in the words of `more`.
    Entry { to: String, name: String, more: String, on: Option<bool> },
    /// A value with its name. Without a value: a name for the lines below it.
    Field { label: String, value: Vec<String> },
    /// A line of a list without a way on: a symbol (its address), a name and what is behind it.
    Mark { src: String, name: String, more: String },
    Picture { label: String, src: String },
    /// Ways on one line. The one without an address is where the radio is.
    Ways(Vec<(Option<String>, String)>),
    /// The ways back, at the end of the page.
    Foot(Vec<(String, String)>),
    /// The way back to the first part, for a page that has no page above it (the menu): its address and
    /// name. The last row; the first part does not show it.
    Start(String, String),
}

impl Row {
    pub fn text(line: impl Into<String>) -> Self {
        Row::Field { label: String::new(), value: vec![line.into()] }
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

/// An entry and what is behind it share a line up to this many characters, key and spaces counted. The display of
/// an MTP6650 has room for about 21.
const ONE_LINE_MAX: usize = 18;

/// The style sheet: only the rules a page uses. Nothing floats on a radio. What is behind an entry stands at the
/// right edge: in a table of two cells, whose width and alignment the browser of an MTP6650 draws, or in a line
/// of its own where the two do not fit one line.
#[derive(Default, Clone, Copy)]
struct Rules { lines: bool, shade: bool, keys: bool, on: bool, pairs: bool, below: bool, below_shade: bool }

impl Rules {
    fn sheet(&self) -> String {
        let mut css = format!(".t{{background-color:{BAND};border-bottom:2px solid #249;padding:1px 2px}}");
        for (used, rule) in [
            (self.lines, "p{margin:0;border-bottom:1px solid #99b}"),
            (self.shade, ".o{background-color:#def}"),
            (self.pairs, "table{border-bottom:1px solid #99b}"),
            (self.below, ".d{text-align:right}"),
            (self.below_shade, ".e{text-align:right;background-color:#def}"),
            (self.keys, "b{background-color:#fc0;padding:0 3px}"),
            (self.on, ".g{background-color:#9d9}"),
        ] {
            if used { css.push_str(rule); }
        }
        css
    }
}

/// What is counted on while a page is written: the number key of the next entry, its lines, the rules it uses.
/// `flat`: what is behind an entry follows it in its line, which takes the fewest octets.
#[derive(Default)]
struct Pen { key: u8, lines: usize, rules: Rules, flat: bool }

impl Pen {
    /// For the size of a row wherever it lands: with a number key and shaded.
    fn widest(flat: bool) -> Self { Self { key: 1, lines: 1, rules: Rules::default(), flat } }
}

impl Dress {
    /// Whether the page goes out in the look for a radio: the station passes it on and has the room.
    pub fn is_ready(&self) -> bool { self.look == Look::Colours && self.room >= ROOM_MIN }

    /// The symbol of a title, on the colour of its band.
    fn band_icon(&self, name: &str) -> String {
        if name.is_empty() { String::new() } else { format!("<img alt=\"\" src=\"{}/{ICONS}/{BAND_ICONS}/{name}.png\"/> ", esc(&self.menu)) }
    }

    fn link(to: &str, name: &str, attributes: &str) -> String { format!("<a{attributes} href=\"{}\">{}</a>", esc(to), asc(name)) }

    /// A line of the page: it has a rule below it, and every second one is shaded.
    fn line(&self, inner: String, pen: &mut Pen) -> String {
        pen.rules.lines = true;
        pen.lines += 1;
        if pen.lines % 2 == 1 { return format!("<p>{inner}</p>"); }
        pen.rules.shade = true;
        format!("<p class=\"o\">{inner}</p>")
    }

    /// A line with an entry at the left edge and what is behind it at the right edge. It is a table of its own, so
    /// it has the rule below it and the shading of a line from the table.
    fn pair(&self, left: String, right: String, pen: &mut Pen) -> String {
        let cells = format!("<tr><td>{left}</td><td align=\"right\">{right}</td></tr></table>");
        pen.rules.pairs = true;
        pen.lines += 1;
        if pen.lines % 2 == 1 { return format!("<table width=\"100%\">{cells}"); }
        pen.rules.shade = true;
        format!("<table width=\"100%\" class=\"o\">{cells}")
    }

    /// An entry with what is behind it in a line of its own below it, at the right edge. The two are one line of
    /// the page: one rule below them, one shade.
    fn below(&self, entry: String, more: String, pen: &mut Pen) -> String {
        pen.rules.lines = true;
        pen.lines += 1;
        if pen.lines % 2 == 1 {
            pen.rules.below = true;
            return format!("<div>{entry}</div><p class=\"d\">{more}</p>");
        }
        (pen.rules.shade, pen.rules.below_shade) = (true, true);
        format!("<div class=\"o\">{entry}</div><p class=\"e\">{more}</p>")
    }

    /// An entry with what is behind it at the right edge: in its line where both fit it, else in the line below.
    /// What shares the line is not broken in two.
    fn entry(&self, entry: String, chars: usize, more: &str, is_on: bool, pen: &mut Pen) -> String {
        if pen.flat {
            if !is_on { return self.line(format!("{entry} {}", asc(more)), pen); }
            pen.rules.on = true;
            return self.line(format!("{entry} <b class=\"g\">{}</b>", asc(more)), pen);
        }
        let fits = chars + 1 + more.chars().count() <= ONE_LINE_MAX;
        let text = if fits { asc(&more.replace(' ', "\u{a0}")) } else { asc(more) };
        let more = if is_on { pen.rules.on = true; format!("<b class=\"g\">{text}</b>") } else { text };
        if fits { self.pair(entry, more, pen) } else { self.below(entry, more, pen) }
    }

    fn row(&self, row: &Row, pen: &mut Pen) -> String {
        match row {
            Row::Title { name, more, icon, before, after } => {
                let way = |to: &Option<String>, sign: &str| to.as_ref().map(|to| format!("<a href=\"{}\">{sign}</a>", esc(to)));
                let parts = [way(before, "&lt;"), Some(asc(name)), way(after, "&gt;"), Some(asc(more)).filter(|m| !m.is_empty())];
                format!("<div class=\"t\">{}{}</div>", self.band_icon(icon), parts.into_iter().flatten().collect::<Vec<_>>().join(" "))
            }
            Row::Entry { to, name, more, on } => {
                let (number, attributes) = match pen.key {
                    k @ 1..=9 => { pen.key += 1; pen.rules.keys = true; (format!("<b>{k}</b> "), format!(" accesskey=\"{k}\"")) }
                    _ => Default::default(),
                };
                let entry = format!("{number}{}", Self::link(to, name, &attributes));
                if more.is_empty() { return self.line(entry, pen); }
                // The key and the space after it take two characters of the line
                let chars = name.chars().count() + if number.is_empty() { 0 } else { 2 };
                self.entry(entry, chars, more, *on == Some(true), pen)
            }
            Row::Field { label, value } => {
                let value = value.iter().map(|v| asc(v)).collect::<Vec<_>>().join("<br/>");
                if label.is_empty() { return self.line(value, pen); }
                if value.is_empty() {
                    (pen.rules.shade, pen.lines) = (true, 0);
                    return format!("<div class=\"o\">{}</div>", asc(label));
                }
                // The name on a shaded band, the value below it: the line after it is not shaded.
                (pen.rules.lines, pen.rules.shade, pen.lines) = (true, true, 0);
                format!("<div class=\"o\">{}</div><p>{value}</p>", asc(label))
            }
            // A symbol has its own background, white: its line is never shaded.
            Row::Mark { src, name, more } => {
                pen.lines = 0;
                let mark = format!("<img alt=\"\" src=\"{}\"/> {}", esc(src), asc(name));
                // The symbol is as wide as two characters, and a space follows it
                self.entry(mark, name.chars().count() + 3, more, false, pen)
            }
            Row::Picture { label, src } => {
                format!("{}<img alt=\"\" src=\"{}\"/><br/>", if label.is_empty() { String::new() } else { format!("{}<br/>", asc(label)) }, esc(src))
            }
            // The zooms of a map: keys 1, 2 and 3, each always the same zoom. The one that is shown has no link.
            // Key and name stand together, so that the three stay on one line of a radio.
            Row::Ways(ways) => {
                pen.rules.keys = true;
                let ways: Vec<String> = ways.iter().zip(1..).map(|((to, name), k)| match to {
                    Some(to) => format!("<b>{k}</b>{}", Self::link(to, name, &format!(" accesskey=\"{k}\""))),
                    None => format!("<b>{k}</b>{}", asc(name)),
                }).collect();
                self.line(ways.join(" "), pen)
            }
            // The last line of the page: key 0 goes back.
            Row::Foot(ways) => {
                let mut links: Vec<String> = ways.iter().map(|(to, name)| Self::link(to, name, "")).collect();
                if let (Some((to, name)), Some(first)) = (ways.first(), links.first_mut()) {
                    pen.rules.keys = true;
                    *first = format!("<b>0</b> {}", Self::link(to, name, " accesskey=\"0\""));
                }
                self.line(links.join(" | "), pen)
            }
            Row::Start(to, name) => self.row(&Row::Foot(vec![(to.clone(), name.clone())]), pen),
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
        // The right edge costs about 60 octets an entry. It is not worth a further part of the page, which is a
        // further packet to wait for and a further key to press.
        let (parts, sheet, body) = self.laid(rows, false);
        if parts > 1 {
            let (flat, sheet, body) = self.laid(rows, true);
            if flat < parts { return Some((sheet, body)); }
        }
        Some((sheet, body))
    }

    /// The part of the page that is asked for, cut to the room: the number of parts, the style sheet, the body.
    fn laid(&self, rows: &[Row], flat: bool) -> (usize, String, String) {
        let (head, rest) = match rows.split_first() { Some((t @ Row::Title { .. }, rest)) => (Some(t), rest), _ => (None, rows) };
        let (foot, middle) = match rest.split_last() { Some((f @ (Row::Foot(_) | Row::Start(..)), middle)) => (Some(f), middle), _ => (None, rest) };
        // What every part has around its rows: the rules of the whole page, its name and the ways back.
        let mut all = Pen::widest(flat);
        for row in rows { self.row(row, &mut all); }
        // A part in the middle has a way to both sides.
        let between = wire(&self.parts(97, 99, &mut all));
        let around: usize = head.iter().chain(foot.iter()).map(|r| wire(&self.row(r, &mut Pen::widest(flat)))).sum();
        // What the first part does not show is free there.
        let first = foot.filter(|f| matches!(f, Row::Start(..))).map_or(0, |f| wire(&self.row(f, &mut Pen::widest(flat))));
        let fixed = all.rules.sheet().len() + around + SPARE;
        let cut = |room: usize| {
            let mut parts: Vec<Vec<&Row>> = vec![Vec::new()];
            let (mut octets, mut entries) = (0, 0);
            for row in middle {
                let is_entry = matches!(row, Row::Entry { .. });
                let size = wire(&self.row(row, &mut Pen::widest(flat)));
                let full = octets + size > room + if parts.len() == 1 { first } else { 0 } || (is_entry && entries == ENTRIES_MAX);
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
        let (mut pen, mut body) = (Pen { key: 1, flat, ..Default::default() }, String::new());
        if let Some(head) = head { body.push_str(&self.row(head, &mut pen)); }
        for row in &parts[at] { body.push_str(&self.row(row, &mut pen)); }
        if parts.len() > 1 { body.push_str(&self.parts(at, parts.len(), &mut pen)); }
        if let Some(foot) = foot.filter(|f| at > 0 || !matches!(f, Row::Start(..))) { body.push_str(&self.row(foot, &mut pen)); }
        (parts.len(), pen.rules.sheet(), body)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The room of one packet of 1400 octets
    const ROOM_ONE: usize = 1324;

    fn dress(look: Look, room: usize) -> Dress { Dress { look, room, menu: "/brew/wap".into(), own: "/brew/wap/list".into(), query: String::new(), part: 0 } }
    fn entry(n: usize) -> Row { Row::Entry { to: format!("/brew/wap/list/{n}"), name: format!("Station {n}"), more: format!("{n} km"), on: None } }
    fn list(entries: usize) -> Vec<Row> {
        let title = Row::Title { name: "Stationen".into(), more: entries.to_string(), icon: "stations", before: None, after: None };
        let foot = Row::Foot(vec![("/brew/wap".into(), "Zurück".into())]);
        std::iter::once(title).chain((1..=entries).map(entry)).chain([foot]).collect()
    }

    #[test]
    fn text_and_a_station_without_room_get_no_look() {
        assert!(dress(Look::Text, ROOM_ONE).page(&list(3)).is_none());
        assert!(dress(Look::Colours, 0).page(&list(3)).is_none(), "an older station names no room");
        assert!(dress(Look::Colours, ROOM_MIN - 1).page(&list(3)).is_none());
        assert!(dress(Look::Colours, ROOM_MIN).page(&list(3)).is_some());
    }

    /// With the room of two packets the first part has an entry on each number key, with what is behind it at
    /// the right edge.
    #[test]
    fn two_packets_have_room_for_nine_entries_with_their_right_edge() {
        let page = |room: usize, part: usize| Dress { part, ..dress(Look::Colours, room) }.page(&list(11)).unwrap();
        let (style, body) = page(ROOM_PREVIEW, 0);
        assert!(body.contains("accesskey=\"9\"") && body.contains("1/2 <a"), "{body}");
        assert_eq!(body.matches("<td align=\"right\">").count(), 9, "{body}");
        assert!(wire(&style) + wire(&body) <= ROOM_PREVIEW);
        let (_, body) = page(ROOM_PREVIEW, 1);
        assert_eq!(body.matches("<td align=\"right\">").count(), 2, "{body}");
        assert!(page(ROOM_ONE, 0).1.matches("<td align=\"right\">").count() < 9, "one packet has no room for that");
    }

    /// The menu has no page above it: key 0 leads from its further parts to the first, which stays as it was.
    #[test]
    fn key_0_leads_from_a_further_part_of_the_menu_to_the_first() {
        let menu = |entries: usize, start: bool| -> Vec<Row> {
            let mut rows = list(entries);
            rows.pop();
            if start { rows.push(Row::Start("/brew/wap".into(), "Zurück".into())); }
            rows
        };
        let at = |part: usize, rows: &[Row]| Dress { part, ..dress(Look::Colours, ROOM_ONE) }.page(rows).unwrap();
        let back = "<b>0</b> <a accesskey=\"0\" href=\"/brew/wap\">Zur&#252;ck</a>";
        assert!(at(1, &menu(11, true)).1.contains(back), "{}", at(1, &menu(11, true)).1);
        for entries in [3, 11] { assert_eq!(at(0, &menu(entries, true)), at(0, &menu(entries, false)), "the first part of {entries} entries"); }
        for part in 0..9 {
            let (style, body) = at(part, &menu(60, true));
            assert_eq!(body.contains(back), part > 0, "part {part}");
            assert!(wire(&style) + wire(&body) <= ROOM_ONE, "part {part}");
        }
    }

    /// Colours are the look unless the settings say `text`. `icons`, a look of an earlier version, means colours.
    #[test]
    fn the_look_is_colours_unless_text_is_set() {
        #[derive(Deserialize)]
        struct Set { #[serde(default)] look: Look }
        let look = |toml: &str| toml::from_str::<Set>(toml).unwrap().look;
        assert_eq!(look(""), Look::Colours);
        assert_eq!(look("look = \"text\""), Look::Text);
        assert_eq!(look("look = \"colours\""), Look::Colours);
        assert_eq!(look("look = \"icons\""), Look::Colours);
        assert!(toml::from_str::<Set>("look = \"other\"").is_err());
        assert_eq!(serde_json::to_string(&[Look::Text, Look::Colours]).unwrap(), "[\"text\",\"colours\"]");
    }

    #[test]
    fn address_counts_what_the_station_puts_there() {
        assert_eq!(wire("<a href=\"/brew/wap/stations\">x</a>"), "<a href=\"/u/12345678\">x</a>".len());
        assert_eq!(wire("<img alt=\"\" src=\"/brew/wap/_i/map.png\"/>"), "<img alt=\"\" src=\"/u/12345678\"/>".len());
        assert_eq!(wire("<a href=\"/a\">x</a>"), "<a href=\"/u/12345678\">x</a>".len(), "also a shorter one");
        assert_eq!(wire("<p>text</p>"), 11);
    }

    #[test]
    fn colours_number_the_entries() {
        let (style, body) = dress(Look::Colours, ROOM_ONE).page(&list(3)).unwrap();
        assert!(body.starts_with("<div class=\"t\"><img alt=\"\" src=\"/brew/wap/_i/t/stations.png\"/> Stationen 3</div>"), "the symbol of a title is the one on the colour of the band: {body}");
        assert!(body.contains("<table width=\"100%\"><tr><td><b>1</b> <a accesskey=\"1\" href=\"/brew/wap/list/1\">Station 1</a></td><td align=\"right\">1&#160;km</td></tr></table>"), "{body}");
        assert!(body.contains("<table width=\"100%\" class=\"o\"><tr><td><b>2</b> <a accesskey=\"2\" href=\"/brew/wap/list/2\">Station 2</a></td><td align=\"right\">2&#160;km</td></tr></table>"), "every second line is shaded: {body}");
        assert!(body.ends_with("<b>0</b> <a accesskey=\"0\" href=\"/brew/wap\">Zur&#252;ck</a></p>"), "{body}");
        for rule in [".t{", "p{", ".o{", "table{", "b{"] { assert!(style.contains(rule), "{rule} in {style}"); }
        assert!(!style.contains(".g{"), "only the rules the page uses: {style}");
        assert_eq!(body.matches("<img").count(), 1, "the only symbol is the one of the title: {body}");
    }

    #[test]
    fn a_switch_shows_whether_it_is_on() {
        let net = |on| Row::Entry { to: "/n".into(), name: "OE".into(), more: if on { "an" } else { "aus" }.into(), on: Some(on) };
        let (style, body) = dress(Look::Colours, ROOM_ONE).page(&[net(true), net(false)]).unwrap();
        assert!(body.contains("</a></td><td align=\"right\"><b class=\"g\">an</b></td>") && body.contains("</a></td><td align=\"right\">aus</td>"), "{body}");
        assert!(style.contains(".g{background-color:"), "{style}");
    }

    /// What is behind an entry stands at the right edge: in the line of the entry where both fit it, in one piece,
    /// else in a line of its own below it. An entry with nothing behind it is a plain line, and the shading goes
    /// on through all of them.
    #[test]
    fn what_is_behind_an_entry_stands_at_the_right_edge() {
        let entry = |name: &str, more: &str| Row::Entry { to: "/e".into(), name: name.into(), more: more.into(), on: None };
        let rows = [entry("Stationen", "3 >"), entry("Seite", ""), entry("OE1TST", "7 min, 9,4 km O"), entry("Kahlenberg", "8,2 km N"), entry("Wien", "12 km NO")];
        let (style, body) = dress(Look::Colours, ROOM_ONE).page(&rows).unwrap();
        let link = |n: u8, name: &str| format!("<b>{n}</b> <a accesskey=\"{n}\" href=\"/e\">{name}</a>");
        let cells = |n: u8, name: &str, more: &str| format!("<tr><td>{}</td><td align=\"right\">{more}</td></tr></table>", link(n, name));
        assert_eq!(body, format!(
            "<table width=\"100%\">{}<p class=\"o\">{}</p><div>{}</div><p class=\"d\">7 min, 9,4 km O</p>\
             <div class=\"o\">{}</div><p class=\"e\">8,2 km N</p><table width=\"100%\">{}",
            cells(1, "Stationen", "3&#160;&gt;"), link(2, "Seite"), link(3, "OE1TST"), link(4, "Kahlenberg"), cells(5, "Wien", "12&#160;km&#160;NO"),
        ));
        for rule in ["table{border-bottom:", ".d{text-align:right}", ".e{text-align:right;background-color:", "p{margin:0;border-bottom:", ".o{background-color:"] {
            assert!(style.contains(rule), "{rule} in {style}");
        }
        // The longest that shares a line, and one character more
        let (_, fits) = dress(Look::Colours, ROOM_ONE).page(&[entry("Bisamberg", "14 km")]).unwrap();
        let (_, wraps) = dress(Look::Colours, ROOM_ONE).page(&[entry("Bisamberg", "14 km N")]).unwrap();
        assert!(fits.starts_with("<table") && wraps.starts_with("<div>"), "{fits} {wraps}");
        // A page without such an entry carries no rule for one
        let (style, _) = dress(Look::Colours, ROOM_ONE).page(&[entry("Seite", "")]).unwrap();
        assert!(!style.contains("table{") && !style.contains(".d{") && !style.contains(".e{"), "{style}");
    }

    /// The right edge does not cost a page a further part: where the page fits fewer parts with what is behind
    /// an entry in its line, it is written that way, in all its parts.
    #[test]
    fn the_right_edge_does_not_cost_a_further_part() {
        let rows: Vec<Row> = (1..=6).map(|n| Row::Entry { to: format!("/brew/wap/list/{n}"), name: format!("Station {n}"), more: "3 >".into(), on: None }).collect();
        let flat = |room: usize| (0..9).map(|part| Dress { part, ..dress(Look::Colours, room) }.page(&rows).unwrap().1).collect::<Vec<_>>();
        // Room for all six at the right edge
        let wide = flat(ROOM_ONE);
        assert!(wide[0].contains("<td align=\"right\">3&#160;&gt;</td>") && wide[0].contains("Station 6") && !wide[0].contains("1/2"), "{}", wide[0]);
        // Room for all six in their lines only: one part, as before there was a right edge
        let tight = flat(ROOM_MIN);
        assert!(!tight[0].contains("<table") && tight[0].contains("Station 6</a> 3 &gt;</p>") && !tight[0].contains("1/2"), "{}", tight[0]);
        assert_eq!(tight[0], tight[1]);
        // More parts either way: the right edge stays
        let rows: Vec<Row> = (1..=10).map(|n| Row::Entry { to: format!("/brew/wap/list/{n}"), name: format!("Station {n}"), more: "3 >".into(), on: None }).collect();
        let (_, body) = dress(Look::Colours, ROOM_ONE).page(&rows).unwrap();
        assert!(body.contains("<td align=\"right\">") && body.contains("1/2"), "{body}");
    }

    /// A line with a symbol is never shaded: the symbol has its own background, white. What is behind its name
    /// stands at the right edge, or follows it where the page has no room for that.
    #[test]
    fn a_line_with_a_symbol_is_not_shaded() {
        let mark = |name: &str, more: &str| Row::Mark { src: format!("/brew/wap/_i/w/{name}.png"), name: name.into(), more: more.into() };
        let rows = [Row::Field { label: "Days".into(), value: Vec::new() }, mark("rain", "8/4\u{b0} 20%"), mark("sun", "9/4\u{b0}"), Row::text("after")];
        let (style, body) = dress(Look::Colours, ROOM_ONE).page(&rows).unwrap();
        assert_eq!(body, "<div class=\"o\">Days</div>\
            <table width=\"100%\"><tr><td><img alt=\"\" src=\"/brew/wap/_i/w/rain.png\"/> rain</td><td align=\"right\">8/4&#176;&#160;20%</td></tr></table>\
            <table width=\"100%\"><tr><td><img alt=\"\" src=\"/brew/wap/_i/w/sun.png\"/> sun</td><td align=\"right\">9/4&#176;</td></tr></table><p class=\"o\">after</p>");
        assert!(style.contains(".o{") && style.contains("table{"), "{style}");
        // A name without a value below it is a band alone: no empty line follows it
        assert!(!body.contains("<p></p>"), "{body}");
        // Too many of them for the room at the right edge: each in its line, still not shaded
        let many: Vec<Row> = (0..9).map(|_| mark("rain", "8/4\u{b0} 20%")).collect();
        let (_, body) = dress(Look::Colours, ROOM_MIN).page(&many).unwrap();
        assert!(body.starts_with("<p><img alt=\"\" src=\"/brew/wap/_i/w/rain.png\"/> rain 8/4&#176; 20%</p><p><img ") && !body.contains("class=\"o\"") && !body.contains("<table"), "{body}");
    }

    /// The browser of an MTP6650 draws the background of a block and of `<b>` and borders. It leaves the colour, the
    /// weight and the size of the text alone, floats nothing and draws no background behind `<u>` or a link.
    #[test]
    fn the_sheet_has_only_what_a_radio_draws() {
        let all = Rules { lines: true, shade: true, keys: true, on: true, pairs: true, below: true, below_shade: true }.sheet();
        for not_drawn in ["font-", "float", "text-decoration", "u{", "a{", "em{", "i{"] { assert!(!all.contains(not_drawn), "{not_drawn} in {all}"); }
        assert!(!all.replace("background-color:", "").contains("color:"), "text stays dark: {all}");
        // Dark text has to stay readable: no background is darker than the yellow of the keys.
        for (at, _) in all.match_indices("background-color:#") {
            let rgb: Vec<u32> = all[at + 18..at + 21].chars().map(|c| c.to_digit(16).unwrap() * 17).collect();
            assert!(rgb[0] * 3 + rgb[1] * 6 + rgb[2] >= 1700, "{} is too dark for dark text", &all[at..at + 21]);
        }
        let (_, body) = dress(Look::Colours, ROOM_ONE).page(&list(3)).unwrap();
        for tag in ["<u>", "<em>", "<i>", "<strong>", "<small>", "class=\"w\""] { assert!(!body.contains(tag), "{tag} in {body}"); }
    }

    #[test]
    fn a_value_has_its_name_above_it() {
        let rows = [Row::Field { label: "Entfernung".into(), value: vec!["1,2 km".into()] }, Row::text("SOS")];
        let (style, body) = dress(Look::Colours, ROOM_ONE).page(&rows).unwrap();
        assert_eq!(body, "<div class=\"o\">Entfernung</div><p>1,2 km</p><p>SOS</p>");
        assert!(style.contains(".o{background-color:") && style.contains("p{margin:0;border-bottom:"), "{style}");
    }

    /// Every part with its style sheet fits the room the station has named, whatever the room and the length.
    #[test]
    fn long_page_comes_in_parts_that_fit_the_room() {
        for room in [ROOM_MIN, 910, 1000, ROOM_ONE, 4000] {
            for entries in [0, 1, 9, 10, 19, 40, 120] {
                let rows = list(entries);
                let mut seen = 0;
                let mut at = 0;
                loop {
                    let d = Dress { part: at, ..dress(Look::Colours, room) };
                    let (style, body) = d.page(&rows).unwrap();
                    assert!(style.len() + wire(&body) <= room, "room {room}, {entries} entries, part {at}: {} octets", style.len() + wire(&body));
                    assert!(body.starts_with("<div class=\"t\">") && body.contains(">Zur&#252;ck</a>"), "every part has the name and the way back: {body}");
                    let here = body.matches("\">Station ").count();
                    assert!(here <= ENTRIES_MAX, "each entry of a part has a number key");
                    seen += here;
                    let next = format!("href=\"/brew/wap/list/~{}\">&gt;</a>", at + 1);
                    if !body.contains(&next) { break; }
                    assert!(here > 0, "no empty part");
                    at += 1;
                }
                assert_eq!(seen, entries, "room {room}: every entry is in one part");
                if at > 0 {
                    let last = Dress { part: at, ..dress(Look::Colours, room) }.page(&rows).unwrap().1;
                    let before = if at == 1 { "href=\"/brew/wap/list\">&lt;</a>".to_owned() } else { format!("href=\"/brew/wap/list/~{}\">&lt;</a>", at - 1) };
                    assert!(last.contains(&before) && last.contains(&format!("{}/{}", at + 1, at + 1)), "{last}");
                    // A part that is not there is the last one.
                    assert_eq!(Dress { part: 9999, ..dress(Look::Colours, room) }.page(&rows).unwrap().1, last);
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
        for (name, png) in BAND_FILES {
            assert!(png.starts_with(b"\x89PNG") && png.len() <= 300, "{name}: {} octets", png.len());
            assert!(name.bytes().all(|b| b.is_ascii_lowercase()), "{name}");
        }
    }

    /// A radio draws a symbol with its own background: in a title that is the colour of the band.
    #[test]
    fn symbols_of_the_titles_stand_on_the_colour_of_the_band() {
        let band: Vec<u8> = BAND[1..].chars().map(|c| c.to_digit(16).unwrap() as u8 * 17).collect();
        assert!(Rules::default().sheet().starts_with(&format!(".t{{background-color:{BAND};")));
        for (name, png) in BAND_FILES {
            let (width, height, pixels) = crate::wap_picture::tests::pixels(png);
            assert_eq!((width, height), (16, 16), "{name}");
            for corner in [0, 15, 240, 255] { assert_eq!(pixels[corner][..], band[..], "{name}"); }
        }
    }
}
