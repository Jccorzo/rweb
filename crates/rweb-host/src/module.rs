//! A guest module's interface, read from its bytes: what it imports and exports (functions
//! with their signatures), and how many memories and tables it has and how large they start.
//!
//! An engine that can say this about a module it compiled (Wasmtime can) does not need it. A
//! host whose engine cannot (the web platform's `WebAssembly` API names imports and exports and
//! their kinds, not their signatures) reads it here, from the same bytes the engine compiles, so
//! [`check_interface`](crate::guest::check_interface) decides the same way on both.
//!
//! This is not a validator: it reads the sections the interface is in (types, imports,
//! functions, tables, memories, exports) and walks past the others by their sizes, so a module
//! it reads may still fail to compile. What it cannot read (another binary format version, a
//! type form or a limit encoding outside the contract's feature set, a count or length past the
//! end) is an error, never a panic or an allocation the bytes do not pay for.

use crate::guest::{ExternKind, ValKind};

/// The interface of a module.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Interface {
    /// Its imports: module, name and kind, in order.
    pub imports: Vec<(String, String, ExternKind)>,
    /// Its exports: name and kind, in order.
    pub exports: Vec<(String, ExternKind)>,
    /// Its memories, imported or defined.
    pub memories: usize,
    /// Its tables, imported or defined.
    pub tables: usize,
    /// The initial size of its first memory, in bytes (`None` without one).
    pub initial_memory_bytes: Option<u64>,
    /// The initial elements of its tables, together.
    pub initial_table_elements: u64,
}

/// Why a module's interface cannot be read.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InterfaceError(pub String);

impl std::fmt::Display for InterfaceError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for InterfaceError {}

/// The bytes of a WebAssembly page of memory.
const PAGE: u64 = 64 * 1024;

/// Reads the interface of the module `bytes`.
pub fn read_interface(bytes: &[u8]) -> Result<Interface, InterfaceError> {
    let mut r = Reader { bytes, at: 0 };
    if r.take(4)? != b"\0asm" {
        return Err(err("not a WebAssembly module"));
    }
    if r.take(4)? != [1, 0, 0, 0] {
        return Err(err("not a WebAssembly 1 core module"));
    }
    let mut types: Vec<(Vec<ValKind>, Vec<ValKind>)> = Vec::new();
    let mut funcs: Vec<u32> = Vec::new();
    let mut out = Interface::default();
    let mut exports: Vec<(String, u8, u32)> = Vec::new();
    while !r.done() {
        let id = r.byte()?;
        let size = r.u32()? as usize;
        let body = r.take(size)?;
        let mut s = Reader { bytes: body, at: 0 };
        match id {
            1 => {
                for _ in 0..s.count()? {
                    if s.byte()? != 0x60 {
                        return Err(err("a type that is not a function type"));
                    }
                    let params = s.val_types()?;
                    let results = s.val_types()?;
                    types.push((params, results));
                }
            }
            2 => {
                for _ in 0..s.count()? {
                    let module = s.name()?;
                    let name = s.name()?;
                    let kind = match s.byte()? {
                        0x00 => {
                            let ty = s.u32()?;
                            funcs.push(ty);
                            func_kind(&types, ty)?
                        }
                        0x01 => {
                            out.tables += 1;
                            out.initial_table_elements =
                                out.initial_table_elements.saturating_add(s.table()?);
                            ExternKind::Table
                        }
                        0x02 => {
                            let min = s.limits()?;
                            out.memories += 1;
                            out.initial_memory_bytes
                                .get_or_insert(min.saturating_mul(PAGE));
                            ExternKind::Memory
                        }
                        0x03 => {
                            s.val_type()?;
                            s.byte()?;
                            ExternKind::Global
                        }
                        0x04 => {
                            s.byte()?;
                            s.u32()?;
                            ExternKind::Other
                        }
                        k => return Err(err(&format!("an import of unknown kind {k:#x}"))),
                    };
                    out.imports.push((module, name, kind));
                }
            }
            3 => {
                for _ in 0..s.count()? {
                    funcs.push(s.u32()?);
                }
            }
            4 => {
                for _ in 0..s.count()? {
                    out.tables += 1;
                    out.initial_table_elements =
                        out.initial_table_elements.saturating_add(s.table()?);
                }
            }
            5 => {
                for _ in 0..s.count()? {
                    let min = s.limits()?;
                    out.memories += 1;
                    out.initial_memory_bytes
                        .get_or_insert(min.saturating_mul(PAGE));
                }
            }
            7 => {
                for _ in 0..s.count()? {
                    let name = s.name()?;
                    let kind = s.byte()?;
                    let index = s.u32()?;
                    exports.push((name, kind, index));
                }
            }
            // Custom sections and those that are not interface: their sizes were read.
            _ => continue,
        }
        if !s.done() {
            return Err(err(&format!("section {id} is longer than what it holds")));
        }
    }
    for (name, kind, index) in exports {
        let kind = match kind {
            0x00 => {
                let ty = funcs
                    .get(index as usize)
                    .ok_or_else(|| err(&format!("export `{name}` names no function")))?;
                func_kind(&types, *ty)?
            }
            0x01 => ExternKind::Table,
            0x02 => ExternKind::Memory,
            0x03 => ExternKind::Global,
            _ => ExternKind::Other,
        };
        out.exports.push((name, kind));
    }
    Ok(out)
}

fn err(m: &str) -> InterfaceError {
    InterfaceError(m.to_owned())
}

fn func_kind(
    types: &[(Vec<ValKind>, Vec<ValKind>)],
    ty: u32,
) -> Result<ExternKind, InterfaceError> {
    let (params, results) = types
        .get(ty as usize)
        .ok_or_else(|| err(&format!("type {ty} does not exist")))?;
    Ok(ExternKind::Func {
        params: params.clone(),
        results: results.clone(),
    })
}

struct Reader<'a> {
    bytes: &'a [u8],
    at: usize,
}

impl<'a> Reader<'a> {
    fn done(&self) -> bool {
        self.at >= self.bytes.len()
    }

    fn take(&mut self, n: usize) -> Result<&'a [u8], InterfaceError> {
        let end = self
            .at
            .checked_add(n)
            .filter(|e| *e <= self.bytes.len())
            .ok_or_else(|| err("the module ends early"))?;
        let s = &self.bytes[self.at..end];
        self.at = end;
        Ok(s)
    }

    fn byte(&mut self) -> Result<u8, InterfaceError> {
        Ok(self.take(1)?[0])
    }

    /// An unsigned LEB128 of at most 32 bits.
    fn u32(&mut self) -> Result<u32, InterfaceError> {
        let mut v: u64 = 0;
        for i in 0..5 {
            let b = self.byte()?;
            v |= u64::from(b & 0x7f) << (7 * i);
            if b & 0x80 == 0 {
                return u32::try_from(v).map_err(|_| err("a number over 32 bits"));
            }
        }
        Err(err("a number over 32 bits"))
    }

    /// A vector's count: each element takes at least a byte, so a count past the end of the
    /// section is refused before anything is allocated for it.
    fn count(&mut self) -> Result<u32, InterfaceError> {
        let n = self.u32()?;
        if n as usize > self.bytes.len() - self.at {
            return Err(err("a count past the end of its section"));
        }
        Ok(n)
    }

    fn name(&mut self) -> Result<String, InterfaceError> {
        let n = self.u32()? as usize;
        let bytes = self.take(n)?;
        String::from_utf8(bytes.to_vec()).map_err(|_| err("a name that is not UTF-8"))
    }

    fn val_type(&mut self) -> Result<ValKind, InterfaceError> {
        match self.byte()? {
            0x7f => Ok(ValKind::I32),
            // i64, f32, f64, v128, funcref, externref.
            0x7e | 0x7d | 0x7c | 0x7b | 0x70 | 0x6f => Ok(ValKind::Other),
            t => Err(err(&format!(
                "value type {t:#x} is outside the contract's feature set"
            ))),
        }
    }

    fn val_types(&mut self) -> Result<Vec<ValKind>, InterfaceError> {
        let n = self.count()?;
        (0..n).map(|_| self.val_type()).collect()
    }

    /// Limits: the minimum (and maximum, which is not kept). Only the forms of the feature
    /// set: no shared memory, no 64-bit index.
    fn limits(&mut self) -> Result<u64, InterfaceError> {
        let flags = self.byte()?;
        let min = self.u32()?;
        match flags {
            0x00 => {}
            0x01 => {
                self.u32()?;
            }
            f => {
                return Err(err(&format!(
                    "limits of form {f:#x} are outside the contract's feature set"
                )));
            }
        }
        Ok(u64::from(min))
    }

    /// A table type: its element type and limits; gives the initial elements.
    fn table(&mut self) -> Result<u64, InterfaceError> {
        match self.byte()? {
            0x70 | 0x6f => {}
            t => {
                return Err(err(&format!(
                    "table element type {t:#x} is outside the contract's feature set"
                )));
            }
        }
        self.limits()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A module of `sections` (id and body).
    fn module(sections: &[(u8, Vec<u8>)]) -> Vec<u8> {
        let mut m = b"\0asm\x01\0\0\0".to_vec();
        for (id, body) in sections {
            m.push(*id);
            leb(&mut m, body.len() as u32);
            m.extend_from_slice(body);
        }
        m
    }

    fn leb(out: &mut Vec<u8>, mut v: u32) {
        loop {
            let b = (v & 0x7f) as u8;
            v >>= 7;
            if v == 0 {
                out.push(b);
                return;
            }
            out.push(b | 0x80);
        }
    }

    #[test]
    fn hostile_bytes_are_an_error_not_a_panic() {
        let cases: Vec<Vec<u8>> = vec![
            vec![],
            b"\0asm".to_vec(),
            b"\0asm\x0d\0\x01\0".to_vec(),
            b"\0as\x01\x01\0\0\0".to_vec(),
            // A section longer than the module.
            module(&[]).into_iter().chain([1, 0x7f]).collect(),
            // A count of four billion types in a five-byte section.
            module(&[(1, vec![0xff, 0xff, 0xff, 0xff, 0x0f])]),
            // A type that is not a function type.
            module(&[(1, vec![1, 0x50, 0, 0])]),
            // A number of six bytes.
            module(&[(3, vec![1, 0x80, 0x80, 0x80, 0x80, 0x80, 0])]),
            // An export naming a function that does not exist.
            module(&[(7, vec![1, 1, b'f', 0, 3])]),
            // Shared memory.
            module(&[(5, vec![1, 0x03, 1, 1])]),
            // A section that holds less than its size.
            module(&[(3, vec![0, 0])]),
            // A name that is not UTF-8.
            module(&[(7, vec![1, 1, 0xff, 2, 0])]),
        ];
        for bytes in cases {
            assert!(read_interface(&bytes).is_err(), "{bytes:?}");
        }
    }

    #[test]
    fn a_minimal_module_reads() {
        // (type (func (param i32 i32))) (import "rweb" "output" (func (type 0)))
        // (memory 2) (export "memory" (memory 0)) (export "f" (func 0))
        let bytes = module(&[
            (1, vec![1, 0x60, 2, 0x7f, 0x7f, 0]),
            (
                2,
                [&[1, 4][..], b"rweb", &[6], b"output", &[0x00, 0]].concat(),
            ),
            (5, vec![1, 0, 2]),
            (
                7,
                [&[2, 6][..], b"memory", &[2, 0], &[1], b"f", &[0, 0]].concat(),
            ),
            (0, [&[4][..], b"note", b"anything"].concat()),
        ]);
        let i = read_interface(&bytes).unwrap();
        let output = ExternKind::Func {
            params: vec![ValKind::I32, ValKind::I32],
            results: vec![],
        };
        assert_eq!(
            i.imports,
            [("rweb".to_owned(), "output".to_owned(), output.clone())]
        );
        assert_eq!(
            i.exports,
            [
                ("memory".to_owned(), ExternKind::Memory),
                ("f".to_owned(), output)
            ]
        );
        assert_eq!(i.memories, 1);
        assert_eq!(i.initial_memory_bytes, Some(2 * PAGE));
        assert_eq!(i.tables, 0);
    }
}
