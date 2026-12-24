//! A guest module's self-description (`docs/GUEST.md`, section 10): a WebAssembly custom
//! section named [`NAME`] saying which contract level the module speaks, which view
//! vocabulary level it needs, which routes it serves, and which build of its app it belongs
//! to. A server reads it when it loads the module, so the module needs no second list beside
//! it.
//!
//! The section's payload has the form of a start record: the contract level (an integer),
//! then field records (`tag, length, payload`), every tag odd so a reader skips a field it
//! does not know:
//!
//! - [`field::LEVEL`] (once, first): the view vocabulary level the module needs, an integer;
//! - [`field::ROUTE`] (once per page, after `level`): a route pattern the module serves, UTF-8;
//! - [`field::BUILD`] (optional, once, after the routes): the identity of the app build the
//!   module belongs to, opaque bytes (1 to [`MAX_BUILD_BYTES`]); a server may require it.
//!
//! [`encoded_len`] and [`encode_const`] build the payload at compile time (what
//! `rweb::guest_pages!` puts in a `#[link_section]` static); [`Description::decode`] reads it
//! back, bounded; [`find`] finds the section in a module's bytes without parsing anything else.

use super::{GuestError, GuestErrorKind, put_record, utf8};
use crate::error::ErrorKind;
use crate::vocab::NEEDED_LEVEL;
use crate::wire::{Reader, put_uleb, skippable, uleb_len};

/// The custom section's name.
pub const NAME: &str = "rweb.guest";

/// The field tags of the section's payload.
pub mod field {
    /// `level`: the view vocabulary level the module needs (an integer).
    pub const LEVEL: u32 = 1;
    /// `route`: a route pattern the module serves (UTF-8), one record per page.
    pub const ROUTE: u32 = 3;
    /// `build`: the identity of the app build the module belongs to (opaque bytes).
    pub const BUILD: u32 = 5;
}

/// The largest payload a reader accepts.
pub const MAX_SECTION_BYTES: usize = 64 * 1024;

/// The most routes a reader accepts.
pub const MAX_ROUTES: usize = 256;

/// The longest `build` field a reader accepts, in bytes.
pub const MAX_BUILD_BYTES: usize = 64;

/// What a module says about itself.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Description {
    /// The contract level the module speaks.
    pub contract: u32,
    /// The view vocabulary level it needs (`None` when the section did not say).
    pub level: Option<u32>,
    /// The route patterns it serves, in the section's order.
    pub routes: Vec<String>,
    /// The identity of the app build it belongs to, opaque (`None` when the section did not
    /// say).
    pub build: Option<Vec<u8>>,
}

impl Description {
    /// The section's payload.
    pub fn encode(&self) -> Vec<u8> {
        let mut out = Vec::new();
        put_uleb(&mut out, self.contract);
        if let Some(level) = self.level {
            let mut f = Vec::new();
            put_uleb(&mut f, level);
            put_record(&mut out, field::LEVEL, &f);
        }
        for route in &self.routes {
            put_record(&mut out, field::ROUTE, route.as_bytes());
        }
        if let Some(build) = &self.build {
            put_record(&mut out, field::BUILD, build);
        }
        out
    }

    /// Reads a section's payload. Refused: more than [`MAX_SECTION_BYTES`] or
    /// [`MAX_ROUTES`], a malformed integer or record, a `level` that is repeated, comes after
    /// a route or holds anything after its integer, a route that is not UTF-8, is empty or
    /// comes after `build`, a `build` that is repeated, empty or longer than
    /// [`MAX_BUILD_BYTES`], and a field this reader does not know whose tag is even. Unknown
    /// odd fields are skipped.
    pub fn decode(bytes: &[u8]) -> Result<Self, GuestError> {
        if bytes.len() > MAX_SECTION_BYTES {
            return Err(GuestError {
                offset: 0,
                kind: GuestErrorKind::SectionTooLarge {
                    limit: MAX_SECTION_BYTES,
                },
            });
        }
        let mut r = Reader::new(bytes, 0);
        let mut out = Self {
            contract: r.uleb()?,
            ..Self::default()
        };
        while !r.is_empty() {
            let rec = r.record()?;
            let mut p = rec.payload;
            match rec.tag {
                field::LEVEL => {
                    if out.level.is_some() || !out.routes.is_empty() || out.build.is_some() {
                        return Err(GuestError {
                            offset: rec.offset,
                            kind: GuestErrorKind::FieldOrder { tag: rec.tag },
                        });
                    }
                    out.level = Some(p.uleb()?);
                    if !p.is_empty() {
                        return Err(p.error(ErrorKind::TrailingBytes).into());
                    }
                }
                field::ROUTE => {
                    if out.build.is_some() {
                        return Err(GuestError {
                            offset: rec.offset,
                            kind: GuestErrorKind::FieldOrder { tag: rec.tag },
                        });
                    }
                    if out.routes.len() >= MAX_ROUTES {
                        return Err(GuestError {
                            offset: rec.offset,
                            kind: GuestErrorKind::TooManyRoutes { limit: MAX_ROUTES },
                        });
                    }
                    let at = p.offset();
                    let route = utf8(at, p.rest())?;
                    if route.is_empty() {
                        return Err(GuestError {
                            offset: at,
                            kind: GuestErrorKind::EmptyRoute,
                        });
                    }
                    out.routes.push(route);
                }
                field::BUILD => {
                    if out.build.is_some() {
                        return Err(GuestError {
                            offset: rec.offset,
                            kind: GuestErrorKind::FieldOrder { tag: rec.tag },
                        });
                    }
                    let build = p.rest();
                    if build.is_empty() || build.len() > MAX_BUILD_BYTES {
                        return Err(GuestError {
                            offset: rec.offset,
                            kind: GuestErrorKind::BuildLength {
                                len: build.len(),
                                limit: MAX_BUILD_BYTES,
                            },
                        });
                    }
                    out.build = Some(build.to_vec());
                }
                tag if skippable(tag) => {}
                tag => {
                    return Err(GuestError {
                        offset: rec.offset,
                        kind: GuestErrorKind::View(ErrorKind::UnknownRecord { tag }),
                    });
                }
            }
        }
        Ok(out)
    }
}

/// The length of the payload [`encode_const`] writes for `routes` and `build`.
pub const fn encoded_len(routes: &[&str], build: Option<&[u8]>) -> usize {
    let level_len = uleb_len(NEEDED_LEVEL);
    let mut n =
        uleb_len(super::CONTRACT) + uleb_len(field::LEVEL) + uleb_len(level_len as u32) + level_len;
    let mut i = 0;
    while i < routes.len() {
        let len = routes[i].len();
        n += uleb_len(field::ROUTE) + uleb_len(len as u32) + len;
        i += 1;
    }
    if let Some(build) = build {
        n += uleb_len(field::BUILD) + uleb_len(build.len() as u32) + build.len();
    }
    n
}

/// The payload for `routes` and `build` at this crate's contract level ([`super::CONTRACT`]) and
/// the vocabulary level a page needs ([`NEEDED_LEVEL`]), at compile time. `N` must be
/// [`encoded_len`]`(routes, build)`, and `build` 1 to [`MAX_BUILD_BYTES`] long; anything else
/// fails the constant's evaluation.
pub const fn encode_const<const N: usize>(routes: &[&str], build: Option<&[u8]>) -> [u8; N] {
    let mut out = [0u8; N];
    let mut at = put_uleb_const(&mut out, 0, super::CONTRACT);
    at = put_uleb_const(&mut out, at, field::LEVEL);
    at = put_uleb_const(&mut out, at, uleb_len(NEEDED_LEVEL) as u32);
    at = put_uleb_const(&mut out, at, NEEDED_LEVEL);
    let mut i = 0;
    while i < routes.len() {
        let bytes = routes[i].as_bytes();
        at = put_uleb_const(&mut out, at, field::ROUTE);
        at = put_uleb_const(&mut out, at, bytes.len() as u32);
        let mut j = 0;
        while j < bytes.len() {
            out[at] = bytes[j];
            at += 1;
            j += 1;
        }
        i += 1;
    }
    if let Some(build) = build {
        assert!(
            !build.is_empty() && build.len() <= MAX_BUILD_BYTES,
            "a build identity is 1 to 64 bytes long"
        );
        at = put_uleb_const(&mut out, at, field::BUILD);
        at = put_uleb_const(&mut out, at, build.len() as u32);
        let mut j = 0;
        while j < build.len() {
            out[at] = build[j];
            at += 1;
            j += 1;
        }
    }
    assert!(
        at == N,
        "the section's length is not `encoded_len(routes, build)`"
    );
    out
}

/// Writes `v` as unsigned LEB128 at `out[at..]`; the offset after it.
const fn put_uleb_const<const N: usize>(out: &mut [u8; N], mut at: usize, mut v: u32) -> usize {
    loop {
        let byte = (v & 0x7f) as u8;
        v >>= 7;
        if v == 0 {
            out[at] = byte;
            return at + 1;
        }
        out[at] = byte | 0x80;
        at += 1;
    }
}

/// The payload of the custom section [`NAME`] in the WebAssembly module `module`, or `None`
/// when it has none. Only the module's preamble and section headers are read (each size
/// checked against the bytes left); the code is not parsed or validated. Refused: bytes that
/// are not a WebAssembly 1.0 module, a section header that is malformed or runs past the end,
/// and two sections of that name.
pub fn find(module: &[u8]) -> Result<Option<&[u8]>, GuestError> {
    const PREAMBLE: [u8; 8] = [0x00, 0x61, 0x73, 0x6d, 0x01, 0x00, 0x00, 0x00];
    if module.len() < PREAMBLE.len() || module[..PREAMBLE.len()] != PREAMBLE {
        return Err(GuestError {
            offset: 0,
            kind: GuestErrorKind::NotWasm,
        });
    }
    let mut at = PREAMBLE.len();
    let mut found: Option<&[u8]> = None;
    while at < module.len() {
        let id = module[at];
        let (size, after) = wasm_leb(module, at + 1)?;
        let end = after
            .checked_add(size as usize)
            .filter(|end| *end <= module.len())
            .ok_or(GuestError {
                offset: at + 1,
                kind: GuestErrorKind::View(ErrorKind::LengthPastEnd { length: size }),
            })?;
        if id == 0 {
            let (name_len, name_at) = wasm_leb(&module[..end], after)?;
            let name_end = name_at
                .checked_add(name_len as usize)
                .filter(|e| *e <= end)
                .ok_or(GuestError {
                    offset: after,
                    kind: GuestErrorKind::View(ErrorKind::LengthPastEnd { length: name_len }),
                })?;
            if &module[name_at..name_end] == NAME.as_bytes() {
                if found.is_some() {
                    return Err(GuestError {
                        offset: at,
                        kind: GuestErrorKind::TwoSections,
                    });
                }
                found = Some(&module[name_end..end]);
            }
        }
        at = end;
    }
    Ok(found)
}

/// A WebAssembly `u32` (unsigned LEB128 of at most five bytes; padded forms are valid there)
/// at `bytes[at..]`: its value and the offset after it.
fn wasm_leb(bytes: &[u8], at: usize) -> Result<(u32, usize), GuestError> {
    let mut value: u32 = 0;
    for i in 0..5 {
        let Some(&b) = bytes.get(at + i) else {
            return Err(GuestError {
                offset: at,
                kind: GuestErrorKind::View(ErrorKind::UnexpectedEnd),
            });
        };
        if i == 4 && b & 0xf0 != 0 {
            return Err(GuestError {
                offset: at,
                kind: GuestErrorKind::View(ErrorKind::IntegerTooLarge),
            });
        }
        value |= u32::from(b & 0x7f) << (7 * i);
        if b & 0x80 == 0 {
            return Ok((value, at + i + 1));
        }
    }
    Err(GuestError {
        offset: at,
        kind: GuestErrorKind::View(ErrorKind::IntegerTooLarge),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const ROUTES: [&str; 2] = ["/orders/{id}/actions", "/"];
    const LEN: usize = encoded_len(&ROUTES, None);
    static CONST: [u8; LEN] = encode_const::<LEN>(&ROUTES, None);
    const BUILD: [u8; 32] = [7; 32];
    const BUILT_LEN: usize = encoded_len(&ROUTES, Some(&BUILD));
    static BUILT: [u8; BUILT_LEN] = encode_const::<BUILT_LEN>(&ROUTES, Some(&BUILD));

    fn module_with(sections: &[(u8, &[u8])]) -> Vec<u8> {
        let mut m = vec![0x00, 0x61, 0x73, 0x6d, 0x01, 0x00, 0x00, 0x00];
        for (id, payload) in sections {
            m.push(*id);
            put_uleb(&mut m, payload.len() as u32);
            m.extend_from_slice(payload);
        }
        m
    }

    fn custom(name: &str, payload: &[u8]) -> Vec<u8> {
        let mut s = Vec::new();
        put_uleb(&mut s, name.len() as u32);
        s.extend_from_slice(name.as_bytes());
        s.extend_from_slice(payload);
        s
    }

    #[test]
    fn the_constant_encoder_writes_what_the_encoder_writes() {
        let mut d = Description {
            contract: super::super::CONTRACT,
            level: Some(NEEDED_LEVEL),
            routes: ROUTES.iter().map(|r| (*r).to_owned()).collect(),
            build: None,
        };
        assert_eq!(CONST.to_vec(), d.encode());
        assert_eq!(Description::decode(&CONST).unwrap(), d);
        d.build = Some(BUILD.to_vec());
        assert_eq!(BUILT.to_vec(), d.encode());
        assert_eq!(Description::decode(&BUILT).unwrap(), d);
        // The field is the last record: tag 5, length 32, the bytes.
        assert_eq!(BUILT[..LEN], CONST[..]);
        assert_eq!(BUILT[LEN..LEN + 2], [5, 32]);
    }

    #[test]
    fn decode_refuses_a_build_field_repeated_out_of_order_or_out_of_bounds() {
        let base = |build: Option<Vec<u8>>| Description {
            contract: 1,
            level: Some(2),
            routes: vec!["/".into()],
            build,
        };
        let refused = |bytes: &[u8]| Description::decode(bytes).unwrap_err().kind;
        let mut twice = base(Some(vec![1])).encode();
        put_record(&mut twice, field::BUILD, &[1]);
        assert_eq!(
            refused(&twice),
            GuestErrorKind::FieldOrder { tag: field::BUILD }
        );
        let mut route_after = base(Some(vec![1])).encode();
        put_record(&mut route_after, field::ROUTE, b"/x");
        assert_eq!(
            refused(&route_after),
            GuestErrorKind::FieldOrder { tag: field::ROUTE }
        );
        let mut level_after = Vec::new();
        put_uleb(&mut level_after, 1);
        put_record(&mut level_after, field::BUILD, &[1]);
        put_record(&mut level_after, field::LEVEL, &[2]);
        assert_eq!(
            refused(&level_after),
            GuestErrorKind::FieldOrder { tag: field::LEVEL }
        );
        let limit = MAX_BUILD_BYTES;
        assert_eq!(
            refused(&base(Some(Vec::new())).encode()),
            GuestErrorKind::BuildLength { len: 0, limit }
        );
        assert_eq!(
            refused(&base(Some(vec![9; limit + 1])).encode()),
            GuestErrorKind::BuildLength {
                len: limit + 1,
                limit
            }
        );
        let longest = base(Some(vec![9; limit]));
        assert_eq!(Description::decode(&longest.encode()).unwrap(), longest);
        // A module without the field reads as one with no identity.
        assert_eq!(
            Description::decode(&base(None).encode()).unwrap().build,
            None
        );
    }

    #[test]
    fn find_reads_only_section_headers() {
        let payload = CONST.to_vec();
        let named = custom(NAME, &payload);
        let other = custom("name", b"\x01\x02");
        // A type section with junk in it: never parsed.
        let m = module_with(&[(1, b"\xff\xff"), (0, &other), (0, &named), (10, b"")]);
        assert_eq!(find(&m).unwrap(), Some(&payload[..]));
        assert_eq!(find(&module_with(&[(0, &other)])).unwrap(), None);
    }

    #[test]
    fn find_accepts_padded_section_sizes() {
        let named = custom(NAME, &CONST);
        let mut m = vec![0x00, 0x61, 0x73, 0x6d, 0x01, 0x00, 0x00, 0x00, 0];
        let n = named.len() as u32;
        m.extend_from_slice(&[
            (n & 0x7f) as u8 | 0x80,
            ((n >> 7) & 0x7f) as u8 | 0x80,
            0x80,
            0x80,
            0x00,
        ]);
        m.extend_from_slice(&named);
        assert_eq!(find(&m).unwrap(), Some(&CONST[..]));
    }

    #[test]
    fn find_refuses_what_is_not_a_module_or_runs_past_the_end() {
        assert_eq!(find(b"\0asm").unwrap_err().kind, GuestErrorKind::NotWasm);
        assert_eq!(
            find(b"\0asm\x02\0\0\0").unwrap_err().kind,
            GuestErrorKind::NotWasm
        );
        let mut m = module_with(&[(1, b"abc")]);
        m.truncate(m.len() - 1);
        assert!(matches!(
            find(&m).unwrap_err().kind,
            GuestErrorKind::View(ErrorKind::LengthPastEnd { .. })
        ));
        let named = custom(NAME, &CONST);
        let twice = module_with(&[(0, &named), (0, &named)]);
        assert_eq!(find(&twice).unwrap_err().kind, GuestErrorKind::TwoSections);
    }

    #[test]
    fn decode_refuses_malformed_payloads() {
        let enc = |d: &Description| d.encode();
        let mut late_level = Vec::new();
        put_uleb(&mut late_level, 1);
        put_record(&mut late_level, field::ROUTE, b"/");
        put_record(&mut late_level, field::LEVEL, &[2]);
        assert_eq!(
            Description::decode(&late_level).unwrap_err().kind,
            GuestErrorKind::FieldOrder { tag: field::LEVEL }
        );
        let empty = enc(&Description {
            contract: 1,
            level: Some(2),
            routes: vec![String::new()],
            build: None,
        });
        assert_eq!(
            Description::decode(&empty).unwrap_err().kind,
            GuestErrorKind::EmptyRoute
        );
        let mut even = enc(&Description {
            contract: 1,
            level: None,
            routes: vec![],
            build: None,
        });
        put_record(&mut even, 4, b"");
        assert!(Description::decode(&even).is_err());
        let mut odd = enc(&Description {
            contract: 1,
            level: Some(2),
            routes: vec!["/".into()],
            build: None,
        });
        put_record(&mut odd, 7, b"future");
        assert_eq!(Description::decode(&odd).unwrap().routes, vec!["/"]);
        let too_many = Description {
            contract: 1,
            level: None,
            routes: vec!["/".into(); MAX_ROUTES + 1],
            build: None,
        };
        assert_eq!(
            Description::decode(&too_many.encode()).unwrap_err().kind,
            GuestErrorKind::TooManyRoutes { limit: MAX_ROUTES }
        );
        assert!(matches!(
            Description::decode(&vec![0; MAX_SECTION_BYTES + 1])
                .unwrap_err()
                .kind,
            GuestErrorKind::SectionTooLarge { .. }
        ));
    }
}
