//! Property values: lengths, colors, the property set of a node, and their bytes and text.

use std::fmt;

use crate::error::ErrorKind;
use crate::limits::Limits;
use crate::url::Url;
use crate::vocab::{Prop, Unit, Value, ValueType};
use crate::wire::{Reader, put_uleb};

/// What a node holds besides its properties.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Content {
    /// Ordered children.
    Children,
    /// A string.
    Text,
}

/// A length: a unit and a number. The number is finite and not negative; zero is always
/// positive zero, so one length has one encoding.
#[derive(Clone, Copy, Debug)]
pub struct Length {
    unit: Unit,
    value: f32,
}

impl Length {
    /// `value` in `unit`, if it is finite and not negative (negative zero becomes zero).
    pub fn new(unit: Unit, value: f32) -> Option<Self> {
        if !value.is_finite() || value < 0.0 {
            return None;
        }
        // `-0.0 + 0.0` is `+0.0`; every other value is unchanged.
        Some(Self {
            unit,
            value: value + 0.0,
        })
    }

    /// `value` pixels, if it is finite and not negative.
    pub fn px(value: f32) -> Option<Self> {
        Self::new(Unit::Px, value)
    }

    /// A whole number of pixels.
    pub fn whole_px(value: u16) -> Self {
        Self {
            unit: Unit::Px,
            value: f32::from(value),
        }
    }

    /// Its unit.
    pub const fn unit(self) -> Unit {
        self.unit
    }

    /// Its number.
    pub const fn value(self) -> f32 {
        self.value
    }
}

impl PartialEq for Length {
    fn eq(&self, other: &Self) -> bool {
        // Never NaN and never negative zero, so equal bits are equal numbers.
        self.unit == other.unit && self.value.to_bits() == other.value.to_bits()
    }
}

impl Eq for Length {}

impl fmt::Display for Length {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        // Rust prints the shortest decimal that reads back as the same `f32`.
        write!(f, "{}{}", self.value, self.unit.name())
    }
}

/// A color: red, green, blue and alpha, 0 to 255 each.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Color {
    /// Red.
    pub r: u8,
    /// Green.
    pub g: u8,
    /// Blue.
    pub b: u8,
    /// Alpha (255 is opaque).
    pub a: u8,
}

impl Color {
    /// The color `0xRRGGBBAA`.
    pub const fn from_rgba(rgba: u32) -> Self {
        let [r, g, b, a] = rgba.to_be_bytes();
        Self { r, g, b, a }
    }

    /// As `0xRRGGBBAA`.
    pub const fn rgba(self) -> u32 {
        u32::from_be_bytes([self.r, self.g, self.b, self.a])
    }
}

impl fmt::Display for Color {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "#{:08x}", self.rgba())
    }
}

/// A value of the wrong type for a property.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct WrongType {
    /// The property.
    pub prop: Prop,
    /// The type of the value given.
    pub given: ValueType,
}

impl fmt::Display for WrongType {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "property `{}` takes a {}, not a {}",
            self.prop.name(),
            self.prop.ty().name(),
            self.given.name()
        )
    }
}

impl std::error::Error for WrongType {}

/// The properties of a node: at most one value per property, each of its property's type,
/// kept in tag order.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Props {
    entries: Vec<(Prop, Value)>,
}

impl Props {
    /// No properties.
    pub const fn new() -> Self {
        Self {
            entries: Vec::new(),
        }
    }

    /// Whether there are none.
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// How many there are.
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// The value of `prop`.
    pub fn get(&self, prop: Prop) -> Option<&Value> {
        self.find(prop).ok().map(|i| &self.entries[i].1)
    }

    /// Sets `prop` to `value`; returns the value it had.
    pub fn set(&mut self, prop: Prop, value: Value) -> Result<Option<Value>, WrongType> {
        if value.ty() != prop.ty() {
            return Err(WrongType {
                prop,
                given: value.ty(),
            });
        }
        Ok(self.put(prop, value))
    }

    /// Clears `prop`; returns the value it had.
    pub fn remove(&mut self, prop: Prop) -> Option<Value> {
        let i = self.find(prop).ok()?;
        Some(self.entries.remove(i).1)
    }

    /// Every property and its value, in tag order.
    pub fn iter(&self) -> impl ExactSizeIterator<Item = (Prop, &Value)> + '_ {
        self.entries.iter().map(|(p, v)| (*p, v))
    }

    /// Bytes of string values, as the tree's byte bound counts them.
    pub fn string_bytes(&self) -> usize {
        self.entries
            .iter()
            .map(|(_, v)| match v {
                Value::String(s) => s.len(),
                Value::Url(u) => u.as_str().len(),
                _ => 0,
            })
            .sum()
    }

    fn find(&self, prop: Prop) -> Result<usize, usize> {
        self.entries
            .binary_search_by_key(&prop.tag(), |(p, _)| p.tag())
    }

    /// Sets a value already known to be of `prop`'s type.
    pub(crate) fn put(&mut self, prop: Prop, value: Value) -> Option<Value> {
        debug_assert_eq!(value.ty(), prop.ty());
        match self.find(prop) {
            Ok(i) => Some(std::mem::replace(&mut self.entries[i].1, value)),
            Err(i) => {
                self.entries.insert(i, (prop, value));
                None
            }
        }
    }
}

impl Props {
    /// The properties `entries` set in order (a later value of a property replaces an earlier).
    pub fn try_from_entries(
        entries: impl IntoIterator<Item = (Prop, Value)>,
    ) -> Result<Self, WrongType> {
        let mut props = Self::new();
        for (p, v) in entries {
            props.set(p, v)?;
        }
        Ok(props)
    }
}

// ---- bytes ----------------------------------------------------------------------------------

/// Appends the payload of `value`.
pub(crate) fn put_value(out: &mut Vec<u8>, value: &Value) {
    match value {
        Value::Bool(b) => out.push(u8::from(*b)),
        Value::Length(l) => {
            out.push(l.unit().value() as u8);
            out.extend_from_slice(&l.value().to_le_bytes());
        }
        Value::Color(c) => out.extend_from_slice(&[c.r, c.g, c.b, c.a]),
        Value::String(s) => out.extend_from_slice(s.as_bytes()),
        Value::Url(u) => out.extend_from_slice(u.as_str().as_bytes()),
        Value::Count(n) => put_uleb(out, *n),
        other => put_uleb(out, other.enum_code().unwrap_or(0)),
    }
}

/// How many bytes the payload of `value` takes.
pub(crate) fn value_len(value: &Value) -> usize {
    match value {
        Value::Bool(_) => 1,
        Value::Length(_) => 5,
        Value::Color(_) => 4,
        Value::String(s) => s.len(),
        Value::Url(u) => u.as_str().len(),
        Value::Count(n) => crate::wire::uleb_len(*n),
        other => crate::wire::uleb_len(other.enum_code().unwrap_or(0)),
    }
}

/// The value of known property `prop` in `payload`: `Ok(None)` when it is well formed but
/// names an enumerated value or a unit this reader does not know.
pub(crate) fn read_value(
    prop: Prop,
    mut payload: Reader<'_>,
    limits: &Limits,
) -> Result<Option<Value>, crate::Error> {
    let start = payload.offset();
    let bad = |payload: &Reader<'_>| {
        let mut e = payload.error(ErrorKind::BadValue { prop });
        e.offset = start;
        e
    };
    let ty = prop.ty();
    let value = match ty {
        ValueType::Bool => match payload.rest() {
            [0] => Value::Bool(false),
            [1] => Value::Bool(true),
            _ => return Err(bad(&payload)),
        },
        ValueType::Length => {
            let [unit, a, b, c, d] = *payload.rest() else {
                return Err(bad(&payload));
            };
            let value = f32::from_le_bytes([a, b, c, d]);
            if !value.is_finite() || value.is_sign_negative() {
                return Err(bad(&payload));
            }
            match Unit::from_value(u32::from(unit)) {
                Some(unit) => match Length::new(unit, value) {
                    Some(l) => Value::Length(l),
                    None => return Err(bad(&payload)),
                },
                None => return Ok(None),
            }
        }
        ValueType::Color => {
            let [r, g, b, a] = *payload.rest() else {
                return Err(bad(&payload));
            };
            Value::Color(Color { r, g, b, a })
        }
        ValueType::String => {
            let bytes = payload.rest();
            if bytes.len() > limits.max_value_bytes {
                let mut e = payload.error(ErrorKind::ValueTooLong {
                    bytes: bytes.len(),
                    limit: limits.max_value_bytes,
                });
                e.offset = start;
                return Err(e);
            }
            match std::str::from_utf8(bytes) {
                Ok(s) => Value::String(s.to_owned()),
                Err(_) => {
                    let mut e = payload.error(ErrorKind::InvalidUtf8);
                    e.offset = start;
                    return Err(e);
                }
            }
        }
        ValueType::Url => {
            let bytes = payload.rest();
            let refused = |kind| {
                let mut e = payload.error(kind);
                e.offset = start;
                e
            };
            if bytes.len() > limits.max_url_bytes {
                return Err(refused(ErrorKind::UrlTooLong {
                    bytes: bytes.len(),
                    limit: limits.max_url_bytes,
                }));
            }
            let text = std::str::from_utf8(bytes).map_err(|_| refused(ErrorKind::InvalidUtf8))?;
            Value::Url(Url::new(text).map_err(|why| refused(ErrorKind::BadUrl { prop, why }))?)
        }
        ValueType::Count => {
            let n = payload.uleb()?;
            if !payload.is_empty() {
                return Err(payload.error(ErrorKind::TrailingBytes));
            }
            Value::Count(n)
        }
        enumerated => {
            let code = payload.uleb()?;
            if !payload.is_empty() {
                return Err(payload.error(ErrorKind::TrailingBytes));
            }
            match Value::from_enum_code(enumerated, code) {
                Some(v) => v,
                None => return Ok(None),
            }
        }
    };
    Ok(Some(value))
}

// ---- text -----------------------------------------------------------------------------------

/// Writes `s` quoted: `"`, `\` and control characters escaped.
pub(crate) fn write_quoted(out: &mut String, s: &str) {
    out.push('"');
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if c.is_control() => {
                use fmt::Write as _;
                let _ = write!(out, "\\u{{{:x}}}", c as u32);
            }
            c => out.push(c),
        }
    }
    out.push('"');
}

/// Reads a string written by [`write_quoted`]: the whole of `token`.
pub(crate) fn read_quoted(token: &str) -> Option<String> {
    let inner = token.strip_prefix('"')?.strip_suffix('"')?;
    let mut out = String::new();
    let mut chars = inner.chars();
    while let Some(c) = chars.next() {
        match c {
            '\\' => match chars.next()? {
                '"' => out.push('"'),
                '\\' => out.push('\\'),
                'n' => out.push('\n'),
                'r' => out.push('\r'),
                't' => out.push('\t'),
                'u' => {
                    if chars.next()? != '{' {
                        return None;
                    }
                    let mut hex = String::new();
                    loop {
                        match chars.next()? {
                            '}' => break,
                            h => hex.push(h),
                        }
                    }
                    out.push(char::from_u32(hex_digits(&hex)?)?);
                }
                _ => return None,
            },
            '"' => return None,
            c => out.push(c),
        }
    }
    Some(out)
}

/// Writes `bytes` as `x"0a1b"`.
pub(crate) fn write_hex(out: &mut String, bytes: &[u8]) {
    use fmt::Write as _;
    out.push_str("x\"");
    for b in bytes {
        let _ = write!(out, "{b:02x}");
    }
    out.push('"');
}

/// The number `digits` are in base 16: digits only, where the standard library also takes a sign.
fn hex_digits(digits: &str) -> Option<u32> {
    if !digits.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    u32::from_str_radix(digits, 16).ok()
}

/// Reads bytes written by [`write_hex`].
pub(crate) fn read_hex(token: &str) -> Option<Vec<u8>> {
    let hex = token.strip_prefix("x\"")?.strip_suffix('"')?;
    if hex.len() % 2 != 0 {
        return None;
    }
    (0..hex.len())
        .step_by(2)
        .map(|i| u8::try_from(hex_digits(hex.get(i..i + 2)?)?).ok())
        .collect()
}

/// Writes `value` as the text forms use it.
pub(crate) fn write_value(out: &mut String, value: &Value) {
    use fmt::Write as _;
    match value {
        Value::Bool(b) => {
            let _ = write!(out, "{b}");
        }
        Value::Length(l) => {
            let _ = write!(out, "{l}");
        }
        Value::Color(c) => {
            let _ = write!(out, "{c}");
        }
        Value::String(s) => write_quoted(out, s),
        Value::Url(u) => write_quoted(out, u.as_str()),
        Value::Count(n) => {
            let _ = write!(out, "{n}");
        }
        other => out.push_str(other.enum_name().unwrap_or("?")),
    }
}

/// Reads a value of `prop`'s type from its text.
pub(crate) fn read_value_text(prop: Prop, token: &str) -> Option<Value> {
    Some(match prop.ty() {
        ValueType::Bool => match token {
            "true" => Value::Bool(true),
            "false" => Value::Bool(false),
            _ => return None,
        },
        ValueType::Length => {
            let split = token
                .find(|c: char| c.is_ascii_alphabetic())
                .unwrap_or(token.len());
            let (number, unit) = token.split_at(split);
            let unit = Unit::from_name(unit)?;
            let value: f32 = number.parse().ok()?;
            let length = Length::new(unit, value)?;
            // Only the canonical spelling.
            if length.to_string() != token {
                return None;
            }
            Value::Length(length)
        }
        ValueType::Color => {
            let hex = token.strip_prefix('#')?;
            if hex.len() != 8 || !hex.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')) {
                return None;
            }
            Value::Color(Color::from_rgba(u32::from_str_radix(hex, 16).ok()?))
        }
        ValueType::String => Value::String(read_quoted(token)?),
        ValueType::Url => Value::Url(Url::new(read_quoted(token)?).ok()?),
        ValueType::Count => {
            let n: u32 = token.parse().ok()?;
            // Only the canonical spelling: decimal digits, no sign, no leading zero.
            if n.to_string() != token {
                return None;
            }
            Value::Count(n)
        }
        enumerated => Value::from_enum_name(enumerated, token)?,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::vocab::Flow;

    #[test]
    fn lengths_are_finite_not_negative_and_have_one_zero() {
        assert!(Length::px(f32::NAN).is_none());
        assert!(Length::px(f32::INFINITY).is_none());
        assert!(Length::px(-1.0).is_none());
        let zero = Length::px(-0.0).unwrap();
        assert!(zero.value().is_sign_positive());
        assert_eq!(zero, Length::whole_px(0));
        assert_eq!(Length::whole_px(8).to_string(), "8px");
        assert_eq!(Length::px(0.5).unwrap().to_string(), "0.5px");
    }

    #[test]
    fn hex_in_the_text_form_is_digits_and_nothing_else() {
        assert_eq!(read_hex("x\"0a1B\"").unwrap(), [0x0a, 0x1b]);
        assert_eq!(read_hex("x\"\"").unwrap(), []);
        for no in [
            "x\"+1\"", "x\"-1\"", "x\" 1\"", "x\"0\"", "x\"0g\"", "x\"é\"",
        ] {
            assert_eq!(read_hex(no), None, "{no}");
        }
        assert_eq!(read_quoted("\"\\u{e9}\\u{1F600}\"").unwrap(), "é😀");
        for no in ["+41", "-41", "", " 41", "4g", "d800", "110000", "100000041"] {
            assert_eq!(read_quoted(&format!("\"\\u{{{no}}}\"")), None, "{no}");
        }
        let color = |t: &str| read_value_text(Prop::Background, t);
        assert!(color("#0a1b2c3d").is_some());
        for no in ["#+a1b2c3d", "#0A1B2C3D", "#0a1b2c"] {
            assert_eq!(color(no), None, "{no}");
        }
    }

    #[test]
    fn props_stay_in_tag_order_and_typed() {
        let mut p = Props::new();
        p.set_gap(Length::whole_px(8));
        p.set_key("a");
        p.set_flow(Flow::Row);
        let tags: Vec<u32> = p.iter().map(|(p, _)| p.tag()).collect();
        assert_eq!(tags, [1, 9, 19]);
        assert_eq!(
            p.set(Prop::Gap, Value::Bool(true)),
            Err(WrongType {
                prop: Prop::Gap,
                given: ValueType::Bool
            })
        );
        assert_eq!(p.gap(), Some(Length::whole_px(8)));
        assert_eq!(p.remove(Prop::Key), Some(Value::String("a".into())));
        assert_eq!(p.key(), None);
        assert_eq!(p.len(), 2);
    }

    #[test]
    fn quoted_strings_read_back() {
        for s in [
            "",
            "plain",
            "a \"q\" \\ b",
            "line\nnext\ttab\r",
            "\u{0}\u{7f}\u{1b}",
            "é 😀",
        ] {
            let mut out = String::new();
            write_quoted(&mut out, s);
            assert_eq!(read_quoted(&out).as_deref(), Some(s), "{out}");
        }
        assert_eq!(read_quoted("\"a\"b\""), None);
        assert_eq!(read_quoted("\"\\q\""), None);
    }
}
