//! The interface a host reads from a module's bytes (`rweb_host::module`, what the wasm shell
//! uses, as the web platform's `WebAssembly` API gives no signatures) is the one Wasmtime reads
//! from the module it compiled, and the contract's check decides the same on both.

use rweb_host::guest::{ExternKind, StopReason, ValKind, check_interface};
use rweb_host::module::read_interface;
use wasmtime::{Engine, ExternType, Module, ValType};

/// Imports and exports, in the shape the contract's check takes.
type Interface = (Vec<(String, String, ExternKind)>, Vec<(String, ExternKind)>);

/// The interface as Wasmtime sees it.
fn wasmtime_interface(bytes: &[u8]) -> Interface {
    let module = Module::new(&Engine::default(), bytes).unwrap();
    let val = |v: ValType| {
        if matches!(v, ValType::I32) {
            ValKind::I32
        } else {
            ValKind::Other
        }
    };
    let kind = |ty: &ExternType| match ty {
        ExternType::Func(f) => ExternKind::Func {
            params: f.params().map(val).collect(),
            results: f.results().map(val).collect(),
        },
        ExternType::Memory(_) => ExternKind::Memory,
        ExternType::Table(_) => ExternKind::Table,
        ExternType::Global(_) => ExternKind::Global,
        _ => ExternKind::Other,
    };
    let imports = module
        .imports()
        .map(|i| (i.module().to_owned(), i.name().to_owned(), kind(&i.ty())))
        .collect();
    let exports = module
        .exports()
        .map(|e| (e.name().to_owned(), kind(&e.ty())))
        .collect();
    (imports, exports)
}

/// The contract's interface with `exports` replacing its three functions, and `extra`.
fn module(imports: &str, exports: &str, extra: &str) -> String {
    format!(
        r#"(module
  {imports}
  (memory (export "memory") 3 9)
  {exports}
  {extra})"#
    )
}

const IMPORT: &str = r#"(import "rweb" "output" (func $output (param i32 i32)))"#;
const EXPORTS: &str = r#"
  (func (export "rweb_alloc") (param i32) (result i32) (i32.const 1024))
  (func (export "rweb_start") (param i32 i32) (result i32) (i32.const 0))
  (func (export "rweb_input") (param i32 i32) (result i32) (i32.const 0))"#;

#[test]
fn the_interface_read_from_the_bytes_is_the_engine_s() {
    let cases: Vec<(&str, String, Result<(), StopReason>)> = vec![
        (
            "the contract's interface, with tables, globals and more functions",
            module(
                IMPORT,
                EXPORTS,
                r#"(type $v (func)) (table $a 2 funcref) (table (export "t") 3 funcref)
                   (global (export "g") (mut i32) (i32.const 0))
                   (func $two (result i32 i32) (i32.const 1) (i32.const 2))
                   (func (export "wide") (param i64 f32 f64) (result i64) (i64.const 0))
                   (func (export "nothing"))"#,
            ),
            Ok(()),
        ),
        ("no import at all", module("", EXPORTS, ""), Ok(())),
        (
            "another import",
            module(
                &format!(r#"{IMPORT} (import "env" "now" (func (result i32)))"#),
                EXPORTS,
                "",
            ),
            Err(StopReason::RefusedImport {
                module: "env".into(),
                name: "now".into(),
            }),
        ),
        (
            "the output import with another signature",
            module(
                r#"(import "rweb" "output" (func (param i32 i64)))"#,
                EXPORTS,
                "",
            ),
            Err(StopReason::RefusedImport {
                module: "rweb".into(),
                name: "output".into(),
            }),
        ),
        (
            "an imported memory",
            r#"(module (import "rweb" "memory" (memory 1)))"#.to_owned(),
            Err(StopReason::RefusedImport {
                module: "rweb".into(),
                name: "memory".into(),
            }),
        ),
        (
            "a missing export",
            module(
                IMPORT,
                r#"(func (export "rweb_alloc") (param i32) (result i32) (i32.const 1024))
                   (func (export "rweb_start") (param i32 i32) (result i32) (i32.const 0))"#,
                "",
            ),
            Err(StopReason::MissingExport("rweb_input".into())),
        ),
        (
            "an export with another signature",
            module(
                IMPORT,
                r#"(func (export "rweb_alloc") (param i32) (result i32) (i32.const 1024))
                   (func (export "rweb_start") (param i32 i32) (result i32) (i32.const 0))
                   (func (export "rweb_input") (param i32 i32) (result i64) (i64.const 0))"#,
                "",
            ),
            Err(StopReason::WrongExport("rweb_input".into())),
        ),
        (
            "an imported function exported under a contract name",
            module(
                &format!(r#"{IMPORT} (import "rweb" "output" (func $o2 (param i32 i32)))"#),
                r#"(func (export "rweb_alloc") (param i32) (result i32) (i32.const 1024))
                   (export "rweb_start" (func $o2))
                   (func (export "rweb_input") (param i32 i32) (result i32) (i32.const 0))"#,
                "",
            ),
            Err(StopReason::WrongExport("rweb_start".into())),
        ),
    ];
    for (name, wat, verdict) in cases {
        let bytes = wat::parse_str(&wat).unwrap_or_else(|e| panic!("{name}: {e}"));
        let read = read_interface(&bytes).unwrap_or_else(|e| panic!("{name}: {e}"));
        let (imports, exports) = wasmtime_interface(&bytes);
        assert_eq!(read.imports, imports, "{name}");
        assert_eq!(read.exports, exports, "{name}");
        assert_eq!(
            check_interface(&read.imports, &read.exports),
            verdict,
            "{name}"
        );
    }
}

#[test]
fn the_memories_and_tables_read_are_the_module_s() {
    let bytes = wat::parse_str(module(
        IMPORT,
        EXPORTS,
        "(table 2 funcref) (table 5 10 funcref)",
    ))
    .unwrap();
    let read = read_interface(&bytes).unwrap();
    assert_eq!(read.memories, 1);
    assert_eq!(read.initial_memory_bytes, Some(3 * 65536));
    assert_eq!(read.tables, 2);
    assert_eq!(read.initial_table_elements, 7);
    let needs = Module::new(&Engine::default(), &bytes)
        .unwrap()
        .resources_required();
    assert_eq!(needs.num_memories as usize, read.memories);
    assert_eq!(needs.num_tables as usize, read.tables);
}
