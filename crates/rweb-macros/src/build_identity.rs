//! The identity of an app build (`rweb::meta::BuildIdentity`): a hash of the source of the
//! crate being compiled, computed while `#[page]` expands, so the server build and the guest
//! build of one crate get the same value without a build script.
//!
//! What it covers is written once, in the documentation of `rweb::meta::BuildIdentity`: the
//! crate's `Cargo.toml` and every file under its `src/` folder whose name does not start with
//! `.`, each by its path relative to the crate's folder (`/` between folders) and its bytes (a
//! UTF-8 file's `\r\n` read as `\n`), in the order of their paths.
//!
//! The expansion also makes the compiler track each of those files (`include_bytes!` in a
//! constant nothing uses), so a change to any of them compiles the crate again, and so computes
//! the identity again, in every build of it: a file the compiler would not otherwise read (one
//! no module names) cannot leave one build with an older identity than the other.

use std::path::{Path, PathBuf};

use proc_macro2::TokenStream;
use quote::quote;

/// The key-derivation context of the hash.
const CONTEXT: &str = "rweb app build identity v1";

/// The most files the identity covers.
pub(crate) const MAX_FILES: usize = 4096;

/// The most bytes, all files together, the identity covers.
pub(crate) const MAX_BYTES: u64 = 64 * 1024 * 1024;

/// The deepest folder under `src/` the identity looks into.
pub(crate) const MAX_DEPTH: usize = 32;

/// A crate's build identity and the files it covers.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Identity {
    /// The hash.
    pub(crate) hash: [u8; 32],
    /// The files, relative to the crate's folder, in the order they were hashed.
    pub(crate) files: Vec<String>,
}

/// The identity of the crate whose folder (the one holding its `Cargo.toml`) is `dir`. An
/// error says why it cannot be computed (a file that cannot be read, or a source over the
/// limits), in a sentence.
pub(crate) fn compute(dir: &Path) -> Result<Identity, String> {
    let mut files = vec![(String::from("Cargo.toml"), dir.join("Cargo.toml"))];
    let src = dir.join("src");
    if src.is_dir() {
        walk(&src, "src", 0, &mut files)?;
    }
    files.sort_by(|a, b| a.0.cmp(&b.0));
    let mut hasher = blake3::Hasher::new_derive_key(CONTEXT);
    let mut total: u64 = 0;
    for (rel, path) in &files {
        let unreadable = |e| format!("`{rel}` cannot be read for the build identity: {e}");
        // The size is checked before anything of the file is read.
        total = total.saturating_add(std::fs::metadata(path).map_err(unreadable)?.len());
        if total > MAX_BYTES {
            return Err(format!(
                "the crate's source is larger than the {MAX_BYTES} bytes the build identity covers"
            ));
        }
        let bytes = std::fs::read(path).map_err(unreadable)?;
        let bytes = normalized(bytes);
        hasher.update(&(rel.len() as u64).to_le_bytes());
        hasher.update(rel.as_bytes());
        hasher.update(&(bytes.len() as u64).to_le_bytes());
        hasher.update(&bytes);
    }
    Ok(Identity {
        hash: *hasher.finalize().as_bytes(),
        files: files.into_iter().map(|(rel, _)| rel).collect(),
    })
}

/// Adds every file under `dir` (whose path relative to the crate is `rel`) to `files`, skipping
/// names that start with `.`.
fn walk(
    dir: &Path,
    rel: &str,
    depth: usize,
    files: &mut Vec<(String, PathBuf)>,
) -> Result<(), String> {
    if depth > MAX_DEPTH {
        return Err(format!(
            "`{rel}` is more than {MAX_DEPTH} folders deep, past what the build identity covers"
        ));
    }
    let entries = std::fs::read_dir(dir)
        .map_err(|e| format!("`{rel}` cannot be listed for the build identity: {e}"))?;
    for entry in entries {
        let entry =
            entry.map_err(|e| format!("`{rel}` cannot be listed for the build identity: {e}"))?;
        // The path is written into the expansion (to track the file), so it must be UTF-8.
        let name = entry.file_name().into_string().map_err(|name| {
            format!(
                "`{rel}/{}` has a name that is not UTF-8, which the build identity cannot cover",
                name.to_string_lossy()
            )
        })?;
        if name.starts_with('.') {
            continue;
        }
        let path = entry.path();
        let child = format!("{rel}/{name}");
        // Followed through links, as the compiler reads a module through one.
        let meta = std::fs::metadata(&path)
            .map_err(|e| format!("`{child}` cannot be read for the build identity: {e}"))?;
        if meta.is_dir() {
            walk(&path, &child, depth + 1, files)?;
        } else if meta.is_file() {
            if files.len() >= MAX_FILES {
                return Err(format!(
                    "the crate has more than {MAX_FILES} source files, past what the build identity covers"
                ));
            }
            files.push((child, path));
        }
    }
    Ok(())
}

/// `bytes` with each `\r\n` read as `\n` when they are UTF-8 (a text file, whose line endings a
/// checkout may have changed); other bytes as they are.
fn normalized(bytes: Vec<u8>) -> Vec<u8> {
    match String::from_utf8(bytes) {
        Ok(text) if text.contains("\r\n") => text.replace("\r\n", "\n").into_bytes(),
        Ok(text) => text.into_bytes(),
        Err(e) => e.into_bytes(),
    }
}

/// The identity of the crate being compiled, as an expression of type
/// `Option<rweb::meta::BuildIdentity>`, and the items that make the compiler track the files
/// it covers. `None` (and no items) when the compiler was not started by cargo (no
/// `CARGO_MANIFEST_DIR`): such a build has no identity, and a server does not check its
/// module.
pub(crate) fn tokens() -> syn::Result<(TokenStream, TokenStream)> {
    let Some(dir) = std::env::var_os("CARGO_MANIFEST_DIR") else {
        return Ok((quote!(::core::option::Option::None), TokenStream::new()));
    };
    let identity =
        compute(Path::new(&dir)).map_err(|e| syn::Error::new(proc_macro2::Span::call_site(), e))?;
    let hash = identity.hash;
    let paths = identity.files.iter().map(|rel| format!("/{rel}"));
    let tracked = quote! {
        #[doc(hidden)]
        const _: () = {
            #(let _ = ::core::include_bytes!(::core::concat!(
                ::core::env!("CARGO_MANIFEST_DIR"),
                #paths
            ));)*
        };
    };
    Ok((
        quote!(::core::option::Option::Some(
            ::rweb::meta::BuildIdentity::from_bytes([#(#hash),*])
        )),
        tracked,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU32, Ordering};

    /// A fresh folder under the system's temporary folder, removed when dropped.
    struct Scratch(PathBuf);

    impl Scratch {
        fn new() -> Self {
            static N: AtomicU32 = AtomicU32::new(0);
            let dir = std::env::temp_dir().join(format!(
                "rweb-build-identity-{}-{}",
                std::process::id(),
                N.fetch_add(1, Ordering::Relaxed)
            ));
            std::fs::create_dir_all(&dir).unwrap();
            Self(dir)
        }

        fn write(&self, rel: &str, bytes: &[u8]) {
            let path = self.0.join(rel);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, bytes).unwrap();
        }

        /// An app crate: a manifest, a library and one module in a folder.
        fn app() -> Self {
            let s = Self::new();
            s.write("Cargo.toml", b"[package]\nname = \"app\"\n");
            s.write("src/lib.rs", b"pub mod orders;\n");
            s.write("src/orders/mod.rs", b"pub fn page() {}\n");
            s
        }
    }

    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn id(s: &Scratch) -> Identity {
        compute(&s.0).unwrap()
    }

    #[test]
    fn the_same_source_in_another_folder_has_the_same_identity() {
        let (a, b) = (Scratch::app(), Scratch::app());
        assert_ne!(a.0, b.0);
        assert_eq!(id(&a), id(&b));
        assert_eq!(
            id(&a).files,
            ["Cargo.toml", "src/lib.rs", "src/orders/mod.rs"]
        );
    }

    #[test]
    fn a_change_to_any_covered_file_changes_the_identity() {
        let a = Scratch::app();
        let before = id(&a).hash;
        for (rel, bytes) in [
            // The same length: only the text differs.
            ("src/orders/mod.rs", &b"pub fn cage() {}\n"[..]),
            ("src/lib.rs", b"pub mod orders; \n"),
            ("Cargo.toml", b"[package]\nname = \"app2\"\n"),
            ("src/new.txt", b"a file no module names"),
        ] {
            let b = Scratch::app();
            b.write(rel, bytes);
            assert_ne!(id(&b).hash, before, "{rel}");
        }
        // A file moved to another path is another source.
        let moved = Scratch::app();
        std::fs::rename(moved.0.join("src/orders"), moved.0.join("src/order")).unwrap();
        assert_ne!(id(&moved).hash, before);
    }

    #[test]
    fn line_endings_hidden_files_and_files_outside_src_do_not_count() {
        let a = Scratch::app();
        let b = Scratch::app();
        b.write("src/lib.rs", b"pub mod orders;\r\n");
        b.write("src/.lib.rs.swp", b"an editor's");
        b.write(".git/HEAD", b"ref");
        b.write("target/debug/app", b"a build");
        b.write("tests/e2e.rs", b"#[test] fn t() {}");
        assert_eq!(id(&a), id(&b));
        // Bytes that are not UTF-8 are taken as they are.
        let c = Scratch::app();
        c.write("src/a.bin", b"\xff\r\n");
        let d = Scratch::app();
        d.write("src/a.bin", b"\xff\n");
        assert_ne!(id(&c).hash, id(&d).hash);
    }

    #[test]
    fn paths_and_contents_cannot_run_into_each_other() {
        let a = Scratch::app();
        a.write("src/ab", b"c");
        let b = Scratch::app();
        b.write("src/a", b"bc");
        assert_ne!(id(&a).hash, id(&b).hash);
    }

    #[test]
    fn a_source_past_the_limits_is_refused() {
        let a = Scratch::app();
        let mut deep = String::from("src");
        for _ in 0..=MAX_DEPTH {
            deep.push_str("/d");
        }
        a.write(&format!("{deep}/x.rs"), b"");
        assert!(compute(&a.0).unwrap_err().contains("folders deep"));
        let b = Scratch::app();
        for i in 0..MAX_FILES {
            b.write(&format!("src/m/{i}.rs"), b"");
        }
        assert!(compute(&b.0).unwrap_err().contains("source files"));
        let c = Scratch::app();
        let big = std::fs::File::create(c.0.join("src/big.bin")).unwrap();
        big.set_len(MAX_BYTES).unwrap();
        assert!(compute(&c.0).unwrap_err().contains("is larger than"));
        let missing = Scratch::new();
        assert!(compute(&missing.0).unwrap_err().contains("Cargo.toml"));
    }

    #[test]
    fn the_expansion_tracks_every_covered_file() {
        let (value, tracked) = tokens().unwrap();
        let value = value.to_string();
        assert!(value.contains("BuildIdentity :: from_bytes"), "{value}");
        let tracked = tracked.to_string();
        // This crate's own source, as `cargo test` runs it.
        for rel in ["/Cargo.toml", "/src/lib.rs", "/src/build_identity.rs"] {
            assert!(tracked.contains(&format!("\"{rel}\"")), "{rel}: {tracked}");
        }
        assert!(!tracked.contains(env!("CARGO_MANIFEST_DIR")));
    }
}
