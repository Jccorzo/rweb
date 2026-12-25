//! What the tests over every guest module of the workspace share: which crates have one. A test
//! has a list of them, with what it knows of each, and a guest crate that is not in it fails it.

use std::path::{Path, PathBuf};

/// The workspace's folder.
pub fn workspace() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

/// Fails unless `listed` are the crates of the workspace at `root` that declare guest pages, all of
/// them and no other.
pub fn assert_all<'a>(root: &Path, listed: impl IntoIterator<Item = &'a str>) {
    let mut found: Vec<String> = members(root)
        .into_iter()
        .filter(|dir| declares_guest_pages(&dir.join("src")))
        .map(|dir| package_name(&dir))
        .collect();
    found.sort();
    let mut listed: Vec<&str> = listed.into_iter().collect();
    listed.sort_unstable();
    assert_eq!(
        found, listed,
        "every guest crate of the workspace, and only those, is in the test's list"
    );
}

/// The workspace's members, as its manifest lists them (one quoted path per line).
pub fn members(root: &Path) -> Vec<PathBuf> {
    let manifest = std::fs::read_to_string(root.join("Cargo.toml")).unwrap();
    let start = manifest.find("members = [").expect("a members list");
    let list = &manifest[start..];
    let list = &list[..list.find(']').unwrap()];
    list.lines()
        .filter_map(|l| {
            let l = l.trim();
            l.strip_prefix('"')?
                .strip_suffix("\",")
                .or_else(|| l.strip_prefix('"')?.strip_suffix('"'))
                .map(|p| root.join(p))
        })
        .collect()
}

/// Whether any Rust file under `dir` declares guest pages (a line that calls the macro, not a
/// comment that shows it).
fn declares_guest_pages(dir: &Path) -> bool {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return false;
    };
    entries.flatten().any(|e| {
        let path = e.path();
        if path.is_dir() {
            declares_guest_pages(&path)
        } else {
            path.extension().is_some_and(|x| x == "rs")
                && std::fs::read_to_string(&path).is_ok_and(|s| {
                    s.lines()
                        .any(|l| l.trim_start().starts_with("rweb::guest_pages!("))
                })
        }
    })
}

/// The package name in `dir`'s manifest.
pub fn package_name(dir: &Path) -> String {
    let manifest = std::fs::read_to_string(dir.join("Cargo.toml")).unwrap();
    manifest
        .lines()
        .find_map(|l| {
            l.trim()
                .strip_prefix("name = \"")
                .and_then(|n| n.strip_suffix('"'))
        })
        .expect("a package name")
        .to_owned()
}
