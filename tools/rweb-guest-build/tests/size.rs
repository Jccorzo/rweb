//! A guest module holds no more than its pages reach: what every module comes to hold is
//! downloaded and compiled before the first page of an app takes input.

mod guests;

use guests::{assert_all, workspace};

/// Each guest crate, and the most bytes its module may have: a little more than it has, so what a
/// module comes to hold again does not go unnoticed. Pages that are added take their place: raise
/// the bound of their guest by it. When the other guests are past theirs too, it is no page: look
/// for what every module holds since.
const GUESTS: [(&str, usize); 3] = [
    ("rweb-example-orders-guest", 248 * 1024),
    ("rweb-example-orders-fulfillment-guest", 265 * 1024),
    ("rweb-fixture-guest", 292 * 1024),
];

/// Words a guest never says: it gives up with a number (`docs/GUEST.md`, section 1), and only who
/// runs it shows what was wrong.
const NEVER_SAID: [&str; 2] = [
    "is where its element may not be",
    "the output holds two batches",
];

#[test]
fn a_guest_module_of_the_workspace_holds_little_besides_its_pages() {
    let root = workspace();
    let source =
        |file: &str| std::fs::read_to_string(root.join("crates/rweb-view/src").join(file)).unwrap();
    let says = source("error.rs") + &source("guest.rs");
    for text in NEVER_SAID {
        assert!(says.contains(text), "`{text}` is no error's");
    }
    assert_all(&root, GUESTS.map(|(package, _)| package));

    // All of them, whichever is too large: which are says where to look.
    let mut wrong = Vec::new();
    for (package, most) in GUESTS {
        let built = rweb_guest_build::build(package, &root).unwrap_or_else(|e| panic!("{e}"));
        let bytes = built.bytes.len();
        if bytes > most {
            wrong.push(format!("{package}: {bytes} bytes, more than {most}"));
        }
        for text in NEVER_SAID {
            let mut held = built.bytes.windows(text.len());
            if held.any(|w| w == text.as_bytes()) {
                wrong.push(format!("{package} holds `{text}`, which no guest says"));
            }
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}
