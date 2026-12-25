//! Maps for radios (WAP): a piece of the OpenStreetMap around a place in few
//! colours ([`Look`]), cut into strips.
//!
//! A station passes on what fits into one answer ([`STRIP_OCTETS`]), so a map
//! is several pictures below each other, at most [`MAX_STRIPS`]. Where that is not
//! enough, the map gets lower. Fixed colours keep the names black and the pictures small.
//!
//! The address of a strip holds the zoom, the point in the middle and the look.
//! All strips of a page therefore show the same map, also when the radio moves on
//! or the setting changes meanwhile.

use std::collections::HashMap;
use std::io::Cursor;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

/// Zoom of the three maps of a place: the area, the streets, the houses.
pub const WIDE: u8 = 12;
pub const MID: u8 = 15;
pub const NEAR: u8 = 17;

/// A display of 240 pixels has about 215 left next to its scroll bar.
pub const WIDTH: usize = 208;
/// At most; see [`MAX_STRIPS`].
pub const HEIGHT: usize = 128;
/// So many fit on one page of a station, below the name and the other zooms.
pub const MAX_STRIPS: usize = 8;
/// The largest answer a station can give to a radio that takes no more than one small packet.
pub const STRIP_OCTETS: usize = 541;
/// The largest picture that is made for a radio, whatever its station names.
pub const PICTURE_OCTETS: usize = 8000;

/// How large a strip may be for a radio whose station names `named` octets for a picture (see
/// [`crate::wap_look::PICTURE_HEADER`]; 0: it names none). In steps of 100, so that the radios of a
/// station share their maps.
pub fn strip_octets(named: usize) -> usize { (named.min(PICTURE_OCTETS) / 100 * 100).max(STRIP_OCTETS) }

const TILE: usize = 256;
/// OpenStreetMap asks to keep tiles for at least a week.
const KEEP_TILE: Duration = Duration::from_secs(7 * 24 * 3600);
const MAX_TILES: usize = 100;
const MAX_DRAWN: usize = 40;
/// A station waits 6 s for a page.
const LOAD: Duration = Duration::from_secs(4);
/// A tile that could not be loaded is not asked for again at once.
const KEEP_FAILURE: Duration = Duration::from_secs(20);

pub(crate) type Rgb = [u8; 3];

/// How a map is drawn: more colours need more strips and so more time on air.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Look {
    BlackWhite,
    #[default]
    Grey,
    #[serde(rename = "colours-4")]
    Colours4,
    #[serde(rename = "colours-8")]
    Colours8,
}

impl Look {
    const ALL: [Self; 4] = [Self::BlackWhite, Self::Grey, Self::Colours4, Self::Colours8];

    /// Its number in the address of a strip.
    fn number(self) -> usize { Self::ALL.iter().position(|l| *l == self).unwrap_or_default() + 1 }

    /// The colours of the values 0, 1, ...; empty: shades from black to white.
    fn palette(self) -> &'static [Rgb] {
        match self {
            Self::BlackWhite | Self::Grey => &[],
            // Names and lines, built-up areas and water, green, everything else.
            Self::Colours4 => &[[0, 0, 0], [205, 203, 198], [170, 215, 150], [255, 255, 255]],
            // Names, lines, built-up areas, everything else, green, wood, water, the mark.
            Self::Colours8 => &[[0, 0, 0], [120, 120, 120], [200, 196, 190], [255, 255, 255], [200, 232, 180], [140, 196, 130], [140, 195, 225], [210, 0, 0]],
        }
    }

    fn depth(self) -> png::BitDepth {
        match self { Self::BlackWhite => png::BitDepth::One, Self::Grey | Self::Colours4 => png::BitDepth::Two, Self::Colours8 => png::BitDepth::Four }
    }

    fn white(self) -> u8 { if self == Self::BlackWhite { 1 } else { 3 } }
    fn mark(self) -> u8 { if self == Self::Colours8 { 7 } else { 0 } }

    /// The value for a colour of the map. Black and white goes by the surroundings instead.
    fn value(self, c: Rgb) -> u8 {
        let light = light(c);
        if self == Self::Grey { return match light { 0..=109 => 0, 110..=174 => 1, 175..=214 => 2, _ => 3 }; }
        let [r, g, b] = c.map(i32::from);
        let grey = r.max(g).max(b) - r.min(g).min(b) < 60;
        let value = if light < 120 { 0 }
            else if light > 150 && b >= r + 35 && b >= g { 6 }
            else if light < 165 && grey { 1 }
            else if g >= r + 8 && g >= b + 8 { if light < 205 { 5 } else { 4 } }
            else if light < 222 { 2 } else { 3 };
        if self == Self::Colours8 { value } else { [0, 0, 1, 3, 3, 2, 1][value as usize] }
    }
}

pub(crate) fn light(c: Rgb) -> u32 { (c[0] as u32 * 299 + c[1] as u32 * 587 + c[2] as u32 * 114) / 1000 }

/// A map: zoom and its middle in pixels of the world at this zoom.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct View { z: u8, x: u32, y: u32 }

impl View {
    /// `None` outside the map (beyond 85 degrees north or south).
    pub fn at(lat: f64, lon: f64, z: u8) -> Option<Self> {
        if !lat.is_finite() || !lon.is_finite() || lat.abs() > 85.0 || lon.abs() > 180.0 { return None; }
        let world = (1u64 << z) as f64 * TILE as f64;
        let x = (lon + 180.0) / 360.0 * world;
        let y = (1.0 - lat.to_radians().tan().asinh() / std::f64::consts::PI) / 2.0 * world;
        Self { z, x: x.min(world - 1.0) as u32, y: y as u32 }.checked()
    }

    fn checked(self) -> Option<Self> {
        let world = (1u64 << self.z) * TILE as u64;
        ([WIDE, MID, NEAR].contains(&self.z) && (self.x as u64) < world && (self.y as u64) < world).then_some(self)
    }

    /// `map-<zoom>-<x>-<y>-<look>-<strip>.png`
    pub fn file(&self, look: Look, strip: usize) -> String { self.file_of(look, strip, STRIP_OCTETS) }

    /// The same for strips of up to `octets`, which are other pictures: `...-<strip>-<octets>.png`.
    pub fn file_of(&self, look: Look, strip: usize, octets: usize) -> String {
        let cut = if octets == STRIP_OCTETS { String::new() } else { format!("-{octets}") };
        format!("map-{}-{}-{}-{}-{strip}{cut}.png", self.z, self.x, self.y, look.number())
    }

    /// View, look, strip and the octets a strip may have.
    pub fn parse(file: &str) -> Option<(Self, Look, usize, usize)> {
        let mut p = file.strip_prefix("map-")?.strip_suffix(".png")?.split('-');
        let view = Self { z: p.next()?.parse().ok()?, x: p.next()?.parse().ok()?, y: p.next()?.parse().ok()? }.checked()?;
        let look = *Look::ALL.get(p.next()?.parse::<usize>().ok()?.checked_sub(1)?)?;
        let strip = p.next()?.parse().ok()?;
        let octets = match p.next() {
            Some(named) => named.parse().ok().filter(|o| *o != STRIP_OCTETS && strip_octets(*o) == *o)?,
            None => STRIP_OCTETS,
        };
        p.next().is_none().then_some((view, look, strip, octets))
    }

    /// Left and top edge; can lie outside the world.
    fn corner(&self) -> (i64, i64) { (self.x as i64 - WIDTH as i64 / 2, self.y as i64 - HEIGHT as i64 / 2) }

    /// The tiles it needs. The map goes on beyond 180 degrees, not beyond the poles.
    fn tiles(&self) -> Vec<TileId> {
        let ((left, top), t, n) = (self.corner(), TILE as i64, 1i64 << self.z);
        let rows = top.div_euclid(t)..=(top + HEIGHT as i64 - 1).div_euclid(t);
        rows.filter(|y| (0..n).contains(y))
            .flat_map(|y| (left.div_euclid(t)..=(left + WIDTH as i64 - 1).div_euclid(t)).map(move |x| (x.rem_euclid(n) as u32, y as u32)))
            .map(|(x, y)| TileId { z: self.z, x, y })
            .collect()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
struct TileId { z: u8, x: u32, y: u32 }

/// The 256 x 256 pixels of a tile.
type Pixels = Arc<Vec<Rgb>>;
type Strips = Arc<Vec<Vec<u8>>>;

/// Loaded tiles and drawn maps, in memory only.
#[derive(Default)]
pub struct Maps {
    tiles: Mutex<HashMap<TileId, (Instant, Option<Pixels>)>>,
    drawn: Mutex<HashMap<(View, Look, usize), (Instant, Strips)>>,
    /// One map after the other, so two radios do not load the same tiles twice.
    turn: tokio::sync::Mutex<()>,
}

impl Maps {
    /// The strips of a map from top to bottom; `None` when it cannot be loaded.
    pub async fn strips(&self, view: View, look: Look) -> Option<Strips> { self.strips_of(view, look, STRIP_OCTETS).await }

    /// The same in strips of up to `octets` (see [`strip_octets`]): fewer of them, and one when the whole map fits.
    pub async fn strips_of(&self, view: View, look: Look, octets: usize) -> Option<Strips> {
        tokio::time::timeout(LOAD, self.load(view, look, octets)).await.unwrap_or_else(|_| {
            tracing::warn!("map for a radio: OpenStreetMap does not answer in time");
            None
        })
    }

    async fn load(&self, view: View, look: Look, octets: usize) -> Option<Strips> {
        if let Some(s) = self.known(view, look, octets) { return Some(s); }
        let _turn = self.turn.lock().await;
        if let Some(s) = self.known(view, look, octets) { return Some(s); }
        let ids = view.tiles();
        let tiles: Vec<Option<Pixels>> = futures_util::future::join_all(ids.iter().map(|id| self.tile(*id))).await;
        let tiles: HashMap<TileId, Pixels> = ids.into_iter().zip(tiles).map(|(id, p)| Some((id, p?))).collect::<Option<_>>()?;
        let strips = Arc::new(fit(&draw(view, look, &tiles), look, octets)?);
        let mut drawn = self.drawn.lock().unwrap_or_else(|e| e.into_inner());
        make_room(&mut drawn, MAX_DRAWN, |(at, _)| *at);
        drawn.insert((view, look, octets), (Instant::now(), strips.clone()));
        Some(strips)
    }

    fn known(&self, view: View, look: Look, octets: usize) -> Option<Strips> {
        self.drawn.lock().unwrap_or_else(|e| e.into_inner()).get(&(view, look, octets)).filter(|(at, _)| at.elapsed() < KEEP_TILE).map(|(_, s)| s.clone())
    }

    async fn tile(&self, id: TileId) -> Option<Pixels> {
        let kept = self.tiles.lock().unwrap_or_else(|e| e.into_inner()).get(&id).cloned();
        if let Some((at, pixels)) = kept {
            if at.elapsed() < if pixels.is_some() { KEEP_TILE } else { KEEP_FAILURE } { return pixels; }
        }
        let url = format!("https://tile.openstreetmap.org/{}/{}/{}.png", id.z, id.x, id.y);
        let pixels = match crate::callsign_db::http_get(&url).await.and_then(|b| colours(&b)) {
            Ok(p) => Some(Arc::new(p)),
            Err(e) => {
                tracing::warn!(error = %e, "map for a radio: tile not loaded");
                None
            }
        };
        self.keep(id, pixels.clone());
        pixels
    }

    fn keep(&self, id: TileId, pixels: Option<Pixels>) {
        let mut tiles = self.tiles.lock().unwrap_or_else(|e| e.into_inner());
        make_room(&mut tiles, MAX_TILES, |(at, _)| *at);
        tiles.insert(id, (Instant::now(), pixels));
    }

    /// Every tile a map needs, without the network.
    #[cfg(test)]
    pub fn fill(&self, view: View, pixel: impl Fn(usize, usize) -> Rgb) {
        for id in view.tiles() { self.keep(id, Some(Arc::new((0..TILE * TILE).map(|i| pixel(i % TILE, i / TILE)).collect()))); }
    }

    /// As if OpenStreetMap could not be reached.
    #[cfg(test)]
    pub fn fail(&self, view: View) { for id in view.tiles() { self.keep(id, None); } }
}

fn make_room<K: Clone + Eq + std::hash::Hash, V>(map: &mut HashMap<K, V>, max: usize, since: impl Fn(&V) -> Instant) {
    while map.len() >= max {
        let Some(oldest) = map.iter().min_by_key(|(_, v)| since(v)).map(|(k, _)| k.clone()) else { return };
        map.remove(&oldest);
    }
}

fn colours(png: &[u8]) -> anyhow::Result<Vec<Rgb>> {
    let mut decoder = png::Decoder::new(Cursor::new(png));
    decoder.set_transformations(png::Transformations::normalize_to_color8());
    let mut reader = decoder.read_info()?;
    anyhow::ensure!((reader.info().width, reader.info().height) == (TILE as u32, TILE as u32), "not a map tile");
    let mut buf = vec![0; reader.output_buffer_size().ok_or_else(|| anyhow::anyhow!("not a map tile"))?];
    let info = reader.next_frame(&mut buf)?;
    let n = info.color_type.samples();
    Ok(buf[..info.buffer_size()].chunks_exact(n).map(|p| if n < 3 { [p[0]; 3] } else { [p[0], p[1], p[2]] }).collect())
}

/// The map in the values of the look, with a mark in the middle.
fn draw(view: View, look: Look, tiles: &HashMap<TileId, Pixels>) -> Vec<u8> {
    let ((left, top), t, n) = (view.corner(), TILE as i64, 1i64 << view.z);
    let colours: Vec<Rgb> = (0..WIDTH * HEIGHT).map(|i| {
        let (x, y) = (left + (i % WIDTH) as i64, top + (i / WIDTH) as i64);
        let id = TileId { z: view.z, x: x.div_euclid(t).rem_euclid(n) as u32, y: y.div_euclid(t).max(0) as u32 };
        if y < 0 { return [255; 3]; }
        tiles.get(&id).map_or([255; 3], |p| p[(y.rem_euclid(t) * t + x.rem_euclid(t)) as usize])
    }).collect();
    let mut map = if look == Look::BlackWhite { lines(&colours) } else { without_specks(colours.iter().map(|c| look.value(*c)).collect()) };
    // The mark: a dot in a ring, with a white gap.
    for (i, value) in map.iter_mut().enumerate() {
        let (dx, dy) = ((i % WIDTH) as i32 - WIDTH as i32 / 2, (i / WIDTH) as i32 - HEIGHT as i32 / 2);
        match dx * dx + dy * dy {
            0..=6 | 31..=48 => *value = look.mark(),
            7..=30 | 49..=64 => *value = look.white(),
            _ => {}
        }
    }
    map
}

/// Black is what is darker than its surroundings: lines and names stay, large areas become white.
fn lines(colours: &[Rgb]) -> Vec<u8> {
    const AROUND: usize = 10;
    const DARKER: u32 = 16;
    const BLACK: u32 = 90;
    let light: Vec<u32> = colours.iter().map(|c| light(*c)).collect();
    let mut sums = vec![0u32; (WIDTH + 1) * (HEIGHT + 1)];
    for y in 0..HEIGHT { for x in 0..WIDTH {
        sums[(y + 1) * (WIDTH + 1) + x + 1] = light[y * WIDTH + x] + sums[y * (WIDTH + 1) + x + 1] + sums[(y + 1) * (WIDTH + 1) + x] - sums[y * (WIDTH + 1) + x];
    } }
    let mean = |x: usize, y: usize| {
        let (x0, x1, y0, y1) = (x.saturating_sub(AROUND), (x + AROUND + 1).min(WIDTH), y.saturating_sub(AROUND), (y + AROUND + 1).min(HEIGHT));
        let at = |x: usize, y: usize| sums[y * (WIDTH + 1) + x];
        (at(x1, y1) + at(x0, y0) - at(x0, y1) - at(x1, y0)) / ((x1 - x0) * (y1 - y0)) as u32
    };
    (0..WIDTH * HEIGHT).map(|i| u8::from(!(light[i] < BLACK || light[i] + DARKER <= mean(i % WIDTH, i / WIDTH)))).collect()
}

/// A single pixel of its own takes the value most of its neighbours have. It costs
/// octets and shows nothing. Black ones stay, they belong to names.
fn without_specks(map: Vec<u8>) -> Vec<u8> {
    (0..map.len()).map(|i| {
        let (x, y) = (i % WIDTH, i / WIDTH);
        let around = [(x > 0).then(|| i - 1), (x + 1 < WIDTH).then(|| i + 1), (y > 0).then(|| i - WIDTH), (y + 1 < HEIGHT).then(|| i + WIDTH)].map(|n| n.map(|n| map[n]));
        if map[i] == 0 || around.contains(&Some(map[i])) { return map[i]; }
        let count = |v: u8| around.iter().filter(|n| **n == Some(v)).count();
        around.iter().flatten().copied().filter(|v| *v != 0).max_by_key(|v| (count(*v), *v)).unwrap_or(map[i])
    }).collect()
}

/// The map around its middle, as high as [`MAX_STRIPS`] of up to `octets` allow.
fn fit(map: &[u8], look: Look, octets: usize) -> Option<Vec<Vec<u8>>> {
    (0..HEIGHT / 2 - 8).step_by(4).find_map(|off| cut(&map[off * WIDTH..(HEIGHT - off) * WIDTH], look, octets).filter(|s| s.len() <= MAX_STRIPS))
}

/// As few strips as possible, each at most `octets`.
fn cut(map: &[u8], look: Look, octets: usize) -> Option<Vec<Vec<u8>>> { cut_rows(map, WIDTH, look.depth(), look.palette(), octets) }

/// The same for any picture of `width`: its values row by row, the colours of the values (empty: shades from black to white).
pub(crate) fn cut_rows(values: &[u8], width: usize, depth: png::BitDepth, palette: &[Rgb], octets: usize) -> Option<Vec<Vec<u8>>> {
    let height = values.len() / width;
    let mut out = Vec::new();
    let mut top = 0;
    while top < height {
        let fits = |rows: usize| encode(&values[top * width..(top + rows) * width], width, depth, palette).ok().filter(|b| b.len() <= octets);
        // More rows are hardly ever smaller: halve the range.
        let (mut low, mut high, mut best) = (1, height - top, None);
        while low <= high {
            let rows = (low + high) / 2;
            match fits(rows) {
                Some(b) => { best = Some((rows, b)); low = rows + 1; }
                None => high = rows - 1,
            }
        }
        let (rows, png) = best?;
        out.push(png);
        top += rows;
    }
    Some(out)
}

/// Rows of a picture as a PNG with as many bits per pixel as `depth` says.
pub(crate) fn encode(rows: &[u8], width: usize, depth: png::BitDepth, palette: &[Rgb]) -> Result<Vec<u8>, png::EncodingError> {
    let bits = depth as usize;
    let packed: Vec<u8> = rows.chunks(width).flat_map(|r| r.chunks(8 / bits).map(|c| c.iter().enumerate().fold(0u8, |b, (i, v)| b | (v << (8 - bits * (i + 1)))))).collect();
    let mut out = Vec::new();
    let mut e = png::Encoder::new(&mut out, width as u32, (rows.len() / width) as u32);
    if palette.is_empty() {
        e.set_color(png::ColorType::Grayscale);
    } else {
        e.set_color(png::ColorType::Indexed);
        e.set_palette(palette.concat());
    }
    e.set_depth(depth);
    e.set_compression(png::Compression::High);
    e.set_filter(png::Filter::NoFilter);
    let mut w = e.write_header()?;
    w.write_image_data(&packed)?;
    w.finish()?;
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Width, height and the pixels of a strip.
    fn read(png: &[u8]) -> (usize, usize, Vec<Rgb>) {
        let mut d = png::Decoder::new(Cursor::new(png));
        d.set_transformations(png::Transformations::normalize_to_color8());
        let mut r = d.read_info().unwrap();
        let mut buf = vec![0; r.output_buffer_size().unwrap()];
        let i = r.next_frame(&mut buf).unwrap();
        (i.width as usize, i.height as usize, buf[..i.buffer_size()].chunks_exact(i.color_type.samples()).map(|p| if p.len() < 3 { [p[0]; 3] } else { [p[0], p[1], p[2]] }).collect())
    }

    #[test]
    fn a_view_finds_its_place_and_its_address() {
        // Tile 12/2234/1420 covers the centre of Vienna.
        let v = View::at(48.2082, 16.3738, WIDE).unwrap();
        assert_eq!((v.x as usize / TILE, v.y as usize / TILE), (2234, 1420));
        for look in Look::ALL { assert_eq!(View::parse(&v.file(look, 3)), Some((v, look, 3, STRIP_OCTETS))); }
        for bad in ["map-12-1-1-1.png", "map-12-1-1-1-1-1.png", "map-3-1-1-1-1.png", "map-12-1048576-1-1-1.png", "map-12--1-1-1-1.png", "map-12-1-1-0-1.png", "map-12-1-1-5-1.png", "width-120.png"] { assert_eq!(View::parse(bad), None, "{bad}"); }
        for (lat, lon) in [(86.0, 0.0), (f64::NAN, 0.0), (0.0, 181.0)] { assert_eq!(View::at(lat, lon, WIDE), None); }
        // At the edge of the world the map goes on on the other side.
        let edge = View::at(0.0, 180.0, WIDE).unwrap().tiles();
        assert!(edge.iter().any(|t| t.x == 0) && edge.iter().any(|t| t.x == 4095), "{edge:?}");
        assert!(View::at(85.0, 0.0, WIDE).unwrap().tiles().iter().all(|t| t.y < 4096));
    }

    #[tokio::test]
    async fn strips_fit_into_one_answer_and_join_to_the_map() {
        let maps = Maps::default();
        let v = View::at(48.2, 16.4, MID).unwrap();
        // Wood, water, streets and names, irregular as on a real map.
        let pixel = |x: usize, y: usize| match (x * 7919 + y * 104_729 + x * y * 31) % 97 { 0..=8 => [60; 3], _ => match (x / 9 + y / 7) % 4 { 0 => [173, 209, 158], 1 => [170, 211, 223], 2 => [217, 208, 201], _ => [255; 3] } };
        maps.fill(v, pixel);
        let tiles = v.tiles().into_iter().map(|t| (t, maps.tiles.lock().unwrap()[&t].1.clone().unwrap())).collect();
        for look in Look::ALL {
            let strips = maps.strips(v, look).await.unwrap();
            assert!(strips.len() > 1 && strips.iter().all(|s| s.len() <= STRIP_OCTETS), "{look:?} {:?}", strips.iter().map(Vec::len).collect::<Vec<_>>());
            let parts: Vec<_> = strips.iter().map(|s| read(s)).collect();
            let height = parts.iter().map(|p| p.1).sum::<usize>();
            assert!(parts.iter().all(|p| p.0 == WIDTH) && strips.len() <= MAX_STRIPS && height <= HEIGHT && height % 8 == 0, "{look:?} {} {height}", strips.len());
            let all: Vec<Rgb> = parts.into_iter().flat_map(|p| p.2).collect();
            let shades = [0, 85, 170, 255].map(|v| [v; 3]);
            let colour = |v: u8| match look { Look::BlackWhite => [v * 255; 3], Look::Grey => shades[v as usize], _ => look.palette()[v as usize] };
            let whole: Vec<Rgb> = draw(v, look, &tiles).into_iter().map(colour).collect();
            let off = (HEIGHT - height) / 2 * WIDTH;
            assert_eq!(all, whole[off..whole.len() - off], "{look:?}: the same above and below the middle");
            let middle = height / 2 * WIDTH + WIDTH / 2;
            assert_eq!((all[middle], all[middle + 4]), (if look == Look::Colours8 { [210, 0, 0] } else { [0; 3] }, [255; 3]), "the mark in the middle");
        }
    }

    #[test]
    fn colours_of_the_map_find_their_value() {
        // Name, railway, houses, street, meadow, wood, water.
        let map = [[30, 30, 30], [140, 140, 140], [217, 208, 201], [255, 255, 255], [205, 235, 176], [173, 209, 158], [170, 211, 223]];
        assert_eq!(map.map(|c| Look::Colours8.value(c)), [0, 1, 2, 3, 4, 5, 6]);
        assert_eq!(map.map(|c| Look::Colours4.value(c)), [0, 0, 1, 3, 3, 2, 1]);
        assert_eq!(map.map(|c| Look::Grey.value(c)), [0, 1, 2, 3, 3, 2, 2]);
    }

    #[test]
    fn specks_go_and_names_stay() {
        let mut map = vec![3u8; WIDTH * HEIGHT];
        for (i, v) in [(0, 2), (5 * WIDTH + 5, 2), (9 * WIDTH + 9, 0), (20 * WIDTH + 20, 1), (20 * WIDTH + 21, 1), (WIDTH * HEIGHT - 1, 2)] { map[i] = v; }
        let after = without_specks(map);
        assert_eq!(after.iter().enumerate().filter(|(_, v)| **v != 3).map(|(i, v)| (i, *v)).collect::<Vec<_>>(), [(9 * WIDTH + 9, 0), (20 * WIDTH + 20, 1), (20 * WIDTH + 21, 1)]);
    }

    #[tokio::test]
    async fn a_drawn_map_has_no_specks() {
        let maps = Maps::default();
        let v = View::at(48.2, 16.4, MID).unwrap();
        maps.fill(v, |x, y| if x % 20 == 0 && y % 20 == 0 { [217, 208, 201] } else { [255; 3] });
        let pixels: Vec<Rgb> = maps.strips(v, Look::Grey).await.unwrap().iter().flat_map(|s| read(s).2).collect();
        assert!(pixels.iter().all(|c| [[0; 3], [255; 3]].contains(c)));
    }

    #[tokio::test]
    async fn a_radio_that_takes_larger_pictures_gets_fewer_strips_or_the_whole_map() {
        assert_eq!([0, 540, 541, 545, 600, 1396, 8188, 100_000].map(strip_octets), [541, 541, 541, 541, 600, 1300, 8000, 8000]);
        let v = View::at(48.2, 16.4, MID).unwrap();
        assert_eq!(v.file_of(Look::Grey, 2, STRIP_OCTETS), v.file(Look::Grey, 2));
        for octets in [600, 1300, 8000] { assert_eq!(View::parse(&v.file_of(Look::Grey, 2, octets)), Some((v, Look::Grey, 2, octets))); }
        // Only the sizes that this server gives out: no radio makes it draw a map for every number.
        for bad in [v.file_of(Look::Grey, 0, 1234), v.file_of(Look::Grey, 0, 8100), v.file_of(Look::Grey, 0, 500), format!("map-{}-{}-{}-1-0-541.png", v.z, v.x, v.y), format!("map-{}-{}-{}-1-0-1300-1.png", v.z, v.x, v.y)] {
            assert_eq!(View::parse(&bad), None, "{bad}");
        }
        let maps = Maps::default();
        let pixel = |x: usize, y: usize| match (x * 7919 + y * 104_729 + x * y * 31) % 97 { 0..=8 => [60; 3], _ => match (x / 9 + y / 7) % 4 { 0 => [173, 209, 158], 1 => [170, 211, 223], 2 => [217, 208, 201], _ => [255; 3] } };
        maps.fill(v, pixel);
        for look in Look::ALL {
            let small = maps.strips(v, look).await.unwrap();
            let larger = maps.strips_of(v, look, 1300).await.unwrap();
            let whole = maps.strips_of(v, look, PICTURE_OCTETS).await.unwrap();
            assert!(small.len() > larger.len() && larger.len() > 1 && larger.iter().all(|s| s.len() <= 1300), "{look:?} {:?}", larger.iter().map(Vec::len).collect::<Vec<_>>());
            assert!(whole.len() == 1 && whole[0].len() <= PICTURE_OCTETS, "{look:?} {:?}", whole.iter().map(Vec::len).collect::<Vec<_>>());
            // One picture is the whole map, and larger strips join to the same map.
            let (width, height, pixels) = read(&whole[0]);
            assert_eq!((width, height), (WIDTH, HEIGHT), "{look:?}");
            let joined: Vec<Rgb> = larger.iter().flat_map(|s| read(s).2).collect();
            let rows = joined.len() / WIDTH;
            let top = (HEIGHT - rows) / 2 * WIDTH;
            assert!(joined[..] == pixels[top..top + rows * WIDTH], "{look:?}: {rows} rows");
        }
        // The strips of one size stay what they were when another size is drawn.
        assert!(maps.strips(v, Look::Grey).await.unwrap().iter().all(|s| s.len() <= STRIP_OCTETS));
    }

    #[tokio::test]
    async fn a_map_with_little_on_it_keeps_its_height() {
        let maps = Maps::default();
        let v = View::at(48.2, 16.4, NEAR).unwrap();
        maps.fill(v, |x, _| if x % 64 < 8 { [255; 3] } else { [217, 208, 201] });
        for look in Look::ALL { assert_eq!(maps.strips(v, look).await.unwrap().iter().map(|s| read(s).1).sum::<usize>(), HEIGHT); }
    }

    #[tokio::test]
    async fn a_large_dark_area_becomes_white() {
        let maps = Maps::default();
        let v = View::at(48.2, 16.4, MID).unwrap();
        maps.fill(v, |_, _| [120; 3]);
        let strips = maps.strips(v, Look::BlackWhite).await.unwrap();
        assert_eq!(strips.len(), 1);
        assert!(read(&strips[0]).2.iter().filter(|c| **c == [0; 3]).count() < 100, "only the mark is black");
        maps.fail(View::at(10.0, 10.0, WIDE).unwrap());
        assert!(maps.strips(View::at(10.0, 10.0, WIDE).unwrap(), Look::Grey).await.is_none());
    }

    #[test]
    fn a_tile_is_read_in_every_colour_type_and_nothing_else() {
        for (color, bytes) in [(png::ColorType::Grayscale, 1), (png::ColorType::Rgb, 3), (png::ColorType::Rgba, 4)] {
            let mut out = Vec::new();
            let mut e = png::Encoder::new(&mut out, 256, 256);
            e.set_color(color);
            e.write_header().unwrap().write_image_data(&vec![200; TILE * TILE * bytes]).unwrap();
            assert_eq!(colours(&out).unwrap(), vec![[200; 3]; TILE * TILE], "{color:?}");
        }
        assert!(colours(b"<html>blocked</html>").is_err());
        assert!(colours(include_bytes!("../assets/wap/width-120.png")).is_err(), "another size");
    }

    #[test]
    fn the_cache_has_an_end() {
        let maps = Maps::default();
        for x in 0..MAX_TILES as u32 + 20 { maps.keep(TileId { z: 12, x, y: 0 }, None); }
        let tiles = maps.tiles.lock().unwrap();
        assert!(tiles.len() == MAX_TILES && tiles.contains_key(&TileId { z: 12, x: MAX_TILES as u32 + 19, y: 0 }));
    }
}
