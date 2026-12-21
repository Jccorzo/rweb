//! The WebAssembly feature set of the guest contract (`docs/GUEST.md`, section 1) on the real
//! engine: a module using every feature in the set compiles, and a module using any feature
//! outside it is refused as invalid before any of its code runs.

use std::future::Future;
use std::sync::Arc;
use std::task::{Context, Poll, Wake, Waker};

use rweb_guest::WasmtimeEngine;
use rweb_runtime::guest::{GuestEngine, ModuleHash, StopReason, VerifiedModule};

struct Unpark(std::thread::Thread);

impl Wake for Unpark {
    fn wake(self: Arc<Self>) {
        self.0.unpark();
    }
}

fn block_on<F: Future>(f: F) -> F::Output {
    let mut f = std::pin::pin!(f);
    let waker = Waker::from(Arc::new(Unpark(std::thread::current())));
    let mut cx = Context::from_waker(&waker);
    loop {
        if let Poll::Ready(v) = f.as_mut().poll(&mut cx) {
            return v;
        }
        std::thread::park();
    }
}

/// A module with the contract's interface, `memory` as its memory declaration and `extra` at
/// module level.
fn module(memory: &str, extra: &str) -> String {
    format!(
        r#"(module
  (import "rweb" "output" (func $output (param i32 i32)))
  {memory}
  (func (export "rweb_alloc") (param i32) (result i32) (i32.const 1024))
  (func (export "rweb_start") (param i32 i32) (result i32) (i32.const 0))
  (func (export "rweb_input") (param i32 i32) (result i32) (i32.const 0))
  {extra})"#
    )
}

const MEMORY: &str = r#"(memory (export "memory") 1)"#;

fn compile(wat: &str) -> Result<(), StopReason> {
    let bytes = wat::parse_str(wat).unwrap_or_else(|e| panic!("{e}\n{wat}"));
    let module = VerifiedModule::verify(ModuleHash::of(&bytes), bytes, 1 << 20).unwrap();
    let engine = WasmtimeEngine::new().unwrap();
    block_on(engine.compile(module)).map(drop)
}

#[test]
fn every_feature_in_the_set_is_accepted() {
    let extra = r#"
  ;; mutable globals
  (global $g (mut i32) (i32.const 0))
  ;; reference types: two tables, call_indirect on the second, ref.func, ref.null, table.get
  (type $v (func))
  (table $a 1 funcref)
  (table $b 1 funcref)
  (elem (table $b) (i32.const 0) func $nothing)
  (func $nothing)
  ;; multi-value: two results, and a block with a parameter
  (func $two (result i32 i32) (i32.const 1) (i32.const 2))
  (data $d "abc")
  (func (export "uses_the_set")
    (global.set $g (i32.const 1))
    (call_indirect $b (type $v) (i32.const 0))
    (drop (ref.func $nothing))
    (drop (ref.is_null (ref.null func)))
    (drop (table.get $a (i32.const 0)))
    (drop (i32.add (call $two)))
    i32.const 0
    block (param i32) (result i32) i32.const 1 i32.add end
    drop
    ;; sign extension
    (drop (i32.extend8_s (i32.const 255)))
    (drop (i64.extend32_s (i64.const 1)))
    ;; saturating float to int
    (drop (i32.trunc_sat_f32_s (f32.const 3e10)))
    ;; bulk memory
    (memory.fill (i32.const 0) (i32.const 0) (i32.const 8))
    (memory.copy (i32.const 8) (i32.const 0) (i32.const 8))
    (memory.init $d (i32.const 0) (i32.const 0) (i32.const 3))
    (data.drop $d)
    (table.copy $a $b (i32.const 0) (i32.const 0) (i32.const 1)))"#;
    assert_eq!(compile(&module(MEMORY, extra)), Ok(()));
}

/// Each feature outside the set, as the smallest module that uses it.
const OUTSIDE: &[(&str, &str, &str)] = &[
    // Reference types are in the set with `funcref` only: no host reference can reach a guest.
    ("externref tables", MEMORY, "(table 1 externref)"),
    ("externref values", MEMORY, "(func (local externref))"),
    (
        "fixed-width SIMD",
        MEMORY,
        "(func (drop (v128.const i32x4 0 0 0 0)))",
    ),
    (
        "relaxed SIMD",
        MEMORY,
        "(func (drop (i8x16.relaxed_swizzle (v128.const i32x4 0 0 0 0) (v128.const i32x4 0 0 0 0))))",
    ),
    (
        "threads (atomics)",
        MEMORY,
        "(func (drop (i32.atomic.load (i32.const 0))))",
    ),
    (
        "threads (shared memory)",
        r#"(memory (export "memory") 1 1 shared)"#,
        "",
    ),
    ("multiple memories", MEMORY, "(memory $second 1)"),
    ("64-bit memory", r#"(memory (export "memory") i64 1)"#, ""),
    (
        "custom page sizes",
        r#"(memory (export "memory") 65536 (pagesize 1))"#,
        "",
    ),
    ("tail calls", MEMORY, "(func $f (return_call $f))"),
    (
        "extended constant expressions",
        MEMORY,
        "(global i32 (i32.add (i32.const 1) (i32.const 2)))",
    ),
    ("exception handling", MEMORY, "(tag $e) (func (throw $e))"),
    (
        "legacy exception handling",
        MEMORY,
        "(func try catch_all end)",
    ),
    (
        "typed function references",
        MEMORY,
        "(type $t (func)) (func $g) (elem declare func $g) (func (call_ref $t (ref.func $g)))",
    ),
    (
        "garbage collection",
        MEMORY,
        "(type $s (struct)) (func (drop (struct.new $s)))",
    ),
    (
        "wide arithmetic",
        MEMORY,
        "(func (drop (drop (i64.add128 (i64.const 0) (i64.const 0) (i64.const 0) (i64.const 0)))))",
    ),
];

#[test]
fn every_feature_outside_the_set_is_refused_as_invalid() {
    let mut accepted = Vec::new();
    for (name, memory, extra) in OUTSIDE {
        match compile(&module(memory, extra)) {
            Err(StopReason::Invalid(_)) => {}
            other => accepted.push(format!("{name}: {other:?}")),
        }
    }
    assert!(
        accepted.is_empty(),
        "modules using features outside the set were not refused as invalid:\n{}",
        accepted.join("\n")
    );
}
