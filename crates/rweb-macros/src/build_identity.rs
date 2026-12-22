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
//!
//! Every `#[page]` of a crate needs the identity, so it is computed once per compiler process
//! ([`Identities`]): the crate's first expansion reads the files and emits the items that track
//! them, and the others reuse its result.

use std::collections::BTreeMap;
use std::collections::btree_map::Entry;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, PoisonError};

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

/// The identities computed in this process, by the crate's folder: a hash, or why there is
/// none. A folder is computed by the first expansion that asks for it, which is also the one
/// that tracks its files; the entry is then final.
///
/// Keeping it for the whole process is sound because the compiler runs every expansion of a
/// crate again each time it compiles the crate, in a new process: the first expansion of each
/// compile computes the identity and emits the tracking items, and within one compile the
/// source is one source (computing it once also keeps a file saved in the middle from giving
/// two pages of one crate different identities). A tool that keeps the macros loaded between
/// edits, as an editor's language server does, may see an old identity until it restarts;
/// nothing it produces is checked against a module.
struct Identities(Mutex<BTreeMap<PathBuf, Result<[u8; 32], String>>>);

/// What one expansion gets from [`Identities::get`].
#[derive(Debug, PartialEq, Eq)]
struct Answer {
    /// The identity, or why there is none.
    hash: Result<[u8; 32], String>,
    /// The files this expansion must make the compiler track: every covered file for the
    /// crate's first expansion, none for the others.
    track: Vec<String>,
}

impl Identities {
    const fn new() -> Self {
        Self(Mutex::new(BTreeMap::new()))
    }

    /// The identity of the crate in `dir`, computed with `compute` when this is the first time
    /// it is asked for.
    fn get(&self, dir: PathBuf, compute: impl FnOnce(&Path) -> Result<Identity, String>) -> Answer {
        // Held while computing, so two expansions at once cannot both be the first. An entry is
        // inserted whole or not at all, so a panic elsewhere leaves the map good.
        let mut known = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        match known.entry(dir) {
            Entry::Occupied(e) => Answer {
                hash: e.get().clone(),
                track: Vec::new(),
            },
            Entry::Vacant(e) => {
                let (hash, track) = match compute(e.key()) {
                    Ok(identity) => (Ok(identity.hash), identity.files),
                    Err(why) => (Err(why), Vec::new()),
                };
                e.insert(hash.clone());
                Answer { hash, track }
            }
        }
    }
}

/// The identity of the crate being compiled, as an expression of type
/// `Option<rweb::meta::BuildIdentity>`, and the items that make the compiler track the files
/// it covers (none when an earlier expansion of the crate emitted them). `None` when the
/// compiler was not started by cargo (no `CARGO_MANIFEST_DIR`): such a build has no identity,
/// and a server does not check its module.
pub(crate) fn tokens() -> syn::Result<(TokenStream, TokenStream)> {
    static IDENTITIES: Identities = Identities::new();
    let Some(dir) = std::env::var_os("CARGO_MANIFEST_DIR") else {
        return Ok((quote!(::core::option::Option::None), TokenStream::new()));
    };
    expansion(IDENTITIES.get(PathBuf::from(dir), compute))
}

/// What an expansion emits for `answer`: the identity and the tracking items.
fn expansion(answer: Answer) -> syn::Result<(TokenStream, TokenStream)> {
    let hash = answer
        .hash
        .map_err(|e| syn::Error::new(proc_macro2::Span::call_site(), e))?;
    let value = quote!(::core::option::Option::Some(
        ::rweb::meta::BuildIdentity::from_bytes([#(#hash),*])
    ));
    if answer.track.is_empty() {
        return Ok((value, TokenStream::new()));
    }
    let paths = answer.track.iter().map(|rel| format!("/{rel}"));
    let tracked = quote! {
        #[doc(hidden)]
        const _: () = {
            #(let _ = ::core::include_bytes!(::core::concat!(
                ::core::env!("CARGO_MANIFEST_DIR"),
                #paths
            ));)*
        };
    };
    Ok((value, tracked))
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
    fn the_first_expansion_of_a_crate_reads_and_tracks_its_files_and_the_others_reuse_it() {
        let (a, b) = (Scratch::app(), Scratch::app());
        b.write("src/lib.rs", b"pub mod orders; // another app\n");
        let identities = Identities::new();
        let computed = std::cell::Cell::new(0);
        let expand = |s: &Scratch| {
            let answer = identities.get(s.0.clone(), |dir| {
                computed.set(computed.get() + 1);
                compute(dir)
            });
            let (value, tracked) = expansion(answer).unwrap();
            (value.to_string(), tracked.to_string())
        };
        let (value, tracked) = expand(&a);
        assert!(value.contains("BuildIdentity :: from_bytes"), "{value}");
        for rel in ["/Cargo.toml", "/src/lib.rs", "/src/orders/mod.rs"] {
            assert!(tracked.contains(&format!("\"{rel}\"")), "{rel}: {tracked}");
        }
        assert_eq!(tracked.matches("include_bytes").count(), 3);
        // The path of the crate's folder is the compiler's to fill in.
        assert!(!tracked.contains(&*a.0.to_string_lossy()));
        // Another page of the same crate: the same value, nothing read, nothing tracked again.
        assert_eq!(expand(&a), (value.clone(), String::new()));
        assert_eq!(computed.get(), 1);
        // Another crate in the same process has its own value and tracks its own files.
        let (other, tracked) = expand(&b);
        assert_ne!(other, value);
        assert_eq!(tracked.matches("include_bytes").count(), 3);
        assert_eq!(computed.get(), 2);
        assert_eq!(expand(&a).0, value);
        assert_eq!(expand(&b), (other, String::new()));
        assert_eq!(computed.get(), 2);
    }

    #[test]
    fn a_crate_without_an_identity_says_why_in_every_expansion() {
        let missing = Scratch::new();
        let identities = Identities::new();
        let first = identities.get(missing.0.clone(), compute);
        assert!(first.hash.as_ref().unwrap_err().contains("Cargo.toml"));
        let again = identities.get(missing.0.clone(), |_| unreachable!("computed twice"));
        assert_eq!(again, first);
        let error = expansion(again).unwrap_err().to_string();
        assert!(error.contains("Cargo.toml"), "{error}");
    }

    #[test]
    fn pages_expanded_in_one_process_track_the_crate_once() {
        // The macro's own path: this crate's source, as `cargo test` runs it. Other tests of
        // this process may have expanded the first page.
        let tracking = (0..2)
            .map(|_| tokens().unwrap())
            .filter(|(_, tracked)| !tracked.is_empty())
            .count();
        assert!(tracking <= 1, "{tracking}");
        assert_eq!(
            tokens().unwrap().0.to_string(),
            tokens().unwrap().0.to_string()
        );
    }
}
