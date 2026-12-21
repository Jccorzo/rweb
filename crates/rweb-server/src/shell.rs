//! The wasm shell's files: the small WebAssembly program that runs rweb pages in ordinary
//! browsers, and the scripts that load it.
//!
//! A server configured with [`ShellAssets`] (`ServerConfig::with_shell`) serves each file at
//! `/_rweb/shell/<hash>/<name>`, where `<hash>` is the BLAKE3 hash of the whole set (every
//! file's name and bytes, in name order). The URLs name the content, so the files are served
//! as immutable; and because one hash covers the set, the files load each other by relative
//! URLs (`./shell.js` from `boot.js`) and a page never mixes files of two builds. The HTML of
//! every page then loads [`ShellAssets::ENTRY`] as a module script; without a configured shell
//! it has no script at all, and the semantic HTML is the page either way.
//!
//! The set is read once, at startup, and never changes; a new build of the shell is a new
//! hash, served by a restarted server.

use std::fmt;
use std::path::Path;
use std::sync::Arc;

use rweb_protocol::http::SHELL_PATH_PREFIX;

/// What went wrong reading the shell's files.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ShellError {
    /// A file name that is not a plain `name.js` or `name.wasm`.
    BadName(String),
    /// Two files with one name.
    Duplicate(String),
    /// No [`ShellAssets::ENTRY`] among the files.
    NoEntry,
    /// The files are larger than [`ShellAssets::MAX_BYTES`] together.
    TooLarge {
        /// Their size.
        bytes: u64,
    },
    /// The directory or a file in it could not be read.
    Io(String),
}

impl fmt::Display for ShellError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::BadName(n) => write!(
                f,
                "`{n}` is not a shell file name (letters, digits, `_`, `-` and `.`, ending in `.js` or `.wasm`)"
            ),
            Self::Duplicate(n) => write!(f, "the shell has two files named `{n}`"),
            Self::NoEntry => write!(f, "the shell has no `{}`", ShellAssets::ENTRY),
            Self::TooLarge { bytes } => write!(
                f,
                "the shell's files are {bytes} bytes, more than {}",
                ShellAssets::MAX_BYTES
            ),
            Self::Io(m) => write!(f, "the shell's files cannot be read: {m}"),
        }
    }
}

impl std::error::Error for ShellError {}

/// One file of the shell.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ShellFile {
    name: String,
    bytes: Arc<[u8]>,
    etag: String,
    content_type: &'static str,
}

impl ShellFile {
    /// Its name (`boot.js`).
    pub fn name(&self) -> &str {
        &self.name
    }

    /// Its bytes.
    pub fn bytes(&self) -> &Arc<[u8]> {
        &self.bytes
    }

    /// Its entity tag: the BLAKE3 hash of its bytes, quoted.
    pub fn etag(&self) -> &str {
        &self.etag
    }

    /// Its `Content-Type`: `text/javascript; charset=utf-8` or `application/wasm`.
    pub fn content_type(&self) -> &'static str {
        self.content_type
    }

    /// Whether it is the WebAssembly module (which pages preload).
    pub fn is_wasm(&self) -> bool {
        self.content_type == MEDIA_WASM
    }
}

const MEDIA_JS: &str = "text/javascript; charset=utf-8";
const MEDIA_WASM: &str = "application/wasm";

/// The shell's files and the hash that names them. See the module documentation.
#[derive(Clone, PartialEq, Eq)]
pub struct ShellAssets {
    hash: String,
    /// By name.
    files: Vec<ShellFile>,
}

impl fmt::Debug for ShellAssets {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ShellAssets")
            .field("hash", &self.hash)
            .field(
                "files",
                &self
                    .files
                    .iter()
                    .map(|file| (&file.name, file.bytes.len()))
                    .collect::<Vec<_>>(),
            )
            .finish()
    }
}

impl ShellAssets {
    /// The module script every page loads.
    pub const ENTRY: &'static str = "boot.js";
    /// The worker script the entry starts (when the set has one): not preloaded, since no
    /// preload destination matches a worker in every browser.
    pub const WORKER: &'static str = "worker.js";
    /// The most bytes the files may have together.
    pub const MAX_BYTES: u64 = 64 << 20;
    /// The most characters a file name may have.
    pub const MAX_NAME: usize = 128;

    /// The shell made of `files` (name and bytes): every name a plain `*.js` or `*.wasm`, one
    /// of them [`ShellAssets::ENTRY`], at most [`ShellAssets::MAX_BYTES`] together.
    pub fn from_files(
        files: impl IntoIterator<Item = (String, Vec<u8>)>,
    ) -> Result<Self, ShellError> {
        let mut out: Vec<ShellFile> = Vec::new();
        let mut total: u64 = 0;
        for (name, bytes) in files {
            let content_type =
                content_type(&name).ok_or_else(|| ShellError::BadName(name.clone()))?;
            if out.iter().any(|f| f.name == name) {
                return Err(ShellError::Duplicate(name));
            }
            total = total.saturating_add(bytes.len() as u64);
            if total > Self::MAX_BYTES {
                return Err(ShellError::TooLarge { bytes: total });
            }
            out.push(ShellFile {
                etag: format!("\"{}\"", blake3::hash(&bytes).to_hex()),
                name,
                bytes: bytes.into(),
                content_type,
            });
        }
        if !out.iter().any(|f| f.name == Self::ENTRY) {
            return Err(ShellError::NoEntry);
        }
        out.sort_by(|a, b| a.name.cmp(&b.name));
        let mut hasher = blake3::Hasher::new();
        for f in &out {
            hasher.update(&(f.name.len() as u64).to_le_bytes());
            hasher.update(f.name.as_bytes());
            hasher.update(&(f.bytes.len() as u64).to_le_bytes());
            hasher.update(&f.bytes);
        }
        Ok(Self {
            hash: hasher.finalize().to_hex().to_string(),
            files: out,
        })
    }

    /// The shell in directory `dir`: its regular files named `*.js` or `*.wasm` (anything
    /// else there, such as TypeScript declarations or a `package.json`, is left out), read
    /// whole, with the rules of [`ShellAssets::from_files`].
    pub fn from_dir(dir: impl AsRef<Path>) -> Result<Self, ShellError> {
        let dir = dir.as_ref();
        let io = |e: std::io::Error| ShellError::Io(format!("{}: {e}", dir.display()));
        let mut files = Vec::new();
        let mut total: u64 = 0;
        for entry in std::fs::read_dir(dir).map_err(io)? {
            let entry = entry.map_err(io)?;
            let Some(name) = entry.file_name().to_str().map(str::to_owned) else {
                continue;
            };
            if !(name.ends_with(".js") || name.ends_with(".wasm")) || name.starts_with('.') {
                continue;
            }
            let meta = entry.metadata().map_err(io)?;
            if !meta.is_file() {
                continue;
            }
            total = total.saturating_add(meta.len());
            if total > Self::MAX_BYTES {
                return Err(ShellError::TooLarge { bytes: total });
            }
            let bytes = std::fs::read(entry.path()).map_err(io)?;
            files.push((name, bytes));
        }
        Self::from_files(files)
    }

    /// The hash of the set: 64 lowercase hex digits.
    pub fn hash(&self) -> &str {
        &self.hash
    }

    /// The files, by name.
    pub fn files(&self) -> &[ShellFile] {
        &self.files
    }

    /// The path of file `name` (`/_rweb/shell/<hash>/boot.js`).
    pub fn path(&self, name: &str) -> String {
        format!("{SHELL_PATH_PREFIX}{}/{name}", self.hash)
    }

    /// The file a request path names, if it names one of this set: the prefix, exactly this
    /// set's hash, `/`, and exactly one of its names. Any other hash (an older build), case,
    /// extra segment or encoding is `None`.
    pub fn lookup(&self, path: &str) -> Option<&ShellFile> {
        let rest = path.strip_prefix(SHELL_PATH_PREFIX)?;
        let (hash, name) = rest.split_once('/')?;
        if hash != self.hash {
            return None;
        }
        self.files.iter().find(|f| f.name == name)
    }
}

/// The `Content-Type` of a valid file name, `None` for an invalid one.
fn content_type(name: &str) -> Option<&'static str> {
    let ok = !name.is_empty()
        && name.len() <= ShellAssets::MAX_NAME
        && !name.starts_with('.')
        && !name.contains("..")
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.'));
    if !ok {
        return None;
    }
    let stem_ok = |ext: &str| name.len() > ext.len() && name.ends_with(ext);
    if stem_ok(".js") {
        Some(MEDIA_JS)
    } else if stem_ok(".wasm") {
        Some(MEDIA_WASM)
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn set(files: &[(&str, &[u8])]) -> Result<ShellAssets, ShellError> {
        ShellAssets::from_files(files.iter().map(|(n, b)| ((*n).to_owned(), b.to_vec())))
    }

    #[test]
    fn the_hash_names_the_whole_set() {
        let a = set(&[("boot.js", b"a"), ("shell.wasm", b"\0asm")]).unwrap();
        let same = set(&[("shell.wasm", b"\0asm"), ("boot.js", b"a")]).unwrap();
        assert_eq!(a.hash(), same.hash(), "order does not matter");
        assert_eq!(a.hash().len(), 64);
        assert!(
            a.hash()
                .bytes()
                .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
        );
        let changed = set(&[("boot.js", b"a"), ("shell.wasm", b"\0asn")]).unwrap();
        assert_ne!(a.hash(), changed.hash());
        // Moving bytes from one file to another changes the hash too.
        let moved = set(&[("boot.js", b"a\0"), ("shell.wasm", b"asm")]).unwrap();
        assert_ne!(a.hash(), moved.hash());
        let renamed = set(&[("boot.js", b"a"), ("shell2.wasm", b"\0asm")]).unwrap();
        assert_ne!(a.hash(), renamed.hash());
    }

    #[test]
    fn names_types_and_lookups() {
        let s = set(&[("boot.js", b"x"), ("rweb_wasm_shell_bg.wasm", b"y")]).unwrap();
        let boot = s.lookup(&s.path("boot.js")).unwrap();
        assert_eq!(boot.content_type(), "text/javascript; charset=utf-8");
        assert_eq!(boot.etag(), format!("\"{}\"", blake3::hash(b"x").to_hex()));
        assert!(!boot.is_wasm());
        let wasm = s.lookup(&s.path("rweb_wasm_shell_bg.wasm")).unwrap();
        assert_eq!(wasm.content_type(), "application/wasm");
        assert!(wasm.is_wasm());
        let base = format!("/_rweb/shell/{}", s.hash());
        for bad in [
            format!("{base}/other.js"),
            format!("{base}/boot.js/"),
            format!("{base}/./boot.js"),
            format!("{base}//boot.js"),
            format!("{base}/BOOT.js"),
            format!("{base}/boot.js?x"),
            format!("{base}/"),
            base.clone(),
            format!("/_rweb/shell/{}/boot.js", s.hash().to_uppercase()),
            format!("/_rweb/shell/{}/boot.js", "0".repeat(64)),
            "/_rweb/shell/".to_owned(),
            "/_rweb/shell/../sym/boot.js".to_owned(),
        ] {
            assert!(s.lookup(&bad).is_none(), "{bad}");
        }
    }

    #[test]
    fn bad_sets_are_refused() {
        assert_eq!(set(&[("shell.wasm", b"")]), Err(ShellError::NoEntry));
        for name in [
            "",
            ".js",
            ".hidden.js",
            "../boot.js",
            "a/b.js",
            "a\\b.js",
            "boot.mjs",
            "boot.js.map",
            "a b.js",
            "é.js",
            "x..js",
        ] {
            assert_eq!(
                set(&[("boot.js", b""), (name, b"")]),
                Err(ShellError::BadName(name.to_owned())),
                "{name:?}"
            );
        }
        let long = format!("{}.js", "a".repeat(ShellAssets::MAX_NAME));
        assert!(matches!(
            set(&[("boot.js", b""), (&long, b"")]),
            Err(ShellError::BadName(_))
        ));
        assert_eq!(
            set(&[("boot.js", b""), ("boot.js", b"")]),
            Err(ShellError::Duplicate("boot.js".into()))
        );
        let big = vec![0u8; (ShellAssets::MAX_BYTES / 2 + 1) as usize];
        assert!(matches!(
            ShellAssets::from_files([
                ("boot.js".to_owned(), big.clone()),
                ("a.wasm".to_owned(), big)
            ]),
            Err(ShellError::TooLarge { .. })
        ));
    }

    #[test]
    fn a_directory_gives_its_js_and_wasm_files() {
        let dir = std::env::temp_dir().join(format!(
            "rweb-shell-test-{}-{}",
            std::process::id(),
            blake3::hash(b"a_directory_gives_its_js_and_wasm_files").to_hex()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("sub.js")).unwrap();
        std::fs::write(dir.join("boot.js"), b"import './shell.js';").unwrap();
        std::fs::write(dir.join("shell.js"), b"export {}").unwrap();
        std::fs::write(dir.join("shell_bg.wasm"), b"\0asm").unwrap();
        std::fs::write(dir.join("shell.d.ts"), b"").unwrap();
        std::fs::write(dir.join(".DS_Store.js"), b"").unwrap();
        let s = ShellAssets::from_dir(&dir).unwrap();
        let names: Vec<&str> = s.files().iter().map(ShellFile::name).collect();
        assert_eq!(names, ["boot.js", "shell.js", "shell_bg.wasm"]);
        std::fs::remove_dir_all(&dir).unwrap();
        assert!(matches!(
            ShellAssets::from_dir(&dir),
            Err(ShellError::Io(_))
        ));
    }
}
