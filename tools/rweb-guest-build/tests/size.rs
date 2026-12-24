//! A guest module holds no more than its pages reach: what every module comes to hold is
//! downloaded and compiled before the first page of an app takes input.

use std::path::{Path, PathBuf};

/// The guest crates of the workspace.
const GUESTS: [&str; 3] = [
    "rweb-example-orders-guest",
    "rweb-example-orders-fulfillment-guest",
    "rweb-fixture-guest",
];

/// The most bytes one of these modules may have. They are well below it, so another compiler or a
/// few pages more do not matter. What takes one past it is most likely something that every module
/// holds since: look for that before this is raised.
const MOST: usize = 320 * 1024;

/// Words a guest never says: it gives up with a number (`docs/GUEST.md`, section 1), and only who
/// runs it shows what was wrong.
const NEVER_SAID: [&str; 2] = [
    "is where its element may not be",
    "the output holds two batches",
];

fn workspace() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

#[test]
fn a_guest_module_of_the_workspace_holds_little_besides_its_pages() {
    let root = workspace();
    let source = |file: &str| {
        std::fs::read_to_string(root.join("crates/rweb-view/src").join(file)).unwrap()
    };
    let says = source("error.rs") + &source("guest.rs");
    for text in NEVER_SAID {
        assert!(says.contains(text), "`{text}` is no error's");
    }
    for package in GUESTS {
        let built = rweb_guest_build::build(package, &root).unwrap_or_else(|e| panic!("{e}"));
        let bytes = built.bytes.len();
        assert!(bytes <= MOST, "{package}: {bytes} bytes, more than {MOST}");
        for text in NEVER_SAID {
            let mut held = built.bytes.windows(text.len());
            assert!(
                !held.any(|w| w == text.as_bytes()),
                "{package} holds `{text}`, which no guest says"
            );
        }
    }
}
