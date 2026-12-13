//! The pure-Rust shaper: HarfRust (the HarfBuzz port on `read-fonts`) over fonts loaded from
//! bytes.
//!
//! What it supports: OpenType shaping of every script HarfBuzz shapes (ligatures, kerning,
//! mark positioning, Arabic joining, Indic reordering ...) for the fonts it was given; runs
//! shaped right to left when the bidi level says so. What it does not: font fallback (a
//! character the chosen face lacks is its `.notdef` glyph), synthetic bold or italic (the
//! closest face is used), variable font axes beyond the default instance, colour glyphs.

use std::collections::HashMap;
use std::fmt;

use harfrust::{Buffer, Font, ShapeOptions, ShaperFont};

use super::{Direction, FontKey, FontMetrics, ShapedGlyph, Shaper, TextStyle};
use crate::theme::FontSpec;
use crate::units::Lu;

/// Font bytes that are not a font HarfRust can read.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FontError(pub String);

impl fmt::Display for FontError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "not a usable font: {}", self.0)
    }
}

impl std::error::Error for FontError {}

struct Face {
    family: String,
    weight: u16,
    italic: bool,
    font: Font,
    upem: i64,
    ascent: i64,
    descent: i64,
    gap: i64,
}

/// Shapes with HarfRust. See the module documentation.
#[derive(Default)]
pub struct HarfRustShaper {
    faces: Vec<Face>,
    resolved: HashMap<FontSpec, FontKey>,
    buffer: Option<Buffer>,
    generation: u64,
}

impl fmt::Debug for HarfRustShaper {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("HarfRustShaper")
            .field(
                "faces",
                &self
                    .faces
                    .iter()
                    .map(|f| (&f.family, f.weight, f.italic))
                    .collect::<Vec<_>>(),
            )
            .finish_non_exhaustive()
    }
}

impl HarfRustShaper {
    /// A shaper with no fonts.
    pub fn new() -> Self {
        Self::default()
    }

    /// Adds a face of `family` at `weight` and `italic` from font file bytes (TrueType or
    /// OpenType; the first font of a collection).
    pub fn add_font(
        &mut self,
        family: &str,
        weight: u16,
        italic: bool,
        data: Vec<u8>,
    ) -> Result<FontKey, FontError> {
        let font = Font::new(data, 0).ok_or_else(|| FontError("unreadable font data".into()))?;
        let metrics = font.metrics();
        let upem = i64::from(metrics.units_per_em).max(1);
        let (ascent, descent, gap) = match metrics.h_line() {
            Some(l) => (
                l.ascender.to_f64().round() as i64,
                (-l.descender.to_f64()).round() as i64,
                l.line_gap.to_f64().round() as i64,
            ),
            None => (upem * 4 / 5, upem / 5, 0),
        };
        self.faces.push(Face {
            family: family.to_lowercase(),
            weight,
            italic,
            font,
            upem,
            ascent,
            descent,
            gap,
        });
        self.resolved.clear();
        self.generation += 1;
        Ok(FontKey(self.faces.len() as u32 - 1))
    }

    /// The number of faces.
    pub fn face_count(&self) -> usize {
        self.faces.len()
    }

    fn closest(&self, spec: &FontSpec) -> Option<usize> {
        let family = spec.family.to_lowercase();
        self.faces
            .iter()
            .enumerate()
            .min_by_key(|(_, f)| {
                (
                    f.family != family,
                    f.italic != spec.italic,
                    (i32::from(f.weight) - i32::from(spec.weight)).abs(),
                )
            })
            .map(|(i, _)| i)
    }
}

impl Shaper for HarfRustShaper {
    fn name(&self) -> &'static str {
        "harfrust"
    }

    fn resolve_font(&mut self, spec: &FontSpec) -> FontKey {
        if let Some(k) = self.resolved.get(spec) {
            return *k;
        }
        let key = FontKey(self.closest(spec).map_or(u32::MAX, |i| i as u32));
        self.resolved.insert(spec.clone(), key);
        key
    }

    fn metrics(&mut self, font: FontKey, size: Lu) -> FontMetrics {
        let Some(face) = self.faces.get(font.0 as usize) else {
            return FontMetrics {
                ascent: size.scale(4, 5),
                descent: size.scale(1, 5),
                line_gap: Lu::ZERO,
            };
        };
        FontMetrics {
            ascent: size.scale(face.ascent, face.upem),
            descent: size.scale(face.descent, face.upem),
            line_gap: size.scale(face.gap, face.upem),
        }
    }

    fn shape_run(
        &mut self,
        text: &str,
        style: TextStyle,
        direction: Direction,
        out: &mut Vec<ShapedGlyph>,
    ) {
        let Some(face) = self.faces.get(style.font.0 as usize) else {
            return;
        };
        let scale = style.size.0.clamp(1, i64::from(i32::MAX)) as i32;
        let shaper_font = ShaperFont::new(&face.font).with_scale(scale);
        let mut buffer = self.buffer.take().unwrap_or_default();
        buffer.clear();
        buffer.push_str(text);
        buffer.set_direction(match direction {
            Direction::Ltr => harfrust::Direction::LeftToRight,
            Direction::Rtl => harfrust::Direction::RightToLeft,
        });
        buffer.guess_segment_properties();
        if harfrust::shape(&shaper_font, &mut buffer, ShapeOptions::new()).is_ok() {
            let font = style.font.0;
            for (info, pos) in buffer.glyph_infos().iter().zip(buffer.glyph_positions()) {
                out.push(ShapedGlyph {
                    id: info.glyph_id,
                    font,
                    cluster: info.cluster,
                    advance: Lu(i64::from(pos.x_advance)),
                    x_offset: Lu(i64::from(pos.x_offset)),
                    y_offset: Lu(i64::from(pos.y_offset)),
                    emoji: false,
                });
            }
        }
        self.buffer = Some(buffer);
    }

    fn generation(&self) -> u64 {
        self.generation
    }
}
