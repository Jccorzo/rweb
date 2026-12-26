//! The icons of the sites that tabs show: which are asked for and when ([`SiteIcons`]), and how one is
//! read ([`SiteIcon::read`]).
//!
//! # From where, and when
//!
//! An icon is at one place, [`PATH`] on the origin of a page, and nowhere else: a page cannot name
//! another one, so an icon tells no other site anything. It is asked for when a page of that origin has
//! come from its server and shows ([`has_come`]), and what the page itself shows is there. An origin is
//! asked once, however many tabs show pages of it, and no longer than one does; what came of that is held
//! in memory. On a disk it is never: a site could know a visitor by it later.
//!
//! Every origin has one state, moved only here:
//!
//! ```text
//!   (none) ──a page of it came──▶ Asked ──its icon was read──▶ Here
//!                                 Asked ──not answered, refused, not an icon──▶ Without
//!                                 Asked ──no tab shows a page of it any more──▶ (none)
//!   Without ──the user has a page of it loaded again──▶ (none)
//!   any ──another one needs its place──▶ (none)
//! ```
//!
//! At most [`MAX_SITES`] are held. One that had to go while a tab shows it is not asked for again until
//! that tab comes from somewhere else, so more sites on screen than that do not push each other out for
//! ever.
//!
//! # What is read
//!
//! ICO, PNG and JPEG, told by the first bytes, whatever the name and the type of the answer say. The
//! bytes are a stranger's: what they say of themselves is checked before anything is made of it, a
//! picture is at most [`MAX_SIDE`] pixels on a side, and what is wrong in any way is no icon.

use std::cmp::Reverse;
use std::collections::HashMap;
use std::io::Cursor;
use std::panic::{AssertUnwindSafe, catch_unwind};

use image::imageops::{self, FilterType};
use image::{ImageFormat, ImageReader, Limits, Rgba, RgbaImage};

use crate::tab::{BrowserTab, LoadState};
use crate::web::TabKey;

/// Where on its origin a site has its icon.
pub const PATH: &str = "/favicon.ico";

/// The most bytes of an answer that is read as an icon.
pub const MAX_BYTES: usize = 256 * 1024;

/// The most pixels on a side of a picture that is read.
pub const MAX_SIDE: u32 = 256;

/// The most pictures in an ICO.
pub const MAX_PICTURES: usize = 64;

/// How many pixels an icon has on a side once it was read.
pub const SIDE: u32 = 32;

/// The most origins whose icon, or that they have none, is held.
pub const MAX_SITES: usize = 64;

/// The least contrast between an icon and what is under it at which it is seen, counted as for text
/// (1 is none, 21 is black on white).
const SEEN: f32 = 1.6;

/// How coloured an icon is at least that is told by it from a grey as bright as it is.
const COLOURED: f32 = 0.2;

// --- Which, and when -----------------------------------------------------------------------------

/// The origin whose icon stands beside the title of `tab`: that of its address, as the title is.
pub fn site_of(tab: &BrowserTab) -> Option<&str> {
    tab.address().map(|address| address.origin.as_str())
}

/// Whether the page at the address of `tab` came from its server and shows. One that is on its way did
/// not, whatever shows meanwhile, nor did one that failed or was not shown, nor one whose server only
/// sent the tab on to another origin: the page of that can be there while the address is still the old
/// one.
pub fn has_come(tab: &BrowserTab) -> bool {
    let LoadState::Ready { address } = tab.load_state() else {
        return false;
    };
    let page = tab.page_context();
    page.is_none_or(|page| page.origin == address.origin)
}

/// What is known of the icon of an origin.
#[derive(Debug)]
enum Known<T> {
    /// It was asked for, and there is no answer yet.
    Asked,
    /// It is here.
    Here(T),
    /// There is none, and why.
    Without(String),
}

#[derive(Debug)]
struct Site<T> {
    icon: Known<T>,
    /// Whether a tab shows a page of it.
    shown: bool,
    /// When a page of it last came, or was the last one to be left.
    used: u64,
}

/// The icons of the sites, as whoever draws them holds one (`T`). See the module documentation.
#[derive(Debug)]
pub struct SiteIcons<T> {
    sites: HashMap<String, Site<T>>,
    /// The origin each tab last had a page of.
    came: HashMap<TabKey, String>,
    /// Counts up with every use.
    now: u64,
    /// Those that had to go.
    gone: Vec<T>,
}

impl<T> Default for SiteIcons<T> {
    fn default() -> Self {
        Self {
            sites: HashMap::new(),
            came: HashMap::new(),
            now: 0,
            gone: Vec::new(),
        }
    }
}

impl<T> SiteIcons<T> {
    fn tick(&mut self) -> u64 {
        self.now += 1;
        self.now
    }

    /// Says which tabs there are that show a page or are on the way to one, and of what origin
    /// ([`site_of`]). An answer is waited for only while one of them is at its origin.
    pub fn show(&mut self, tabs: &[(TabKey, &str)]) {
        self.came
            .retain(|tab, origin| tabs.contains(&(*tab, origin.as_str())));
        let now = self.tick();
        for (origin, site) in &mut self.sites {
            let shown = tabs.iter().any(|(_, shown)| shown == origin);
            if site.shown && !shown {
                site.used = now;
            }
            site.shown = shown;
        }
        self.sites
            .retain(|_, site| site.shown || !matches!(site.icon, Known::Asked));
    }

    /// Whether [`SiteIcons::came`] was told of a page of `origin` in `tab` that still is.
    pub fn has(&self, tab: TabKey, origin: &str) -> bool {
        self.came.get(&tab).is_some_and(|had| had == origin)
    }

    /// A page of `origin` came in `tab` and shows ([`has_come`]). Returns whether the icon of `origin`
    /// is to be asked for now; the answer goes to [`SiteIcons::answered`].
    pub fn came(&mut self, tab: TabKey, origin: &str) -> bool {
        if self.has(tab, origin) {
            return false;
        }
        self.came.insert(tab, origin.to_owned());
        let used = self.tick();
        if let Some(site) = self.sites.get_mut(origin) {
            (site.shown, site.used) = (true, used);
            return false;
        }
        while self.sites.len() >= MAX_SITES {
            self.let_one_go();
        }
        let site = Site {
            icon: Known::Asked,
            shown: true,
            used,
        };
        self.sites.insert(origin.to_owned(), site);
        true
    }

    /// Of those no tab shows the one that was unused for longest goes, and of the others only then.
    fn let_one_go(&mut self) {
        let longest = self.sites.iter().min_by_key(|(_, s)| (s.shown, s.used));
        let Some(origin) = longest.map(|(origin, _)| origin.clone()) else {
            return;
        };
        if let Some(Site {
            icon: Known::Here(icon),
            ..
        }) = self.sites.remove(&origin)
        {
            self.gone.push(icon);
        }
    }

    /// The answer of `origin`: its icon, or why there is none. One that nobody waits for any more is
    /// dropped.
    pub fn answered(&mut self, origin: &str, answer: Result<T, String>) {
        if let Some(site) = self.sites.get_mut(origin)
            && matches!(site.icon, Known::Asked)
        {
            site.icon = match answer {
                Ok(icon) => Known::Here(icon),
                Err(why) => Known::Without(why),
            };
        }
    }

    /// The user has the page of `origin` in `tab` loaded again: if there was no icon, it is asked for
    /// again once that came.
    pub fn reloaded(&mut self, tab: TabKey, origin: &str) {
        self.came.remove(&tab);
        if self.why_none(origin).is_some() {
            self.sites.remove(origin);
        }
    }

    /// Whether the answer of `origin` is waited for.
    pub fn is_asked(&self, origin: &str) -> bool {
        let site = self.sites.get(origin);
        site.is_some_and(|site| matches!(site.icon, Known::Asked))
    }

    /// The icon of `origin`, once it is here.
    pub fn icon(&self, origin: &str) -> Option<&T> {
        match &self.sites.get(origin)?.icon {
            Known::Here(icon) => Some(icon),
            _ => None,
        }
    }

    /// Why `origin` has no icon, once that is known.
    pub fn why_none(&self, origin: &str) -> Option<&str> {
        match &self.sites.get(origin)?.icon {
            Known::Without(why) => Some(why),
            _ => None,
        }
    }

    /// The icons that had to go since the last call, for what was drawn of them to be given back.
    pub fn take_gone(&mut self) -> Vec<T> {
        std::mem::take(&mut self.gone)
    }
}

// --- One icon --------------------------------------------------------------------------------------

/// A site's icon, read from the answer.
#[derive(Clone, Debug, PartialEq)]
pub struct SiteIcon {
    /// [`SIDE`] × [`SIDE`] pixels. A picture that is not a square is in the middle, with clear pixels
    /// beside it. A clear one has the colour of those around it, for whoever makes the icon smaller
    /// without regard to what is clear.
    pub pixels: RgbaImage,
    /// That of what is not clear of it, on average.
    pub tone: Tone,
}

impl SiteIcon {
    /// Reads it from `bytes`, the body of an answer, or says why there is none in them. It is work for
    /// another thread than the one that draws.
    pub fn read(bytes: &[u8]) -> Result<Self, String> {
        guarded(|| {
            let picture = match image::guess_format(bytes) {
                Ok(format @ (ImageFormat::Png | ImageFormat::Jpeg)) => decode(bytes, format)?,
                Ok(ImageFormat::Ico) => picture_of_ico(bytes)?,
                _ => return Err("it is not an ICO, PNG or JPEG image".to_owned()),
            };
            fitted(picture)
        })
    }
}

/// How bright and how coloured something is, for whether it can be told from what is under it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Tone {
    /// From 0 (black) to 1 (white), as the contrast of two colours is counted: their relative luminance.
    bright: f32,
    /// From 0 (a grey) to 1: how far its red, green and blue are from each other.
    coloured: f32,
}

impl Tone {
    /// That of a colour, whose red, green and blue are each from 0 to 1.
    pub fn of([r, g, b]: [f32; 3]) -> Self {
        let linear = |c: f32| match c <= 0.04045 {
            true => c / 12.92,
            false => ((c + 0.055) / 1.055).powf(2.4),
        };
        Self {
            bright: 0.2126 * linear(r) + 0.7152 * linear(g) + 0.0722 * linear(b),
            coloured: r.max(g).max(b) - r.min(g).min(b),
        }
    }

    /// Whether what has this tone is seen on `ground`: as it is brighter or darker, or by its colour on
    /// a grey. What is as dark as a ground near black, or as bright as one near white, is hard to see
    /// there whatever its colour is.
    pub fn is_seen_on(self, ground: Self) -> bool {
        let contrast = |a: f32, b: f32| (a.max(b) + 0.05) / (a.min(b) + 0.05);
        let grey = contrast(ground.bright, 0.) >= SEEN && contrast(ground.bright, 1.) >= SEEN;
        contrast(self.bright, ground.bright) >= SEEN || grey && self.coloured >= COLOURED
    }
}

/// Runs a decoder, whose panics on what a stranger sent are an answer too.
fn guarded<T>(read: impl FnOnce() -> Result<T, String>) -> Result<T, String> {
    catch_unwind(AssertUnwindSafe(read))
        .unwrap_or_else(|_| Err("the image decoder failed on it".to_owned()))
}

/// Reads an image of `format`, within bounds: what would take more memory is not made of it.
fn reader(bytes: &[u8], format: ImageFormat) -> ImageReader<Cursor<&[u8]>> {
    let mut limits = Limits::default();
    limits.max_image_width = Some(MAX_SIDE);
    limits.max_image_height = Some(MAX_SIDE);
    // The most a picture takes, at two bytes for each of four channels.
    limits.max_alloc = Some(u64::from(MAX_SIDE) * u64::from(MAX_SIDE) * 8);
    let mut reader = ImageReader::with_format(Cursor::new(bytes), format);
    reader.limits(limits);
    reader
}

/// The picture of an image of `format`, of which the first counts if it holds several one after another.
fn decode(bytes: &[u8], format: ImageFormat) -> Result<RgbaImage, String> {
    let picture = reader(bytes, format).decode().map_err(|e| e.to_string())?;
    Ok(picture.into_rgba8())
}

/// What the directory of an ICO says of one of its pictures: 16 bytes, of which the last 8 say how many
/// bytes it takes and where they are.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Entry<'a> {
    raw: &'a [u8; 16],
    width: u32,
    height: u32,
    /// How many bits a pixel has.
    depth: u16,
}

impl<'a> Entry<'a> {
    fn of(raw: &'a [u8; 16]) -> Self {
        // A side of 256 pixels does not fit in the byte it has, and is written as 0.
        let side = |byte: u8| if byte == 0 { 256 } else { u32::from(byte) };
        Self {
            raw,
            width: side(raw[0]),
            height: side(raw[1]),
            depth: u16::from_le_bytes([raw[6], raw[7]]),
        }
    }

    fn area(&self) -> u32 {
        self.width * self.height
    }

    /// Its bytes in `ico`, all of which must be there.
    fn bytes<'b>(&self, ico: &'b [u8]) -> Option<&'b [u8]> {
        let [_, _, _, _, _, _, _, _, l0, l1, l2, l3, a0, a1, a2, a3] = *self.raw;
        let len = usize::try_from(u32::from_le_bytes([l0, l1, l2, l3])).ok()?;
        let at = usize::try_from(u32::from_le_bytes([a0, a1, a2, a3])).ok()?;
        ico.get(at..at.checked_add(len)?)
    }
}

/// The entries of the ICO `ico`.
fn entries(ico: &[u8]) -> Result<Vec<Entry<'_>>, String> {
    let head = ico.first_chunk::<6>().ok_or("it is cut off")?;
    let count = usize::from(u16::from_le_bytes([head[4], head[5]]));
    if count > MAX_PICTURES {
        return Err(format!("it holds more than {MAX_PICTURES} pictures"));
    }
    let directory = ico.get(6..6 + count * 16).ok_or("it is cut off")?;
    Ok(directory.as_chunks().0.iter().map(Entry::of).collect())
}

/// Which of the pictures of an ICO is used: the smallest that need not be made larger, and if there is
/// none the largest. Of two of one size it is the one with more colours.
fn best<'a>(entries: &[Entry<'a>]) -> Option<Entry<'a>> {
    let large_enough = |e: &&Entry| e.width >= SIDE && e.height >= SIDE;
    let smallest = entries.iter().filter(large_enough);
    let smallest = smallest.min_by_key(|e| (e.area(), Reverse(e.depth)));
    let largest = || entries.iter().max_by_key(|e| (e.area(), e.depth));
    smallest.or_else(largest).copied()
}

/// The picture of an ICO that is used, which must be as large as its entry says.
fn picture_of_ico(ico: &[u8]) -> Result<RgbaImage, String> {
    let entry = best(&entries(ico)?).ok_or("it holds no picture")?;
    let bytes = entry.bytes(ico).ok_or("it is cut off")?;
    let picture = match image::guess_format(bytes) {
        // Read by itself, and not as a part of the ICO, whose decoder gives it no limits.
        Ok(ImageFormat::Png) => decode(bytes, ImageFormat::Png)?,
        _ => {
            // The decoder chooses among the pictures by another rule: so it gets this one alone.
            const AT: u32 = 6 + 16;
            let mut alone = vec![0, 0, 1, 0, 1, 0];
            alone.extend_from_slice(&entry.raw[..12]);
            alone.extend_from_slice(&AT.to_le_bytes());
            alone.extend_from_slice(bytes);
            decode(&alone, ImageFormat::Ico)?
        }
    };
    if picture.dimensions() != (entry.width, entry.height) {
        return Err("a picture in it is not as large as it says".to_owned());
    }
    Ok(picture)
}

/// `picture` as large as an icon is, in the proportions it has, and its tone.
fn fitted(mut picture: RgbaImage) -> Result<SiteIcon, String> {
    let (width, height) = picture.dimensions();
    let long = width.max(height).max(1);
    let side = |of: u32| ((of * SIDE + long / 2) / long).max(1);
    // One that is made larger by a whole number keeps its edges sharp, and is the same again where it
    // is drawn as small as it was.
    let filter = match SIDE.is_multiple_of(long) {
        true => FilterType::Nearest,
        false => FilterType::Triangle,
    };
    // Colours are mixed by how much of each there is: what is clear has none to give.
    for Rgba([r, g, b, a]) in picture.pixels_mut() {
        for c in [r, g, b] {
            *c = scaled(u32::from(*c), u32::from(*a), 255);
        }
    }
    let small = imageops::resize(&picture, side(width), side(height), filter);
    let mut mixed = RgbaImage::new(SIDE, SIDE);
    let beside = |of: u32| i64::from((SIDE - side(of)) / 2);
    imageops::replace(&mut mixed, &small, beside(width), beside(height));
    let pixels = RgbaImage::from_fn(SIDE, SIDE, |x, y| {
        let own @ Rgba([.., alpha]) = *mixed.get_pixel(x, y);
        let [r, g, b, a] = match alpha {
            // As the window makes it smaller it mixes these in.
            0 => around(&mixed, x, y),
            _ => own.0.map(u32::from),
        };
        let [r, g, b] = [r, g, b].map(|c| scaled(c, 255, a));
        Rgba([r, g, b, alpha])
    });
    let (mut bright, mut coloured, mut seen) = (0., 0., 0.);
    for Rgba([r, g, b, a]) in pixels.pixels() {
        let tone = Tone::of([r, g, b].map(|c| f32::from(*c) / 255.));
        let share = f32::from(*a);
        bright += share * tone.bright;
        coloured += share * tone.coloured;
        seen += share;
    }
    if seen == 0. {
        return Err("there is nothing to see on it".to_owned());
    }
    let tone = Tone {
        bright: bright / seen,
        coloured: coloured / seen,
    };
    Ok(SiteIcon { pixels, tone })
}

/// The pixel at `x`, `y` of `picture` and those next to it, each part of them added up.
fn around(picture: &RgbaImage, x: u32, y: u32) -> [u32; 4] {
    let near = |at: u32| at.saturating_sub(1)..(at + 2).min(SIDE);
    let near = near(y).flat_map(|y| near(x).map(move |x| picture.get_pixel(x, y).0));
    near.fold([0; 4], |sum, pixel| {
        std::array::from_fn(|part| sum[part] + u32::from(pixel[part]))
    })
}

/// `c` times `by` over `of`, rounded, and at most 255; 0 where `of` is.
fn scaled(c: u32, by: u32, of: u32) -> u8 {
    let scaled = (c * by + of / 2).checked_div(of).unwrap_or(0);
    u8::try_from(scaled).unwrap_or(u8::MAX)
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::codecs::{jpeg::JpegEncoder, png::PngEncoder};
    use image::{ImageDecoder as _, ImageEncoder as _};

    const RED: [u8; 4] = [255, 0, 0, 255];
    const BLUE: [u8; 4] = [0, 0, 255, 255];
    const CLEAR: [u8; 4] = [0; 4];

    /// A PNG of `width` × `height` pixels, each as `pixel` says.
    fn png(width: u32, height: u32, pixel: impl Fn(u32, u32) -> [u8; 4]) -> Vec<u8> {
        let picture = RgbaImage::from_fn(width, height, |x, y| Rgba(pixel(x, y)));
        let mut out = Vec::new();
        picture
            .write_with_encoder(PngEncoder::new(&mut out))
            .unwrap();
        out
    }

    fn jpeg(width: u32, height: u32, [r, g, b, _]: [u8; 4]) -> Vec<u8> {
        let picture = image::RgbImage::from_pixel(width, height, image::Rgb([r, g, b]));
        let mut out = Vec::new();
        picture
            .write_with_encoder(JpegEncoder::new_with_quality(&mut out, 100))
            .unwrap();
        out
    }

    /// A picture as an ICO holds one that is no PNG: of `side` × `side` pixels of one colour, but for the
    /// upper left one, which its mask takes away.
    fn bitmap(side: u32, [r, g, b, a]: [u8; 4]) -> Vec<u8> {
        let mut out = 40u32.to_le_bytes().to_vec();
        out.extend(side.to_le_bytes());
        // Its mask counts too.
        out.extend((side * 2).to_le_bytes());
        out.extend([1, 0, 32, 0]);
        out.extend([0; 24]);
        for _ in 0..side * side {
            out.extend([b, g, r, a]);
        }
        let row = side.div_ceil(32) * 4;
        // From the bottom up.
        for y in 0..side {
            let mut mask = vec![0; row as usize];
            mask[0] = if y == side - 1 { 0x80 } else { 0 };
            out.extend(mask);
        }
        out
    }

    /// An ICO of `pictures`: how large each says it is, how many bits a pixel of it has, and its bytes.
    fn ico(pictures: &[(u8, u8, &[u8])]) -> Vec<u8> {
        let mut out = vec![0, 0, 1, 0];
        out.extend((pictures.len() as u16).to_le_bytes());
        let mut at = 6 + 16 * pictures.len();
        for (side, depth, bytes) in pictures {
            out.extend([*side, *side, 0, 0, 1, 0, *depth, 0]);
            out.extend((bytes.len() as u32).to_le_bytes());
            out.extend((at as u32).to_le_bytes());
            at += bytes.len();
        }
        for (_, _, bytes) in pictures {
            out.extend(*bytes);
        }
        out
    }

    fn one_colour(side: u32, colour: [u8; 4]) -> Vec<u8> {
        png(side, side, |_, _| colour)
    }

    /// A pixel of `icon`, or [`CLEAR`] for one that is clear, whatever colour is kept in it.
    fn pixel(icon: &SiteIcon, x: u32, y: u32) -> [u8; 4] {
        match icon.pixels.get_pixel(x, y).0 {
            [.., 0] => CLEAR,
            pixel => pixel,
        }
    }

    #[test]
    fn an_ico_a_png_and_a_jpeg_are_read_whatever_they_are_called_and_nothing_else() {
        let red = one_colour(32, RED);
        for bytes in [&red, &ico(&[(32, 32, &red)])] {
            let icon = SiteIcon::read(bytes).unwrap();
            assert_eq!(icon.pixels.dimensions(), (32, 32));
            assert!(icon.pixels.pixels().all(|p| p.0 == RED));
        }
        // The pixels of a picture that is no PNG, and its mask.
        let icon = SiteIcon::read(&ico(&[(32, 32, &bitmap(32, BLUE))])).unwrap();
        assert_eq!(pixel(&icon, 0, 0), CLEAR);
        assert_eq!(pixel(&icon, 1, 0), BLUE);
        assert_eq!(pixel(&icon, 31, 31), BLUE);
        let icon = SiteIcon::read(&jpeg(32, 32, RED)).unwrap();
        let [r, g, b, a] = pixel(&icon, 16, 16);
        assert!(r > 250 && g < 5 && b < 5 && a == 255);

        let mut cursor = ico(&[(32, 32, &red)]);
        cursor[2] = 2;
        for not_one in [
            b"<svg xmlns='http://www.w3.org/2000/svg'/>".as_slice(),
            b"<!doctype html><title>Not found</title>",
            b"GIF89a\x01\x00\x01\x00\x00\x00\x00;",
            b"BM",
            b"",
            &cursor,
        ] {
            let why = SiteIcon::read(not_one).unwrap_err();
            assert_eq!(why, "it is not an ICO, PNG or JPEG image");
        }
    }

    #[test]
    fn an_icon_keeps_its_proportions_and_is_clear_around_them() {
        // Twice as wide as high: a quarter of the icon above it is clear, and one below.
        for side in [16, 40, 256] {
            let halves = |x, _| if x < side / 2 { RED } else { BLUE };
            let icon = SiteIcon::read(&png(side, side / 2, halves)).unwrap();
            for (y, there) in [(0, false), (7, false), (8, true), (23, true), (24, false)] {
                let row = [pixel(&icon, 0, y), pixel(&icon, 31, y)];
                assert_eq!(row, if there { [RED, BLUE] } else { [CLEAR; 2] }, "{side}");
            }
        }
        // One that is made larger keeps its edges.
        let dots = |x, y| if (x + y) % 2 == 0 { RED } else { CLEAR };
        let icon = SiteIcon::read(&png(16, 16, dots)).unwrap();
        for (x, y) in [(0, 0), (1, 1), (2, 0), (3, 1), (31, 30)] {
            assert_eq!(pixel(&icon, x, y), dots(x / 2, y / 2), "{x} {y}");
        }
        // However thin it is, there is something of it.
        let icon = SiteIcon::read(&png(1, 256, |_, _| RED)).unwrap();
        assert_eq!(pixel(&icon, 15, 31), RED);
        assert_eq!([pixel(&icon, 14, 31), pixel(&icon, 16, 31)], [CLEAR; 2]);
        // What is clear gives no colour to what is beside it.
        let icon = SiteIcon::read(&png(
            64,
            64,
            |x, _| {
                if x < 31 { RED } else { [0, 255, 0, 0] }
            },
        ));
        let edge = pixel(&icon.unwrap(), 15, 0);
        assert!(edge[0] == 255 && edge[1] == 0, "{edge:?}");
        assert!((100..160).contains(&edge[3]), "{edge:?}");
    }

    /// On a screen where a pixel of the window is a pixel, the window draws an icon half as large: each
    /// four pixels as one, each part of them mixed by itself.
    #[test]
    fn an_icon_drawn_smaller_has_no_colour_at_its_edges_that_is_not_beside_them() {
        let smaller = |icon: &SiteIcon, x: u32, y: u32| {
            let sum = |part: usize| -> u32 {
                let four = [(0, 0), (1, 0), (0, 1), (1, 1)];
                let four = four.map(|(dx, dy)| icon.pixels.get_pixel(2 * x + dx, 2 * y + dy));
                four.iter().map(|pixel| u32::from(pixel.0[part])).sum()
            };
            std::array::from_fn(|part| (sum(part) / 4) as u8)
        };
        // Red on the left and blue on the right, with a clear line in every two.
        let lines = |x, y| match y % 2 {
            0 => CLEAR,
            _ if x < 16 => RED,
            _ => BLUE,
        };
        let icon = SiteIcon::read(&png(32, 32, lines)).unwrap();
        for y in 0..16 {
            // But where the two meet.
            for x in (0..7).chain(9..16) {
                let [r, g, b, _] = if x < 8 { RED } else { BLUE };
                assert_eq!(smaller(&icon, x, y), [r, g, b, 127], "{x} {y}");
            }
        }
        // And one alone, in a corner.
        let dot = |x, y| if (x, y) == (31, 31) { RED } else { CLEAR };
        let icon = SiteIcon::read(&png(32, 32, dot)).unwrap();
        assert_eq!(smaller(&icon, 15, 15), [255, 0, 0, 63]);
        assert_eq!(smaller(&icon, 0, 0), CLEAR);
    }

    #[test]
    fn of_an_ico_the_smallest_picture_that_is_large_enough_is_used_and_else_the_largest() {
        // The one that is to be used is red.
        let cases: [&[(u8, u8, bool)]; 7] = [
            &[(16, 32, false), (32, 32, true), (48, 32, false)],
            &[(48, 32, true), (16, 32, false), (0, 32, false)],
            &[(0, 32, true)],
            &[(16, 32, false), (24, 32, true), (8, 32, false)],
            // With more colours, of two of one size.
            &[(32, 8, false), (32, 32, true), (32, 4, false)],
            &[(16, 4, false), (16, 32, true), (16, 8, false)],
            &[(31, 32, false), (33, 32, true)],
        ];
        for case in cases {
            let pictures: Vec<_> = (case.iter())
                .map(|(side, depth, red)| {
                    let large = if *side == 0 { 256 } else { u32::from(*side) };
                    let bytes = one_colour(large, if *red { RED } else { BLUE });
                    (*side, *depth, bytes)
                })
                .collect();
            let pictures: Vec<_> = (pictures.iter())
                .map(|(side, depth, bytes)| (*side, *depth, bytes.as_slice()))
                .collect();
            let icon = SiteIcon::read(&ico(&pictures)).unwrap();
            assert_eq!(pixel(&icon, 16, 16), RED, "{case:?}");
        }
        // Of pictures that are no PNG as well, as most tools write them: the decoder of an ICO has a
        // rule of its own for which it takes.
        let pictures = [(16, BLUE), (32, RED), (48, BLUE)];
        let pictures = pictures.map(|(side, colour)| (side, bitmap(u32::from(side), colour)));
        let pictures = pictures.each_ref();
        let pictures = pictures.map(|(side, bytes)| (*side, 32, bytes.as_slice()));
        let icon = SiteIcon::read(&ico(&pictures)).unwrap();
        assert_eq!(pixel(&icon, 16, 16), RED);
    }

    #[test]
    fn what_says_something_false_of_itself_is_no_icon() {
        let red = one_colour(32, RED);
        let sound = ico(&[(32, 32, &red)]);
        let with = |at: usize, bytes: [u8; 4]| {
            let mut out = sound.clone();
            out[at..at + 4].copy_from_slice(&bytes);
            out
        };
        // How many bytes a picture has, and where they are.
        assert_eq!(with(14, (red.len() as u32).to_le_bytes()), sound);
        for lies in [
            with(14, (red.len() as u32 + 1).to_le_bytes()),
            with(14, [255; 4]),
            with(14, [0; 4]),
            with(18, [255; 4]),
            with(18, 23u32.to_le_bytes()),
        ] {
            assert!(SiteIcon::read(&lies).is_err());
        }
        // How large it is.
        let larger = one_colour(64, RED);
        assert!(SiteIcon::read(&ico(&[(32, 32, &larger)])).is_err());
        assert!(SiteIcon::read(&ico(&[(32, 32, &bitmap(64, RED))])).is_err());
        assert!(SiteIcon::read(&ico(&[(64, 32, &red)])).is_err());
        // How many there are: none, more than there are, and more than are read.
        for count in [0u8, 40, 255] {
            let mut lies = sound.clone();
            lies[4] = count;
            assert!(SiteIcon::read(&lies).is_err(), "{count}");
        }
        let most = vec![(32, 32, red.as_slice()); MAX_PICTURES];
        assert!(SiteIcon::read(&ico(&most)).is_ok());
        let more = vec![(32, 32, red.as_slice()); MAX_PICTURES + 1];
        let why = SiteIcon::read(&ico(&more)).unwrap_err();
        assert_eq!(why, "it holds more than 64 pictures");
    }

    #[test]
    fn a_picture_that_would_take_much_memory_is_no_icon() {
        let most = one_colour(MAX_SIDE, RED);
        assert!(SiteIcon::read(&most).is_ok());
        for (width, height) in [(MAX_SIDE + 1, 1), (1, MAX_SIDE + 1), (3000, 3000)] {
            let bytes = png(width, height, |_, _| RED);
            assert!(bytes.len() < MAX_BYTES);
            assert!(SiteIcon::read(&bytes).is_err());
            // In an ICO as well, before it is known that it is larger than its entry says.
            let why = SiteIcon::read(&ico(&[(0, 32, &bytes)])).unwrap_err();
            assert_ne!(why, "a picture in it is not as large as it says");
            assert!(SiteIcon::read(&jpeg(width, height, RED)).is_err());
        }
        assert!(SiteIcon::read(&ico(&[(0, 32, &bitmap(300, RED))])).is_err());
        // A small picture with a colour profile that is packed small and is large.
        let with_profile = |bytes: usize| {
            let mut out = Vec::new();
            let mut encoder = PngEncoder::new(&mut out);
            encoder.set_icc_profile(vec![0; bytes]).unwrap();
            let pixels = [255; 32 * 32 * 4];
            let written = encoder.write_image(&pixels, 32, 32, image::ExtendedColorType::Rgba8);
            written.unwrap();
            assert!(out.len() < MAX_BYTES);
            out
        };
        // Whatever is in it, what is unpacked of it stays within the bounds.
        let unpacked = |bytes: &[u8]| {
            let decoder = reader(bytes, ImageFormat::Png).into_decoder();
            let profile = decoder.unwrap().icc_profile().unwrap();
            profile.map(|profile| profile.len())
        };
        assert_eq!(unpacked(&with_profile(4096)), Some(4096));
        assert_eq!(unpacked(&with_profile(32 * 1024 * 1024)), None);
    }

    #[test]
    fn bytes_that_are_cut_off_or_changed_end_nothing() {
        let picture = png(32, 32, |x, y| [x as u8 * 8, y as u8 * 8, 90, 200]);
        let sound = [
            picture.clone(),
            jpeg(40, 24, RED),
            ico(&[(16, 32, &bitmap(16, BLUE)), (32, 32, &picture)]),
            ico(&[(16, 32, &bitmap(16, BLUE))]),
        ];
        for bytes in &sound {
            assert!(SiteIcon::read(bytes).is_ok());
            for len in 0..bytes.len().min(400) {
                // The first ones say too little. After that what there is can be enough.
                let read = SiteIcon::read(&bytes[..len]);
                assert!(read.is_err() || len > 60, "{len}");
            }
            for at in 0..bytes.len().min(400) {
                for value in [0, 1, 0x7f, 0xff] {
                    let mut changed = bytes.clone();
                    changed[at] = value;
                    if let Ok(icon) = SiteIcon::read(&changed) {
                        assert_eq!(icon.pixels.dimensions(), (32, 32));
                    }
                }
            }
        }
        // Nor does a decoder that fails in a way it should not.
        let failed: Result<(), _> = guarded(|| panic!("a fault in a decoder"));
        assert_eq!(failed.unwrap_err(), "the image decoder failed on it");
    }

    #[test]
    fn the_tone_of_an_icon_is_that_of_what_is_not_clear_of_it() {
        let tone = |pixel: fn(u32, u32) -> [u8; 4]| {
            let tone = SiteIcon::read(&png(32, 32, pixel)).unwrap().tone;
            [tone.bright, tone.coloured].map(|of| (of * 100.).round() / 100.)
        };
        const BLACK: [u8; 4] = [0, 0, 0, 255];
        const WHITE: [u8; 4] = [255; 4];
        assert_eq!(tone(|_, _| BLACK), [0., 0.]);
        assert_eq!(tone(|_, _| WHITE), [1., 0.]);
        // Green is brighter to the eye than blue.
        assert_eq!(tone(|_, _| [0, 255, 0, 255]), [0.72, 1.]);
        assert_eq!(tone(|_, _| BLUE), [0.07, 1.]);
        assert_eq!(tone(|x, _| if x < 16 { BLACK } else { WHITE }), [0.5, 0.]);
        // Two colours that would make a grey together are two colours.
        let two = tone(|x, _| if x < 16 { RED } else { [0, 255, 255, 255] });
        assert_eq!(two, [0.5, 1.]);
        // What is clear has no part in it, whatever colour it has, and what is half clear half a part.
        assert_eq!(tone(|x, _| if x < 30 { CLEAR } else { WHITE }), [1., 0.]);
        let half = tone(|x, _| if x < 16 { [255, 0, 0, 51] } else { WHITE });
        assert_eq!(half, [0.87, 0.17]);
        let nothing = SiteIcon::read(&one_colour(32, [255, 255, 255, 0]));
        assert_eq!(nothing.unwrap_err(), "there is nothing to see on it");
    }

    #[test]
    fn an_icon_is_seen_on_a_ground_that_is_not_as_bright_and_on_a_grey_by_its_colour_too() {
        let seen = |[r, g, b]: [u8; 3], ground: u8| {
            let ground = Tone::of([f32::from(ground) / 255.; 3]);
            let icon = SiteIcon::read(&one_colour(32, [r, g, b, 255])).unwrap();
            icon.tone.is_seen_on(ground)
        };
        let (dark, light) = (0x10, 0xff);
        assert!(!seen([0; 3], dark) && seen([0; 3], light));
        assert!(seen([255; 3], dark) && !seen([255; 3], light));
        // Nor what is nearly so, of whatever colour.
        assert!(!seen([36, 41, 46], dark) && !seen([0, 0, 110], dark));
        assert!(!seen([255, 245, 0], light));
        let colours = [[255, 0, 0], [230, 120, 20], [36, 124, 240], [42, 160, 94]];
        for colour in colours {
            // Between black and white there is always a grey as bright as it.
            for ground in (0x40..=0xc0).chain([dark, light]) {
                assert!(seen(colour, ground), "{colour:?} on {ground:x}");
            }
        }
        for grey in 0x40..=0xc0 {
            assert!(!seen([grey; 3], grey), "{grey:x}");
            assert!(seen([0; 3], grey) || seen([255; 3], grey), "{grey:x}");
        }
        // A colour that is nearly a grey is not told from one.
        assert!(!seen([140, 150, 170], 0x98));
    }

    // --- Which, and when ---

    const A: &str = "https://a.test";
    const B: &str = "https://b.test";

    #[test]
    fn a_site_is_asked_once_however_many_tabs_show_it() {
        let mut sites = SiteIcons::default();
        sites.show(&[(1, A), (2, A), (3, B)]);
        assert!(!sites.is_asked(A), "no page came");
        assert!(sites.came(1, A));
        assert!(!sites.came(1, A), "the same page, in the next frame");
        assert!(!sites.came(2, A), "it is asked already");
        assert!(sites.is_asked(A) && !sites.is_asked(B));
        assert_eq!((sites.icon(A), sites.why_none(A)), (None, None));
        sites.answered(A, Ok("a"));
        assert_eq!((sites.icon(A), sites.is_asked(A)), (Some(&"a"), false));
        assert!(!sites.came(2, A));
        // Every tab leaves it, and one comes back.
        sites.show(&[(1, B), (2, B), (3, B)]);
        sites.show(&[(1, A), (2, B), (3, B)]);
        assert!(!sites.came(1, A), "it is kept");
        assert!(sites.came(3, B), "each site has its own");
        // A second answer, and one of a site nobody asked, change nothing.
        sites.answered(A, Err("late".into()));
        sites.answered("https://c.test", Ok("c"));
        assert_eq!((sites.icon(A), sites.sites.len()), (Some(&"a"), 2));
    }

    #[test]
    fn an_answer_is_waited_for_only_while_a_tab_is_at_its_site() {
        let mut sites = SiteIcons::default();
        sites.show(&[(1, A), (2, A)]);
        assert!(sites.came(1, A) && !sites.came(2, A));
        // One of the two is enough, and then neither is there.
        sites.show(&[(1, B), (2, A)]);
        assert!(sites.is_asked(A));
        sites.show(&[(1, B)]);
        assert!(!sites.is_asked(A));
        sites.answered(A, Ok("late"));
        assert_eq!(sites.icon(A), None);
        // Whoever comes back asks again. What is here, or is known not to be, stays.
        sites.show(&[(1, A)]);
        assert!(sites.came(1, A));
        sites.answered(A, Ok("a"));
        sites.show(&[(1, B)]);
        assert!(sites.came(1, B));
        sites.answered(B, Err("status 404".into()));
        sites.show(&[]);
        assert_eq!(
            (sites.icon(A), sites.why_none(B)),
            (Some(&"a"), Some("status 404"))
        );
    }

    #[test]
    fn a_site_without_an_icon_is_asked_again_only_after_a_reload() {
        let mut sites = SiteIcons::<&str>::default();
        sites.show(&[(1, A), (2, A)]);
        assert!(sites.came(1, A));
        sites.answered(A, Err("status 404".into()));
        assert_eq!(sites.why_none(A), Some("status 404"));
        // Not for another tab, nor for one that was elsewhere.
        assert!(!sites.came(2, A));
        sites.show(&[(1, B), (2, A)]);
        sites.show(&[(1, A), (2, A)]);
        assert!(!sites.came(1, A));

        sites.reloaded(1, A);
        assert_eq!(sites.why_none(A), None);
        assert!(!sites.came(2, A), "only once the page came again");
        assert!(sites.came(1, A));
        // One that is asked, or is here, is not asked again by a reload.
        sites.reloaded(1, A);
        assert!(!sites.came(1, A) && sites.is_asked(A));
        sites.answered(A, Ok("a"));
        sites.reloaded(1, A);
        assert!(!sites.came(1, A));
        assert_eq!(sites.icon(A), Some(&"a"));
    }

    #[test]
    fn of_too_many_sites_those_no_tab_shows_go_first_the_longest_unused_before_others() {
        let mut sites = SiteIcons::<usize>::default();
        let name = |n: usize| format!("https://{n}.test");
        // The first stays in a tab of its own, and another tab goes through all the others.
        let first = name(0);
        for n in 0..MAX_SITES {
            let (tab, site) = (if n == 0 { 1 } else { 2 }, name(n));
            sites.show(&[(1, &first), (tab, &site)]);
            assert!(sites.came(tab, &site));
            sites.answered(&site, Ok(n));
        }
        assert_eq!(sites.sites.len(), MAX_SITES);
        assert!(sites.take_gone().is_empty());
        // The user was at 1 again since, so 2 goes, and then 3.
        for (site, gone) in [(1, None), (100, Some(2)), (101, Some(3))] {
            let site = name(site);
            sites.show(&[(1, &first), (2, &site)]);
            assert_eq!(sites.came(2, &site), gone.is_some());
            sites.answered(&site, Ok(1000));
            assert_eq!(sites.take_gone(), Vec::from_iter(gone));
            assert_eq!(sites.sites.len(), MAX_SITES);
        }
        assert_eq!(sites.icon(&name(2)), None);
        for held in [0, 1, 4, 63] {
            assert_eq!(sites.icon(&name(held)), Some(&held));
        }
        // It was shown until now, so it is the last of those to go.
        sites.show(&[(2, &name(101))]);
        assert!(sites.came(3, &name(102)));
        assert_eq!(sites.take_gone(), [4]);
        assert_eq!(sites.icon(&first), Some(&0));
    }

    #[test]
    fn more_sites_on_screen_than_are_held_do_not_push_each_other_out_for_ever() {
        let mut sites = SiteIcons::<TabKey>::default();
        let names: Vec<String> = (0..MAX_SITES + 1)
            .map(|n| format!("https://{n}.test"))
            .collect();
        let tabs: Vec<(TabKey, &str)> = (0..).zip(names.iter().map(String::as_str)).collect();
        let mut asked = 0;
        for _ in 0..5 {
            sites.show(&tabs);
            for (tab, site) in &tabs {
                if sites.came(*tab, site) {
                    sites.answered(site, Ok(*tab));
                    asked += 1;
                }
            }
        }
        assert_eq!((asked, sites.sites.len()), (MAX_SITES + 1, MAX_SITES));
        assert_eq!(sites.take_gone(), [0], "the longest unused");
        // An answer that comes after its site had to go is dropped.
        sites.answered(&names[0], Ok(0));
        assert_eq!(sites.icon(&names[0]), None);
        // The user has it loaded again: then it is asked for.
        sites.reloaded(0, &names[0]);
        assert!(sites.came(0, &names[0]));
    }
}
