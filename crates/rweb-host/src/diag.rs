//! One diagnostic type for everything a host reports about a page: where, and what.

use std::fmt;

/// A failure with its location: the module (as `name.rs`, or a URL for network failures), the
/// 1-based line and column (0 when the failure has no place in a source), and the message.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Diagnostic {
    /// The module file (`orders.rs`) or what was being loaded.
    pub file: String,
    /// 1-based line, 0 when there is none.
    pub line: u32,
    /// 1-based column, 0 when there is none.
    pub col: u32,
    /// What went wrong.
    pub message: String,
}

impl Diagnostic {
    /// A diagnostic with no place in a source.
    pub fn general(file: impl Into<String>, message: impl Into<String>) -> Self {
        Self {
            file: file.into(),
            line: 0,
            col: 0,
            message: message.into(),
        }
    }

    /// A diagnostic at `line:col` of module `module`.
    pub fn at(module: &str, line: u32, col: u32, message: impl Into<String>) -> Self {
        Self {
            file: format!("{module}.rs"),
            line,
            col,
            message: message.into(),
        }
    }
}

impl fmt::Display for Diagnostic {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.line == 0 {
            write!(f, "{}: {}", self.file, self.message)
        } else {
            write!(
                f,
                "{}:{}:{}: {}",
                self.file, self.line, self.col, self.message
            )
        }
    }
}

impl std::error::Error for Diagnostic {}
