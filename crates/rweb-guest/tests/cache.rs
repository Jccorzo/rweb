//! The engine's compiled modules: which one goes when a new one needs its place, and that a
//! compile whose caller went away while it ran is kept too.
//!
//! What is kept shows by holding the engine's one turn to compile: a module that is kept is
//! there at once, and any other waits for the turn.

mod wait;

use std::future::Future;
use std::pin::pin;
use std::task::{Context, Poll, Waker};

use rweb_guest::WasmtimeEngine;
use rweb_host::guest::{GuestEngine, ModuleHash, VerifiedModule};
use wait::block_on;

/// A module that follows the contract and does nothing; another one for each `n`.
fn module(n: u32) -> VerifiedModule {
    let bytes = wat::parse_str(format!(
        r#"(module
  (memory (export "memory") 1)
  (func (export "rweb_alloc") (param i32) (result i32) (i32.const 1024))
  (func (export "rweb_start") (param i32 i32) (result i32) (i32.const 0))
  (func (export "rweb_input") (param i32 i32) (result i32) (i32.const {n})))"#
    ))
    .unwrap();
    VerifiedModule::verify(ModuleHash::of(&bytes), bytes, 1 << 20).unwrap()
}

/// Which of the modules numbered `0..of` the engine keeps.
fn kept(engine: &WasmtimeEngine, of: u32) -> Vec<u32> {
    let turn = block_on(engine.compile_gate().turn());
    let kept = (0..of)
        .filter(|n| {
            let compile = pin!(engine.compile(module(*n)));
            match compile.poll(&mut Context::from_waker(Waker::noop())) {
                Poll::Ready(answer) => answer.is_ok(),
                Poll::Pending => false,
            }
        })
        .collect();
    drop(turn);
    kept
}

#[test]
fn the_module_asked_for_longest_ago_gives_up_its_place() {
    let engine = WasmtimeEngine::with_cache_capacity(3).unwrap();
    for n in [0, 1, 2] {
        block_on(engine.compile(module(n))).unwrap();
    }
    // The first one compiled is asked for again: it is the last one used now.
    block_on(engine.compile(module(0))).unwrap();
    block_on(engine.compile(module(3))).unwrap();
    assert_eq!(engine.cached_modules(), 3);
    assert_eq!(kept(&engine, 4), [0, 2, 3]);
}

#[test]
fn a_compile_whose_caller_went_away_is_kept() {
    let engine = WasmtimeEngine::new().unwrap();
    {
        // It starts on a thread of its own, and nobody asks for its answer.
        let mut compile = engine.compile(module(0));
        let _ = compile
            .as_mut()
            .poll(&mut Context::from_waker(Waker::noop()));
    }
    // The turn is free again once the compile has ended.
    drop(block_on(engine.compile_gate().turn()));
    assert_eq!(kept(&engine, 1), [0]);
}
