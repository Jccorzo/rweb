//! One diagnostic type for everything the runtime reports about a page: where, and what.
//!
//! The type lives in crate `rweb-host` (guest pages and the wasm shell report in it too) and is
//! re-exported here; [`from_hot`] and [`from_compile`] read hot-ui's diagnostics into it.

use hot_ui::{CompileDiag, HotDiagnostic};

pub use rweb_host::diag::Diagnostic;

/// A hot-ui diagnostic (a page's run or render), with its hint in parentheses.
pub fn from_hot(d: &HotDiagnostic) -> Diagnostic {
    let mut message = d.message.clone();
    if let Some(h) = &d.hint {
        message.push_str(" (");
        message.push_str(h);
        message.push(')');
    }
    Diagnostic {
        file: d.file.display().to_string(),
        line: d.line,
        col: d.col,
        message,
    }
}

/// A hot-ui compile diagnostic, with its hint in parentheses.
pub fn from_compile(d: &CompileDiag) -> Diagnostic {
    let mut message = d.message.clone();
    if let Some(h) = &d.hint {
        message.push_str(" (");
        message.push_str(h);
        message.push(')');
    }
    Diagnostic {
        file: format!("{}.rs", d.module.trim_end_matches(".rs")),
        line: d.line,
        col: d.column,
        message,
    }
}
