//! No guest module the workspace builds holds text only its server build has: every crate
//! that declares guest pages (`rweb::guest_pages!`) is found, built once, and its bytes are
//! scanned for its server-only text. A new guest crate fails this test until its server-only
//! text is listed here.

mod guests;

use std::path::{Path, PathBuf};

use guests::{assert_all, members, package_name, workspace};

/// The text only the orders example's server build has: the receipt key, the database's address
/// and password, the server-only functions that use them, and what its store refuses a change of
/// an order with. The receipt is what cancelling an order reaches; the refusal is reached from
/// there too, and from saving an order's delivery, so each of its two modules calls a function
/// whose body has text of the list.
const ORDERS: &[&str] = &[
    "rk_live_7Hq2M9vXc4",
    "pw_9f3Kq1z",
    "db.internal",
    "receipt_signature",
    "record_receipt",
    " is not open",
];

/// Each guest crate, and the text only its server build has (constants and server-only
/// functions reached from server function bodies).
const COVERED: &[(&str, &[&str])] = &[
    ("rweb-example-orders-guest", ORDERS),
    ("rweb-example-orders-fulfillment-guest", ORDERS),
    ("rweb-fixture-guest", &["fixture-server-only-W4n8"]),
];

#[test]
fn no_guest_module_of_the_workspace_holds_server_only_text() {
    let root = workspace();
    assert_all(&root, COVERED.iter().map(|(package, _)| *package));

    // One after the other, never at once.
    for (package, server_only) in COVERED {
        let built = rweb_guest_build::build(package, &root).unwrap_or_else(|e| panic!("{e}"));
        assert!(!built.bytes.is_empty(), "{package}");
        for text in *server_only {
            assert!(
                !built
                    .bytes
                    .windows(text.len())
                    .any(|w| w == text.as_bytes()),
                "{package}'s guest module holds `{text}`, which only its server build has"
            );
        }
    }
}

#[test]
fn the_server_only_text_is_in_the_server_build() {
    // A scan for text the source does not hold would pass whatever the module held.
    let root = workspace();
    for (package, server_only) in COVERED {
        let dir = members(&root)
            .into_iter()
            .find(|d| package_name(d) == *package)
            .unwrap();
        // A guest crate's server-only text is in the crate whose pages it declares, or its own.
        let sources: String = [dir.clone(), root.join("examples/orders")]
            .iter()
            .flat_map(|d| rust_files(&d.join("src")))
            .map(|p| std::fs::read_to_string(p).unwrap())
            .collect();
        for text in *server_only {
            assert!(
                sources.contains(text),
                "{package}: `{text}` is in no source"
            );
        }
    }
}

fn rust_files(dir: &Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    for e in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let path = e.path();
        if path.is_dir() {
            out.extend(rust_files(&path));
        } else if path.extension().is_some_and(|x| x == "rs") {
            out.push(path);
        }
    }
    out
}
