//! Own pictures for radios (WAP): what an admin uploads, made small enough for a radio.
//!
//! A station passes on what fits into one answer, so a picture goes out as strips
//! below each other, like a map ([`crate::wap_map`]). It is scaled to the width of a
//! display at most and brought down to a few colours ([`Look`]). Where that is still
//! too much for the strips its [`Size`] allows, it gets narrower. The config keeps
//! the finished picture, one small PNG, as text.

use std::io::Cursor;

use base64::Engine;
use serde::{Deserialize, Serialize};

use crate::wap_map::{cut_rows, encode, light, Rgb, MAX_STRIPS, STRIP_OCTETS, WIDTH};

/// Octets of an upload.
pub const UPLOAD_MAX: usize = 1024 * 1024;
/// Pixels of a side of an upload.
const SIDE_MAX: u32 = 1024;
/// A picture that would have to get narrower than this is refused.
const WIDTH_MIN: usize = 48;
const HEIGHT_MAX: usize = 3 * WIDTH;
/// Characters of a kept picture: all strips with room to spare.
const KEPT_MAX: usize = 16 * 1024;

/// What is left of the colours.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Look {
    /// Up to 16 colours that suit the picture.
    #[default]
    Colours,
    /// Four shades.
    Grey,
    /// Dots; their density makes the shades.
    BlackWhite,
}

/// How long a picture may take on air: the strips it is cut into.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Size {
    Small,
    #[default]
    Large,
}

impl Size {
    pub fn strips(self) -> usize { match self { Self::Small => MAX_STRIPS / 2, Self::Large => MAX_STRIPS } }
}

/// A picture as a radio gets it: its values row by row and their colours (empty: shades from black to white).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Picture {
    pub width: usize,
    pub height: usize,
    depth: png::BitDepth,
    palette: Vec<Rgb>,
    values: Vec<u8>,
}

impl Picture {
    /// From top to bottom, each small enough for one answer of a radio that takes no more than one small packet.
    pub fn strips(&self) -> Option<Vec<Vec<u8>>> { self.strips_of(STRIP_OCTETS) }

    /// The same in strips of up to `octets` (see [`crate::wap_map::strip_octets`]): one when the whole picture fits.
    pub fn strips_of(&self, octets: usize) -> Option<Vec<Vec<u8>>> { cut_rows(&self.values, self.width, self.depth, &self.palette, octets) }

    /// As the config keeps it.
    pub fn text(&self) -> Result<String, String> {
        let png = encode(&self.values, self.width, self.depth, &self.palette).map_err(|e| e.to_string())?;
        Ok(base64::engine::general_purpose::STANDARD.encode(png))
    }

    /// A kept picture. Refused unless a radio can load it as it is.
    pub fn kept(text: &str) -> Result<Self, String> {
        if text.is_empty() { return Err("choose a picture".into()); }
        let unreadable = || "the picture is not one this server has made".to_owned();
        if text.len() > KEPT_MAX { return Err(unreadable()); }
        let png = base64::engine::general_purpose::STANDARD.decode(text).map_err(|_| unreadable())?;
        let picture = Self::read(&png).ok_or_else(unreadable)?;
        match picture.strips() {
            Some(s) if s.len() <= Size::Large.strips() => Ok(picture),
            _ => Err("the picture is too large for a radio".into()),
        }
    }

    fn read(png: &[u8]) -> Option<Self> {
        let mut reader = png::Decoder::new(Cursor::new(png)).read_info().ok()?;
        let info = reader.info();
        let (width, height, depth) = (info.width as usize, info.height as usize, info.bit_depth);
        let bits = match depth { png::BitDepth::One => 1, png::BitDepth::Two => 2, png::BitDepth::Four => 4, _ => return None };
        let palette: Vec<Rgb> = match info.color_type {
            png::ColorType::Grayscale => Vec::new(),
            png::ColorType::Indexed => info.palette.as_deref()?.chunks_exact(3).map(|c| [c[0], c[1], c[2]]).collect(),
            _ => return None,
        };
        if width == 0 || width > WIDTH || height == 0 || height > HEIGHT_MAX { return None; }
        let mut buf = vec![0; reader.output_buffer_size()?];
        let frame = reader.next_frame(&mut buf).ok()?;
        let values: Vec<u8> = buf[..frame.buffer_size()].chunks(frame.line_size)
            .flat_map(|row| (0..width).map(move |x| (row[x * bits / 8] >> (8 - bits - x * bits % 8)) & ((1 << bits) - 1)))
            .collect();
        let known = palette.is_empty() || values.iter().all(|v| (*v as usize) < palette.len());
        (values.len() == width * height && known).then_some(Self { width, height, depth, palette, values })
    }
}

/// `<stamp>-<strip>.png`: the address of a strip. Another picture has another stamp,
/// so that no radio shows a strip it has kept of the old one.
pub fn file(text: &str, strip: usize) -> String { file_of(text, strip, STRIP_OCTETS) }

/// The same for strips of up to `octets`, which are other pictures: `<stamp>-<strip>-<octets>.png`.
pub fn file_of(text: &str, strip: usize, octets: usize) -> String {
    if octets == STRIP_OCTETS { format!("{}-{strip}.png", stamp(text)) } else { format!("{}-{strip}-{octets}.png", stamp(text)) }
}

/// The strip a file name stands for and the octets a strip may have, if it is one of this picture.
pub fn strip_of(text: &str, file: &str) -> Option<(usize, usize)> {
    let (stamp_of, rest) = file.strip_suffix(".png")?.split_once('-')?;
    if stamp_of != stamp(text) { return None; }
    match rest.split_once('-') {
        Some((strip, octets)) => {
            let octets: usize = octets.parse().ok()?;
            (octets != STRIP_OCTETS && crate::wap_map::strip_octets(octets) == octets).then_some(())?;
            Some((strip.parse().ok()?, octets))
        }
        None => Some((rest.parse().ok()?, STRIP_OCTETS)),
    }
}

fn stamp(text: &str) -> String { format!("{:x}", md5::compute(text))[..8].to_owned() }

/// An upload (a PNG) as a picture for radios, as wide as fits into the strips of `size`.
pub fn prepare(upload: &[u8], look: Look, size: Size) -> Result<Picture, String> {
    let source = Source::read(upload)?;
    let mut width = source.width.min(WIDTH);
    loop {
        let scaled = source.scaled(width);
        if scaled.height <= HEIGHT_MAX {
            for way in look.ways() {
                let picture = way(&scaled);
                if picture.strips().is_some_and(|s| s.len() <= size.strips()) { return Ok(picture); }
            }
        }
        if width <= WIDTH_MIN { return Err("the picture does not fit, even small: try another look".into()); }
        width = width.saturating_sub(16).max(WIDTH_MIN);
    }
}

impl Look {
    /// The picture in this look, the best way first.
    fn ways(self) -> &'static [fn(&Source) -> Picture] {
        match self {
            Self::Colours => &[coloured_16, coloured_8],
            Self::Grey => &[shaded],
            Self::BlackWhite => &[dotted],
        }
    }
}

/// An upload: its pixels, on white where it lets through.
struct Source { width: usize, height: usize, rgb: Vec<Rgb> }

impl Source {
    fn read(png: &[u8]) -> Result<Self, String> {
        let unreadable = || "this is not a picture the server can read".to_owned();
        if png.len() > UPLOAD_MAX { return Err(format!("the picture has {} KB, at most {} KB", png.len() / 1024, UPLOAD_MAX / 1024)); }
        let mut decoder = png::Decoder::new(Cursor::new(png));
        decoder.set_transformations(png::Transformations::normalize_to_color8());
        let mut reader = decoder.read_info().map_err(|_| unreadable())?;
        let (width, height) = (reader.info().width, reader.info().height);
        if width == 0 || height == 0 || width > SIDE_MAX || height > SIDE_MAX {
            return Err(format!("the picture has {width} x {height} pixels, at most {SIDE_MAX} x {SIDE_MAX}"));
        }
        let mut buf = vec![0; reader.output_buffer_size().ok_or_else(unreadable)?];
        let frame = reader.next_frame(&mut buf).map_err(|_| unreadable())?;
        let samples = frame.color_type.samples();
        let rgb = buf[..frame.buffer_size()].chunks_exact(samples).map(|p| {
            let (colour, solid): (Rgb, u32) = match samples {
                1 => ([p[0]; 3], 255),
                2 => ([p[0]; 3], p[1] as u32),
                3 => ([p[0], p[1], p[2]], 255),
                _ => ([p[0], p[1], p[2]], p[3] as u32),
            };
            colour.map(|v| ((v as u32 * solid + 255 * (255 - solid) + 127) / 255) as u8)
        }).collect();
        Ok(Self { width: width as usize, height: height as usize, rgb })
    }

    /// `width` pixels wide: every new pixel is the mean of what it covers.
    fn scaled(&self, width: usize) -> Self {
        if width >= self.width { return Self { width: self.width, height: self.height, rgb: self.rgb.clone() }; }
        let height = ((self.height * width + self.width / 2) / self.width).max(1);
        // The old pixels a new one covers, and how much of each.
        let cover = |old: usize, new: usize| -> Vec<Vec<(usize, f32)>> {
            let step = old as f32 / new as f32;
            (0..new).map(|i| {
                let (from, to) = (i as f32 * step, (i + 1) as f32 * step);
                (from as usize..(to.ceil() as usize).min(old)).map(|o| (o, (to.min(o as f32 + 1.0) - from.max(o as f32)).max(0.0))).collect()
            }).collect()
        };
        let (across, down) = (cover(self.width, width), cover(self.height, height));
        let rgb = down.iter().flat_map(|rows| across.iter().map(move |columns| {
            let (mut sum, mut all) = ([0f32; 3], 0f32);
            for (y, part_y) in rows {
                for (x, part_x) in columns {
                    let pixel = self.rgb[y * self.width + x];
                    for c in 0..3 { sum[c] += pixel[c] as f32 * part_y * part_x; }
                    all += part_y * part_x;
                }
            }
            sum.map(|s| (s / all.max(f32::MIN_POSITIVE)).round().clamp(0.0, 255.0) as u8)
        })).collect();
        Self { width, height, rgb }
    }

    /// How light each pixel is, 0 to 255, stretched so that the darkest are black and the lightest white.
    fn light(&self) -> Vec<f32> {
        let light: Vec<u32> = self.rgb.iter().map(|c| light(*c)).collect();
        let mut sorted = light.clone();
        sorted.sort_unstable();
        let (low, high) = (sorted[sorted.len() / 100], sorted[sorted.len() - 1 - sorted.len() / 100]);
        // A picture of nearly one shade stays as it is.
        if high < low + 32 { return light.into_iter().map(|l| l as f32).collect(); }
        light.into_iter().map(|l| (l.clamp(low, high) - low) as f32 * 255.0 / (high - low) as f32).collect()
    }

    fn picture(&self, depth: png::BitDepth, palette: Vec<Rgb>, values: Vec<u8>) -> Picture {
        Picture { width: self.width, height: self.height, depth, palette, values }
    }
}

/// Black and white dots (Floyd-Steinberg): what a pixel is too light or too dark goes to its neighbours.
fn dotted(s: &Source) -> Picture {
    let mut light = s.light();
    let mut values = vec![0u8; light.len()];
    for y in 0..s.height {
        for x in 0..s.width {
            let i = y * s.width + x;
            let white = light[i] >= 128.0;
            values[i] = u8::from(white);
            let rest = light[i] - if white { 255.0 } else { 0.0 };
            for (dx, dy, share) in [(1i64, 0usize, 7.0), (-1, 1, 3.0), (0, 1, 5.0), (1, 1, 1.0)] {
                let to = x as i64 + dx;
                if to >= 0 && (to as usize) < s.width && y + dy < s.height { light[(y + dy) * s.width + to as usize] += rest * share / 16.0; }
            }
        }
    }
    s.picture(png::BitDepth::One, Vec::new(), values)
}

/// Four shades of grey.
fn shaded(s: &Source) -> Picture {
    let values = s.light().into_iter().map(|l| (l * 3.0 / 255.0 + 0.5) as u8).collect();
    s.picture(png::BitDepth::Two, Vec::new(), calm(values, s.width))
}

fn coloured_16(s: &Source) -> Picture { coloured(s, 16) }
fn coloured_8(s: &Source) -> Picture { coloured(s, 8) }

/// So many colours that suit the picture.
fn coloured(s: &Source, colours: usize) -> Picture {
    let palette = palette(&s.rgb, colours);
    let values = s.rgb.iter().map(|c| nearest(&palette, *c) as u8).collect();
    s.picture(png::BitDepth::Four, palette, calm(values, s.width))
}

fn nearest(palette: &[Rgb], c: Rgb) -> usize {
    let far = |p: &Rgb| (0..3).map(|i| (c[i] as i32 - p[i] as i32).pow(2)).sum::<i32>();
    palette.iter().enumerate().min_by_key(|(_, p)| far(p)).map_or(0, |(i, _)| i)
}

/// Median cut: the pixels are halved along the colour they differ most in, until there
/// are as many heaps as colours. Then every colour moves to the mean of the pixels nearest to it.
fn palette(pixels: &[Rgb], colours: usize) -> Vec<Rgb> {
    // The colour a heap is widest in, and how wide.
    let spread = |heap: &[Rgb]| (0..3).map(|c| {
        let (low, high) = heap.iter().fold((255u8, 0u8), |(low, high), p| (low.min(p[c]), high.max(p[c])));
        (high.saturating_sub(low), c)
    }).max().unwrap_or((0, 0));
    let mut heaps: Vec<Vec<Rgb>> = vec![pixels.to_vec()];
    while heaps.len() < colours {
        // The heap with most to gain: wide in a colour, and many pixels.
        let widest = heaps.iter().enumerate().map(|(i, h)| (i, spread(h), h.len())).filter(|(_, (wide, _), _)| *wide > 0)
            .max_by_key(|(_, (wide, _), pixels)| (*wide as f64 * (*pixels as f64).sqrt()) as u64);
        let Some((at, (_, colour), _)) = widest else { break };
        let mut heap = heaps.swap_remove(at);
        heap.sort_unstable_by_key(|p| p[colour]);
        let upper = heap.split_off(heap.len() / 2);
        heaps.push(heap);
        heaps.push(upper);
    }
    let mean = |sum: [u64; 3], n: u64| sum.map(|s| (s / n.max(1)) as u8);
    let mut palette: Vec<Rgb> = heaps.iter().map(|h| mean(h.iter().fold([0u64; 3], |s, p| [s[0] + p[0] as u64, s[1] + p[1] as u64, s[2] + p[2] as u64]), h.len() as u64)).collect();
    for _ in 0..4 {
        let mut sums = vec![([0u64; 3], 0u64); palette.len()];
        for p in pixels {
            let (sum, n) = &mut sums[nearest(&palette, *p)];
            for c in 0..3 { sum[c] += p[c] as u64; }
            *n += 1;
        }
        for (colour, (sum, n)) in palette.iter_mut().zip(sums) { if n > 0 { *colour = mean(sum, n); } }
    }
    palette.sort_unstable_by_key(|c| (light(*c), *c));
    palette.dedup();
    palette
}

/// A single pixel of its own takes the value most of its neighbours have: it costs octets and shows nothing.
fn calm(values: Vec<u8>, width: usize) -> Vec<u8> {
    let height = values.len() / width;
    (0..values.len()).map(|i| {
        let (x, y) = (i % width, i / width);
        let around = [(x > 0).then(|| i - 1), (x + 1 < width).then(|| i + 1), (y > 0).then(|| i - width), (y + 1 < height).then(|| i + width)].map(|n| n.map(|n| values[n]));
        if around.contains(&Some(values[i])) { return values[i]; }
        let count = |v: u8| around.iter().filter(|n| **n == Some(v)).count();
        around.iter().flatten().copied().max_by_key(|v| (count(*v), *v)).unwrap_or(values[i])
    }).collect()
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::wap_map::STRIP_OCTETS;

    /// A PNG as a dashboard sends it: red, green, blue and how solid.
    pub(crate) fn upload(width: usize, height: usize, pixel: impl Fn(usize, usize) -> [u8; 4]) -> Vec<u8> {
        let mut out = Vec::new();
        let mut e = png::Encoder::new(&mut out, width as u32, height as u32);
        e.set_color(png::ColorType::Rgba);
        e.set_depth(png::BitDepth::Eight);
        let mut w = e.write_header().unwrap();
        w.write_image_data(&(0..width * height).flat_map(|i| pixel(i % width, i / width)).collect::<Vec<u8>>()).unwrap();
        w.finish().unwrap();
        out
    }

    /// A photo: soft shades with grain, sky above land.
    pub(crate) fn photo(x: usize, y: usize) -> [u8; 4] {
        let grain = ((x * 7919 + y * 104_729 + x * y * 31) % 23) as i32 - 11;
        let (r, g, b) = if y < 150 + x / 8 { (70 + y as i32 / 2, 120 + y as i32 / 3, 215) } else { (60 + x as i32 / 5, 120 - y as i32 / 6, 50) };
        [r + grain, g + grain, b + grain].map(|v| v.clamp(0, 255) as u8).into_iter().chain([255]).collect::<Vec<u8>>().try_into().unwrap()
    }

    /// A sign: a few flat colours.
    pub(crate) fn sign(x: usize, y: usize) -> [u8; 4] {
        let inside = (40..370).contains(&x) && (30..250).contains(&y);
        let disc = (x as i32 - 120).pow(2) + (y as i32 - 140).pow(2) < 70 * 70;
        if disc { [220, 40, 40, 255] } else if inside { [20, 60, 140, 255] } else { [255, 255, 255, 255] }
    }

    /// The pixels of a PNG.
    pub(crate) fn pixels(png: &[u8]) -> (usize, usize, Vec<Rgb>) {
        let mut d = png::Decoder::new(Cursor::new(png));
        d.set_transformations(png::Transformations::normalize_to_color8());
        let mut r = d.read_info().unwrap();
        let mut buf = vec![0; r.output_buffer_size().unwrap()];
        let i = r.next_frame(&mut buf).unwrap();
        (i.width as usize, i.height as usize, buf[..i.buffer_size()].chunks_exact(i.color_type.samples()).map(|p| if p.len() < 3 { [p[0]; 3] } else { [p[0], p[1], p[2]] }).collect())
    }

    #[test]
    fn a_photo_fits_into_the_strips_of_its_size_in_every_look() {
        let photo = upload(416, 312, photo);
        for look in [Look::Colours, Look::Grey, Look::BlackWhite] {
            let mut widths = Vec::new();
            for size in [Size::Large, Size::Small] {
                let picture = prepare(&photo, look, size).unwrap_or_else(|e| panic!("{look:?} {size:?}: {e}"));
                let strips = picture.strips().unwrap();
                assert!(strips.len() <= size.strips() && strips.iter().all(|s| s.len() <= STRIP_OCTETS), "{look:?} {size:?}: {} strips", strips.len());
                assert!((WIDTH_MIN..=WIDTH).contains(&picture.width) && picture.height == (312 * picture.width + 208) / 416, "{look:?}: {} x {}", picture.width, picture.height);
                // The strips below each other are the picture.
                let whole = pixels(&encode(&picture.values, picture.width, picture.depth, &picture.palette).unwrap()).2;
                let joined: Vec<Rgb> = strips.iter().flat_map(|s| { let (w, _, p) = pixels(s); assert_eq!(w, picture.width); p }).collect();
                assert_eq!(joined, whole, "{look:?} {size:?}");
                widths.push(picture.width);
            }
            assert!(widths[0] >= widths[1], "{look:?}: fewer strips, not a wider picture: {widths:?}");
        }
    }

    #[test]
    fn a_sign_keeps_its_colours_and_its_width() {
        let picture = prepare(&upload(416, 280, sign), Look::Colours, Size::Large).unwrap();
        assert_eq!((picture.width, picture.height), (WIDTH, 140));
        // The colours of the sign, and what lies between them at its edges.
        for colour in [[220, 40, 40], [20, 60, 140], [255, 255, 255]] { assert!(picture.palette.contains(&colour), "{colour:?} in {:?}", picture.palette); }
        let at = |x: usize, y: usize| picture.palette[picture.values[y * picture.width + x] as usize];
        assert_eq!((at(60, 70), at(100, 30), at(5, 5)), ([220, 40, 40], [20, 60, 140], [255, 255, 255]));
        // In grey the darkest of it is black, in black and white there are only the two.
        let grey = prepare(&upload(416, 280, sign), Look::Grey, Size::Large).unwrap();
        assert!(grey.palette.is_empty() && grey.values.iter().all(|v| *v <= 3) && grey.values.contains(&0) && grey.values.contains(&3));
        let dots = prepare(&upload(416, 280, sign), Look::BlackWhite, Size::Large).unwrap();
        assert!(dots.values.iter().all(|v| *v <= 1) && dots.values[5 * dots.width + 5] == 1);
    }

    #[test]
    fn a_small_picture_is_not_made_larger_and_see_through_is_white() {
        let picture = prepare(&upload(64, 40, |x, _| if x < 32 { [0, 0, 0, 0] } else { [200, 30, 30, 255] }), Look::Colours, Size::Small).unwrap();
        assert_eq!((picture.width, picture.height), (64, 40));
        assert_eq!(picture.palette, vec![[200, 30, 30], [255, 255, 255]]);
        assert_eq!((picture.values[0], picture.values[63]), (1, 0));
    }

    #[test]
    fn the_config_keeps_a_picture_as_it_is() {
        for look in [Look::Colours, Look::Grey, Look::BlackWhite] {
            let made = prepare(&upload(416, 312, photo), look, Size::Large).unwrap();
            let text = made.text().unwrap();
            assert!(text.len() <= KEPT_MAX, "{} characters", text.len());
            let kept = Picture::kept(&text).unwrap();
            assert_eq!(kept, made, "{look:?}");
            assert_eq!(kept.strips(), made.strips());
        }
    }

    #[test]
    fn what_is_not_a_picture_of_this_server_is_refused() {
        let encoded = |png: &[u8]| base64::engine::general_purpose::STANDARD.encode(png);
        assert_eq!(Picture::kept("").unwrap_err(), "choose a picture");
        for bad in ["no picture", &encoded(b"\x89PNG\r\n\x1a\nrest"), &encoded(&upload(100, 80, photo))] { assert!(Picture::kept(bad).is_err(), "{bad}"); }
        // Too wide, and more strips than a page holds.
        let wide = Picture { width: WIDTH + 8, height: 4, depth: png::BitDepth::One, palette: Vec::new(), values: vec![1; (WIDTH + 8) * 4] };
        assert!(Picture::kept(&wide.text().unwrap()).is_err());
        let mut seed = 1u32;
        let grain: Vec<u8> = (0..WIDTH * 48).map(|_| { seed ^= seed << 13; seed ^= seed >> 17; seed ^= seed << 5; (seed % 16) as u8 }).collect();
        let long = Picture { width: WIDTH, height: 48, depth: png::BitDepth::Four, palette: (0..16).map(|i| [i * 16; 3]).collect(), values: grain };
        assert!(long.strips().unwrap().len() > MAX_STRIPS);
        assert_eq!(Picture::kept(&long.text().unwrap()).unwrap_err(), "the picture is too large for a radio");
        // Uploads.
        assert!(prepare(b"GIF89a", Look::Colours, Size::Large).is_err());
        assert!(prepare(&upload(1025, 2, sign), Look::Colours, Size::Large).unwrap_err().contains("1025 x 2"));
    }

    #[test]
    fn another_picture_has_another_address() {
        let (a, b) = (prepare(&upload(100, 60, sign), Look::Grey, Size::Small).unwrap().text().unwrap(), prepare(&upload(100, 60, photo), Look::Grey, Size::Small).unwrap().text().unwrap());
        assert_eq!(strip_of(&a, &file(&a, 3)), Some((3, STRIP_OCTETS)));
        // Larger strips are other pictures and have other addresses.
        assert_eq!(file_of(&a, 3, STRIP_OCTETS), file(&a, 3));
        assert_eq!(strip_of(&a, &file_of(&a, 0, 1300)), Some((0, 1300)));
        assert_ne!(file_of(&a, 0, 1300), file(&a, 0));
        for bad in [file_of(&a, 0, 1234), file_of(&a, 0, 9000), file_of(&b, 0, 1300), format!("{}-0-541.png", stamp(&a)), format!("{}-0-1300-1.png", stamp(&a))] { assert_eq!(strip_of(&a, &bad), None, "{bad}"); }
        assert_ne!(file(&a, 0), file(&b, 0));
        for bad in [file(&b, 0), "sample.png".into(), format!("{}-x.png", stamp(&a)), format!("{}-1.gif", stamp(&a))] { assert_eq!(strip_of(&a, &bad), None, "{bad}"); }
    }
}
