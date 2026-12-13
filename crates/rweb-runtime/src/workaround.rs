//! Workarounds for hot-ui 0.2.0, each in one marked place.
//!
//! Every item here works around a behaviour of hot-ui 0.2.0 that the runtime cannot change
//! from outside. Each is narrow, says what it works around, and is the only place that does.
//! When hot-ui fixes one, its workaround is deleted here and nothing else changes.
//!
//! | Workaround | hot-ui 0.2.0 behaviour |
//! |---|---|
//! | [`AMBIENT_MACROS`] | `println!`, `print!`, `eprintln!`, `eprint!` and `dbg!` write to the host's stdout and stderr even in a sandboxed engine |
//! | [`AMBIENT_NAMES`] | the generated GPUI backend answers `cx.background_executor()` itself, whose `.timer(..)` is a host timer, with no hook to refuse it |
//!
//! Not worked around: the generated GPUI backend runs a spawned task on GPUI's executor with no
//! step budget and no task count, and a backend cannot replace its `spawn`. Each step still runs
//! under the evaluation limits; the runtime's task bounds hold on the headless backend only.

/// The engine module of the interpreter's prelude declarations (see
/// [`crate::program::PRELUDE_SOURCE`]): where `use rweb::prelude::*;` in page code finds them.
pub const PRELUDE_MODULE: &str = "rweb::prelude";

/// WORKAROUND (hot-ui 0.2.0: these macros print to the host process's stdout and stderr even
/// in an engine made with `CompileConfig::sandboxed()`). A sandboxed module that uses one is
/// refused before it reaches the engine.
pub const AMBIENT_MACROS: &[&str] = &["println", "print", "eprintln", "eprint", "dbg"];

/// WORKAROUND (hot-ui 0.2.0: the GPUI backend the bridge macros generate answers
/// `cx.background_executor()` itself, and the executor's `.timer(..)` is a host timer that the
/// runtime cannot bound or refuse). A sandboxed module that names one of these, as a method or
/// as a path, is refused before it reaches the engine, on every backend, so the profile is the
/// same everywhere.
pub const AMBIENT_NAMES: &[&str] = &["background_executor", "foreground_executor"];
