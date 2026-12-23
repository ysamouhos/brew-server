//! Maps for radios (WAP): a piece of the OpenStreetMap around a place, in black
//! and white and cut into strips.
//!
//! A station passes on what fits into one answer ([`STRIP_OCTETS`]), so a map
//! is several pictures below each other. Black and white keeps a map to about
//! 2 to 5 of them; four colours need two to three times as many.
//!
//! The address of a strip holds the zoom and the point in the middle. All strips
//! of a page therefore show the same map, also when the radio moves on meanwhile.

use std::collections::HashMap;
use std::io::Cursor;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// Zoom of the two maps of a place: the area and the streets.
pub const AREA: u8 = 12;
pub const STREETS: u8 = 15;

pub const WIDTH: usize = 160;
pub const HEIGHT: usize = 120;
/// The largest answer a station can give to a radio.
pub const STRIP_OCTETS: usize = 541;

const TILE: usize = 256;
/// OpenStreetMap asks to keep tiles for at least a week.
const KEEP_TILE: Duration = Duration::from_secs(7 * 24 * 3600);
const MAX_TILES: usize = 200;
const MAX_DRAWN: usize = 40;
/// A station waits 6 s for a page.
const LOAD: Duration = Duration::from_secs(4);
/// A tile that could not be loaded is not asked for again at once.
const KEEP_FAILURE: Duration = Duration::from_secs(20);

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
        ([AREA, STREETS].contains(&self.z) && (self.x as u64) < world && (self.y as u64) < world).then_some(self)
    }

    /// `map-<zoom>-<x>-<y>-<strip>.png`
    pub fn file(&self, strip: usize) -> String { format!("map-{}-{}-{}-{strip}.png", self.z, self.x, self.y) }

    pub fn parse(file: &str) -> Option<(Self, usize)> {
        let mut p = file.strip_prefix("map-")?.strip_suffix(".png")?.split('-');
        let view = Self { z: p.next()?.parse().ok()?, x: p.next()?.parse().ok()?, y: p.next()?.parse().ok()? }.checked()?;
        let strip = p.next()?.parse().ok()?;
        p.next().is_none().then_some((view, strip))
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

/// Brightness of the 256 x 256 pixels of a tile.
type Pixels = Arc<Vec<u8>>;
type Strips = Arc<Vec<Vec<u8>>>;

/// Loaded tiles and drawn maps, in memory only.
#[derive(Default)]
pub struct Maps {
    tiles: Mutex<HashMap<TileId, (Instant, Option<Pixels>)>>,
    drawn: Mutex<HashMap<View, (Instant, Strips)>>,
    /// One map after the other, so two radios do not load the same tiles twice.
    turn: tokio::sync::Mutex<()>,
}

impl Maps {
    /// The strips of a map from top to bottom; `None` when it cannot be loaded.
    pub async fn strips(&self, view: View) -> Option<Strips> {
        tokio::time::timeout(LOAD, self.load(view)).await.unwrap_or_else(|_| {
            tracing::warn!("map for a radio: OpenStreetMap does not answer in time");
            None
        })
    }

    async fn load(&self, view: View) -> Option<Strips> {
        if let Some(s) = self.known(view) { return Some(s); }
        let _turn = self.turn.lock().await;
        if let Some(s) = self.known(view) { return Some(s); }
        let ids = view.tiles();
        let tiles: Vec<Option<Pixels>> = futures_util::future::join_all(ids.iter().map(|id| self.tile(*id))).await;
        let tiles: HashMap<TileId, Pixels> = ids.into_iter().zip(tiles).map(|(id, p)| Some((id, p?))).collect::<Option<_>>()?;
        let strips = Arc::new(cut(&draw(view, &tiles))?);
        let mut drawn = self.drawn.lock().unwrap_or_else(|e| e.into_inner());
        make_room(&mut drawn, MAX_DRAWN, |(at, _)| *at);
        drawn.insert(view, (Instant::now(), strips.clone()));
        Some(strips)
    }

    fn known(&self, view: View) -> Option<Strips> {
        self.drawn.lock().unwrap_or_else(|e| e.into_inner()).get(&view).filter(|(at, _)| at.elapsed() < KEEP_TILE).map(|(_, s)| s.clone())
    }

    async fn tile(&self, id: TileId) -> Option<Pixels> {
        let kept = self.tiles.lock().unwrap_or_else(|e| e.into_inner()).get(&id).cloned();
        if let Some((at, pixels)) = kept {
            if at.elapsed() < if pixels.is_some() { KEEP_TILE } else { KEEP_FAILURE } { return pixels; }
        }
        let url = format!("https://tile.openstreetmap.org/{}/{}/{}.png", id.z, id.x, id.y);
        let pixels = match crate::callsign_db::http_get(&url).await.and_then(|b| brightness(&b)) {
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
    pub fn fill(&self, view: View, pixel: impl Fn(usize, usize) -> u8) {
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

fn brightness(png: &[u8]) -> anyhow::Result<Vec<u8>> {
    let mut decoder = png::Decoder::new(Cursor::new(png));
    decoder.set_transformations(png::Transformations::normalize_to_color8());
    let mut reader = decoder.read_info()?;
    anyhow::ensure!((reader.info().width, reader.info().height) == (TILE as u32, TILE as u32), "not a map tile");
    let mut buf = vec![0; reader.output_buffer_size().ok_or_else(|| anyhow::anyhow!("not a map tile"))?];
    let info = reader.next_frame(&mut buf)?;
    let n = info.color_type.samples();
    let light = |p: &[u8]| if n < 3 { p[0] } else { ((p[0] as u32 * 299 + p[1] as u32 * 587 + p[2] as u32 * 114) / 1000) as u8 };
    Ok(buf[..info.buffer_size()].chunks_exact(n).map(light).collect())
}

/// The map in black (`true`) and white with a mark in the middle.
fn draw(view: View, tiles: &HashMap<TileId, Pixels>) -> Vec<bool> {
    let ((left, top), t, n) = (view.corner(), TILE as i64, 1i64 << view.z);
    let light: Vec<u32> = (0..WIDTH * HEIGHT).map(|i| {
        let (x, y) = (left + (i % WIDTH) as i64, top + (i / WIDTH) as i64);
        let id = TileId { z: view.z, x: x.div_euclid(t).rem_euclid(n) as u32, y: y.div_euclid(t).max(0) as u32 };
        if y < 0 { return 255; }
        tiles.get(&id).map_or(255, |p| p[(y.rem_euclid(t) * t + x.rem_euclid(t)) as usize] as u32)
    }).collect();
    // Black is what is darker than its surroundings: lines and names stay, large areas become white.
    const AROUND: usize = 10;
    const DARKER: u32 = 16;
    const BLACK: u32 = 90;
    let mut sums = vec![0u32; (WIDTH + 1) * (HEIGHT + 1)];
    for y in 0..HEIGHT { for x in 0..WIDTH {
        sums[(y + 1) * (WIDTH + 1) + x + 1] = light[y * WIDTH + x] + sums[y * (WIDTH + 1) + x + 1] + sums[(y + 1) * (WIDTH + 1) + x] - sums[y * (WIDTH + 1) + x];
    } }
    let mean = |x: usize, y: usize| {
        let (x0, x1, y0, y1) = (x.saturating_sub(AROUND), (x + AROUND + 1).min(WIDTH), y.saturating_sub(AROUND), (y + AROUND + 1).min(HEIGHT));
        let at = |x: usize, y: usize| sums[y * (WIDTH + 1) + x];
        (at(x1, y1) + at(x0, y0) - at(x0, y1) - at(x1, y0)) / ((x1 - x0) * (y1 - y0)) as u32
    };
    (0..WIDTH * HEIGHT).map(|i| {
        let (x, y) = (i % WIDTH, i / WIDTH);
        // The mark: a dot in a ring, with a white gap.
        let (dx, dy) = (x as i32 - WIDTH as i32 / 2, y as i32 - HEIGHT as i32 / 2);
        match dx * dx + dy * dy {
            0..=6 => true,
            7..=30 => false,
            31..=48 => true,
            49..=64 => false,
            _ => light[i] < BLACK || light[i] + DARKER <= mean(x, y),
        }
    }).collect()
}

/// As few strips as possible, each at most [`STRIP_OCTETS`].
fn cut(map: &[bool]) -> Option<Vec<Vec<u8>>> {
    let mut out = Vec::new();
    let mut top = 0;
    while top < HEIGHT {
        let fits = |rows: usize| strip(&map[top * WIDTH..(top + rows) * WIDTH]).ok().filter(|b| b.len() <= STRIP_OCTETS);
        // More rows are hardly ever smaller: halve the range.
        let (mut low, mut high, mut best) = (1, HEIGHT - top, None);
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

fn strip(rows: &[bool]) -> Result<Vec<u8>, png::EncodingError> {
    let packed: Vec<u8> = rows.chunks(WIDTH).flat_map(|r| r.chunks(8).map(|c| c.iter().enumerate().fold(0u8, |b, (i, black)| b | (u8::from(!black) << (7 - i))))).collect();
    let mut out = Vec::new();
    let mut e = png::Encoder::new(&mut out, WIDTH as u32, (rows.len() / WIDTH) as u32);
    e.set_color(png::ColorType::Grayscale);
    e.set_depth(png::BitDepth::One);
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

    /// Width, height and the pixels (`true` = black) of a strip.
    fn read(png: &[u8]) -> (usize, usize, Vec<bool>) {
        let mut d = png::Decoder::new(Cursor::new(png));
        d.set_transformations(png::Transformations::normalize_to_color8());
        let mut r = d.read_info().unwrap();
        let mut buf = vec![0; r.output_buffer_size().unwrap()];
        let i = r.next_frame(&mut buf).unwrap();
        (i.width as usize, i.height as usize, buf[..i.buffer_size()].iter().map(|v| *v < 128).collect())
    }

    #[test]
    fn a_view_finds_its_place_and_its_address() {
        // Tile 12/2234/1420 covers the centre of Vienna.
        let v = View::at(48.2082, 16.3738, AREA).unwrap();
        assert_eq!((v.x as usize / TILE, v.y as usize / TILE), (2234, 1420));
        assert_eq!(View::parse(&v.file(3)), Some((v, 3)));
        for bad in ["map-12-1-1.png", "map-12-1-1-1-1.png", "map-3-1-1-1.png", "map-12-1048576-1-1.png", "map-12--1-1-1.png", "width-120.png"] { assert_eq!(View::parse(bad), None, "{bad}"); }
        for (lat, lon) in [(86.0, 0.0), (f64::NAN, 0.0), (0.0, 181.0)] { assert_eq!(View::at(lat, lon, AREA), None); }
        // At the edge of the world the map goes on on the other side.
        let edge = View::at(0.0, 180.0, AREA).unwrap().tiles();
        assert!(edge.iter().any(|t| t.x == 0) && edge.iter().any(|t| t.x == 4095), "{edge:?}");
        assert!(View::at(85.0, 0.0, AREA).unwrap().tiles().iter().all(|t| t.y < 4096));
    }

    #[tokio::test]
    async fn strips_fit_into_one_answer_and_join_to_the_map() {
        let maps = Maps::default();
        let v = View::at(48.2, 16.4, STREETS).unwrap();
        // Lines on a grey area that changes: the lines stay, the area does not.
        maps.fill(v, |x, y| if (x * 7 + y * 3) % 37 == 0 || (x ^ y) % 29 == 0 { 110 } else { 200 });
        let strips = maps.strips(v).await.unwrap();
        assert!(strips.len() > 1 && strips.iter().all(|s| s.len() <= STRIP_OCTETS), "{:?}", strips.iter().map(Vec::len).collect::<Vec<_>>());
        let parts: Vec<_> = strips.iter().map(|s| read(s)).collect();
        assert!(parts.iter().all(|p| p.0 == WIDTH) && parts.iter().map(|p| p.1).sum::<usize>() == HEIGHT);
        let all: Vec<bool> = parts.into_iter().flat_map(|p| p.2).collect();
        let tiles = v.tiles().into_iter().map(|t| (t, maps.tiles.lock().unwrap()[&t].1.clone().unwrap())).collect();
        assert_eq!(all, draw(v, &tiles));
        assert!(all[HEIGHT / 2 * WIDTH + WIDTH / 2] && !all[HEIGHT / 2 * WIDTH + WIDTH / 2 + 4], "the mark in the middle");
        let dark = all.iter().filter(|b| **b).count();
        assert!(dark > WIDTH * HEIGHT / 40 && dark < WIDTH * HEIGHT / 5, "{dark}");
    }

    #[tokio::test]
    async fn a_large_dark_area_becomes_white() {
        let maps = Maps::default();
        let v = View::at(48.2, 16.4, STREETS).unwrap();
        maps.fill(v, |_, _| 120);
        let strips = maps.strips(v).await.unwrap();
        assert_eq!(strips.len(), 1);
        assert!(read(&strips[0]).2.iter().filter(|b| **b).count() < 100, "only the mark is black");
        maps.fail(View::at(10.0, 10.0, AREA).unwrap());
        assert!(maps.strips(View::at(10.0, 10.0, AREA).unwrap()).await.is_none());
    }

    #[test]
    fn a_tile_is_read_in_every_colour_type_and_nothing_else() {
        for (color, bytes) in [(png::ColorType::Grayscale, 1), (png::ColorType::Rgb, 3), (png::ColorType::Rgba, 4)] {
            let mut out = Vec::new();
            let mut e = png::Encoder::new(&mut out, 256, 256);
            e.set_color(color);
            e.write_header().unwrap().write_image_data(&vec![200; TILE * TILE * bytes]).unwrap();
            assert_eq!(brightness(&out).unwrap(), vec![200; TILE * TILE], "{color:?}");
        }
        assert!(brightness(b"<html>blocked</html>").is_err());
        assert!(brightness(include_bytes!("../assets/wap/width-120.png")).is_err(), "another size");
    }

    #[test]
    fn the_cache_has_an_end() {
        let maps = Maps::default();
        for x in 0..MAX_TILES as u32 + 20 { maps.keep(TileId { z: 12, x, y: 0 }, None); }
        let tiles = maps.tiles.lock().unwrap();
        assert!(tiles.len() == MAX_TILES && tiles.contains_key(&TileId { z: 12, x: MAX_TILES as u32 + 19, y: 0 }));
    }
}
