//! An app's source files, and the module tree they form.
//!
//! The crate root (`src/lib.rs`) is read first; every `mod name;` that clients can see is
//! followed to `name.rs` or `name/mod.rs` beside it (or under the parent module's directory),
//! the way `rustc` does. A `mod` that is false for clients (`#[cfg(feature = "ssr")]`) is not
//! followed at all: its file never enters the build, so nothing in it can reach a client.
//! `#[path]` is refused, as is a module whose file is missing.

use std::borrow::Cow;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use syn::ext::IdentExt;
use syn::spanned::Spanned;

use crate::cfg;
use crate::diag::{BuildError, Diagnostic, Location, Stage};

/// One source file of an app.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct SourceFile {
    /// Its path relative to the crate's directory, with `/` separators (`src/orders.rs`).
    pub path: Cow<'static, str>,
    /// Its text.
    pub text: Cow<'static, str>,
}

impl SourceFile {
    /// A file whose path and text are compiled into the binary (what [`sources!`](crate::sources)
    /// produces).
    pub const fn embedded(path: &'static str, text: &'static str) -> Self {
        Self {
            path: Cow::Borrowed(path),
            text: Cow::Borrowed(text),
        }
    }

    /// A file from strings.
    pub fn new(path: impl Into<String>, text: impl Into<String>) -> Self {
        Self {
            path: Cow::Owned(path.into()),
            text: Cow::Owned(text.into()),
        }
    }
}

/// The files of an app: the crate root and whatever it declares. Where they come from (the
/// binary, the disk, a test) does not matter to the build.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SourceSet {
    root: String,
    files: BTreeMap<String, SourceFile>,
}

impl SourceSet {
    /// Files with the crate root at `root` (`src/lib.rs`). Later files with the same path
    /// replace earlier ones.
    pub fn new(root: impl Into<String>, files: impl IntoIterator<Item = SourceFile>) -> Self {
        Self {
            root: root.into(),
            files: files.into_iter().map(|f| (f.path.to_string(), f)).collect(),
        }
    }

    /// The crate root's path.
    pub fn root(&self) -> &str {
        &self.root
    }

    /// A file by path.
    pub fn get(&self, path: &str) -> Option<&SourceFile> {
        self.files.get(path)
    }

    /// Every file.
    pub fn files(&self) -> impl Iterator<Item = &SourceFile> {
        self.files.values()
    }
}

/// One module of the crate that has its own file, parsed.
#[derive(Clone, Debug)]
pub(crate) struct FileModule {
    /// Its path in the crate (`""` for the root, `orders`, `pages::orders`).
    pub(crate) module: String,
    /// Its file.
    pub(crate) path: String,
    /// The parsed file.
    pub(crate) file: syn::File,
    /// Child modules declared with `mod name;` that clients do not see, with where they are
    /// declared: their files are not read.
    pub(crate) skipped: Vec<(String, Location)>,
}

/// Reads the module tree from the crate root through `read`, which returns a file's text by
/// path. Every problem found is reported, in source order.
pub(crate) fn load(
    root: &str,
    mut read: impl FnMut(&str) -> Option<String>,
) -> Result<Vec<FileModule>, BuildError> {
    let mut out = Vec::new();
    let mut diagnostics = Vec::new();
    let mut parse_errors = Vec::new();
    let Some(text) = read(root) else {
        return Err(BuildError::one(
            Stage::Load,
            Diagnostic::new(
                Location::file_start(root),
                "the crate root is not in the source set",
            ),
        ));
    };
    let mut pending = vec![(String::new(), root.to_owned(), text)];
    while let Some((module, path, text)) = pending.pop() {
        let file = match syn::parse_file(&text) {
            Ok(file) => file,
            Err(e) => {
                parse_errors.push(Diagnostic::from_syn(&path, &e));
                continue;
            }
        };
        let mut skipped = Vec::new();
        for item in &file.items {
            let syn::Item::Mod(m) = item else { continue };
            if m.content.is_some() {
                continue;
            }
            let name = m.ident.unraw().to_string();
            let at = Location::of(&path, m.ident.span());
            match cfg::keeps(&m.attrs) {
                Ok(true) => {}
                Ok(false) => {
                    skipped.push((name, at));
                    continue;
                }
                Err(e) => {
                    diagnostics.push(Diagnostic::from_syn(&path, &e));
                    continue;
                }
            }
            if let Some(attr) = m.attrs.iter().find(|a| a.path().is_ident("path")) {
                diagnostics.push(Diagnostic::new(
                    Location::of(&path, attr.span()),
                    "`#[path]` on a module is not supported: put the file where `rustc` looks by default",
                ));
                continue;
            }
            let child = if module.is_empty() {
                name.clone()
            } else {
                format!("{module}::{name}")
            };
            let candidates = child_files(&path, &name);
            match candidates
                .iter()
                .find_map(|c| read(c).map(|t| (c.clone(), t)))
            {
                Some((child_path, text)) => pending.push((child, child_path, text)),
                None => diagnostics.push(Diagnostic::new(
                    at,
                    format!(
                        "module `{child}` not found: looked for {}",
                        candidates.join(" and ")
                    ),
                )),
            }
        }
        out.push(FileModule {
            module,
            path,
            file,
            skipped,
        });
    }
    if !parse_errors.is_empty() {
        return Err(BuildError::new(Stage::Parse, parse_errors));
    }
    if !diagnostics.is_empty() {
        return Err(BuildError::new(Stage::Load, diagnostics));
    }
    out.sort_by(|a, b| a.module.cmp(&b.module));
    Ok(out)
}

/// Where `rustc` looks for `mod name;` declared in `parent` (`src/lib.rs`, `src/a.rs`,
/// `src/a/mod.rs`).
fn child_files(parent: &str, name: &str) -> Vec<String> {
    let parent = Path::new(parent);
    let dir = parent.parent().unwrap_or(Path::new(""));
    let stem = parent.file_stem().and_then(|s| s.to_str()).unwrap_or("");
    let base: PathBuf = if matches!(stem, "lib" | "main" | "mod") {
        dir.to_path_buf()
    } else {
        dir.join(stem)
    };
    [
        base.join(format!("{name}.rs")),
        base.join(name).join("mod.rs"),
    ]
    .iter()
    .map(|p| p.to_string_lossy().replace('\\', "/"))
    .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn files(list: &[(&str, &str)]) -> impl FnMut(&str) -> Option<String> {
        let map: BTreeMap<String, String> = list
            .iter()
            .map(|(p, t)| ((*p).to_owned(), (*t).to_owned()))
            .collect();
        move |p| map.get(p).cloned()
    }

    #[test]
    fn follows_mod_declarations_like_rustc() {
        let modules = load(
            "src/lib.rs",
            files(&[
                (
                    "src/lib.rs",
                    "mod a; pub mod b; #[cfg(feature = \"ssr\")] mod db; mod inline {}",
                ),
                ("src/a.rs", "mod nested;"),
                ("src/a/nested.rs", "pub struct N;"),
                ("src/b/mod.rs", "mod c;"),
                ("src/b/c.rs", ""),
                ("src/db.rs", "this is not even Rust"),
            ]),
        )
        .unwrap();
        let names: Vec<(&str, &str)> = modules
            .iter()
            .map(|m| (m.module.as_str(), m.path.as_str()))
            .collect();
        assert_eq!(
            names,
            [
                ("", "src/lib.rs"),
                ("a", "src/a.rs"),
                ("a::nested", "src/a/nested.rs"),
                ("b", "src/b/mod.rs"),
                ("b::c", "src/b/c.rs"),
            ]
        );
        assert_eq!(
            modules[0].skipped[0].0, "db",
            "server-only files are never read"
        );
    }

    #[test]
    fn refuses_missing_files_path_attributes_and_unknown_cfg() {
        let err = load(
            "src/lib.rs",
            files(&[(
                "src/lib.rs",
                "mod gone;\n#[path = \"x.rs\"] mod p;\n#[cfg(unix)] mod u;",
            )]),
        )
        .unwrap_err();
        assert_eq!(err.stage, Stage::Load);
        let text = err.to_string();
        assert!(text.contains("src/lib.rs:1:5: module `gone` not found: looked for src/gone.rs and src/gone/mod.rs"), "{text}");
        assert!(text.contains("src/lib.rs:2:1: `#[path]`"), "{text}");
        assert!(
            text.contains("src/lib.rs:3:1: this `cfg` cannot be decided"),
            "{text}"
        );

        let err = load("src/lib.rs", files(&[("src/lib.rs", "fn (")])).unwrap_err();
        assert_eq!(err.stage, Stage::Parse);
        assert!(err.to_string().contains("src/lib.rs:1:"));
        let err = load("src/lib.rs", files(&[])).unwrap_err();
        assert!(
            err.to_string()
                .contains("crate root is not in the source set")
        );
    }
}
