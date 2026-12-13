//! Build failures: every one names a file, line and column, and the build stage it stopped in.

use std::fmt;

use proc_macro2::Span;

/// A place in a source file. Lines and columns count from 1.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Location {
    /// The file, as the source set names it (`src/orders.rs`).
    pub file: String,
    /// The line.
    pub line: usize,
    /// The column, in characters.
    pub column: usize,
}

impl Location {
    /// The start of `span` in `file`.
    pub fn of(file: &str, span: Span) -> Self {
        let start = span.start();
        Self {
            file: file.to_owned(),
            line: start.line.max(1),
            column: start.column + 1,
        }
    }

    /// The first character of `file`.
    pub fn file_start(file: &str) -> Self {
        Self {
            file: file.to_owned(),
            line: 1,
            column: 1,
        }
    }
}

impl fmt::Display for Location {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}:{}:{}", self.file, self.line, self.column)
    }
}

/// One problem found in an app's source.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Diagnostic {
    /// Where.
    pub location: Location,
    /// What is wrong, in a sentence.
    pub message: String,
    /// Other places that explain it (the server-only item a client item names, the earlier
    /// declaration ...), each with a note.
    pub related: Vec<(Location, String)>,
}

impl Diagnostic {
    /// A problem at `location`.
    pub fn new(location: Location, message: impl Into<String>) -> Self {
        Self {
            location,
            message: message.into(),
            related: Vec::new(),
        }
    }

    /// With another place that explains it.
    #[must_use]
    pub fn related(mut self, location: Location, note: impl Into<String>) -> Self {
        self.related.push((location, note.into()));
        self
    }

    /// A `syn` error in `file` (its own span and message).
    pub fn from_syn(file: &str, error: &syn::Error) -> Self {
        Self::new(Location::of(file, error.span()), error.to_string())
    }
}

impl fmt::Display for Diagnostic {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}", self.location, self.message)?;
        for (location, note) in &self.related {
            write!(f, "\n  {location}: {note}")?;
        }
        Ok(())
    }
}

/// The stages of a build, in order. A build either passes every stage or stops at one with
/// its diagnostics; nothing half-built is ever returned.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Stage {
    /// Reading files and following `mod` declarations.
    Load,
    /// Parsing.
    Parse,
    /// Projecting the client source and computing schema hashes.
    Project,
    /// Checking `manifest!` against the pages and server functions in the source.
    Manifest,
    /// Slicing the client source per route.
    Slice,
    /// Checking the running binary's registrations against the source.
    Bind,
}

impl fmt::Display for Stage {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Load => "loading the sources",
            Self::Parse => "parsing",
            Self::Project => "projecting the client source",
            Self::Manifest => "checking the manifest",
            Self::Slice => "slicing routes",
            Self::Bind => "binding the running server to its sources",
        })
    }
}

/// Why a build failed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BuildError {
    /// The stage it stopped in.
    pub stage: Stage,
    /// Every problem found in that stage, in source order. Never empty.
    pub diagnostics: Vec<Diagnostic>,
}

impl BuildError {
    pub(crate) fn new(stage: Stage, mut diagnostics: Vec<Diagnostic>) -> Self {
        debug_assert!(!diagnostics.is_empty());
        diagnostics.sort_by(|a, b| a.location.cmp(&b.location));
        diagnostics.dedup();
        Self { stage, diagnostics }
    }

    pub(crate) fn one(stage: Stage, diagnostic: Diagnostic) -> Self {
        Self::new(stage, vec![diagnostic])
    }
}

impl fmt::Display for BuildError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "rweb build failed while {} ({} problem{}):",
            self.stage,
            self.diagnostics.len(),
            if self.diagnostics.len() == 1 { "" } else { "s" }
        )?;
        for d in &self.diagnostics {
            write!(f, "\n{d}")?;
        }
        Ok(())
    }
}

impl std::error::Error for BuildError {}
