//! The conformance vectors in `vectors/`: batches as bytes, the text of each record, and the
//! canonical dump of the tree after each step (or the error that refuses it, with the tree
//! unchanged). Every encoder and reader of the format, in any language, must reproduce them.
//!
//! The vectors are generated from the sources below. After a change to them (or a deliberate
//! change of the format):
//!
//! ```text
//! RWEB_VIEW_BLESS=1 cargo test -p rweb-view --test vectors
//! ```

use std::fmt::Write as _;
use std::ops::Range;
use std::path::PathBuf;

use rweb_view::url::Url;
use rweb_view::{
    BatchKind, ControlValue, Desc, DescContent, Element, Event, Field, Limits, NodeId, NodeKind,
    Op, Producer, Props, RowRange, Tree, decode, decode_events, encode, encode_events, parse_ops,
    template,
};
use serde_json::Value as Json;

// ---- the sources ----------------------------------------------------------------------------

enum Input {
    /// Operations in the text form, one per line.
    Ops(&'static str),
    /// Raw bytes in hex, for input no operation can express.
    Bytes(&'static str),
    /// What a producer sends for a page, to a reader that knows templates.
    Produced(Vec<Op>),
}

struct Step {
    name: &'static str,
    snapshot: bool,
    input: Input,
    /// Whether the bytes are the tree's one encoding (a snapshot in canonical order).
    canonical: bool,
}

struct Source {
    file: &'static str,
    about: &'static str,
    steps: Vec<Step>,
}

const BASE: &str = r#"
create 1 box
set 1 key="list" flow=column gap=4px
root 1
create 2 text
text 2 "first"
insert 1 0 2
create 3 box
set 3 key="row" flow=row
insert 1 1 3
create 4 text
text 4 "second"
insert 3 0 4
"#;

fn base() -> Step {
    Step {
        name: "a small tree",
        snapshot: true,
        input: Input::Ops(BASE),
        canonical: true,
    }
}

fn patch(name: &'static str, ops: &'static str) -> Step {
    Step {
        name,
        snapshot: false,
        input: Input::Ops(ops),
        canonical: false,
    }
}

fn raw(name: &'static str, hex: &'static str) -> Step {
    Step {
        name,
        snapshot: false,
        input: Input::Bytes(hex),
        canonical: false,
    }
}

/// A patch of these operations that is refused, given as its bytes: too many or too long to be read
/// as text.
fn long(name: &'static str, ops: &str) -> Step {
    let ops = parse_ops(ops).unwrap_or_else(|e| panic!("{name}: {e}"));
    raw(name, hex(&encode(&ops)).leak())
}

/// A template of a box with `texts` texts in it, its bounds aside.
fn of_texts(id: u32, texts: usize) -> String {
    let text = " 1:text \"a\" bold=true".repeat(texts);
    format!("template {id} 0 0:box bold=true{text}")
}

/// A template whose 64 nodes are 255 operations, and so many uses of it, each taken away again
/// with one more, that the last of them passes the bound on operations.
fn more_operations_than_a_batch_may_have() -> String {
    let uses = (0..513).map(|i| {
        let first = 100 + i * 64;
        format!("\nuse_template 3 {first} 1 0\nremove {first}")
    });
    of_texts(3, 63) + &uses.collect::<String>()
}

/// A template with one hole in 2,400 properties, which no level has and any reader skips, and a use
/// that fills it with 7,100 bytes: 17 MB.
fn more_bytes_than_a_batch_may_have() -> String {
    let places = (0..2400).map(|i| format!(" ?{}=$1", 1001 + 2 * i));
    let value = "x".repeat(7100);
    let places: String = places.collect();
    format!("template 3 1 0:box{places}\nuse_template 3 100 1 0 \"{value}\"")
}

/// Templates of one empty box, with the ids from 3 on.
fn templates(count: u32) -> String {
    let all = (3..3 + count).map(|id| format!("template {id} 0 0:box\n"));
    all.collect()
}

fn sources() -> Vec<Source> {
    vec![
        Source {
            file: "01-every-value.json",
            about: "A snapshot with both elements, every property, every value type and every enumerated value, in the canonical order.",
            steps: vec![Step {
                name: "every value",
                snapshot: true,
                canonical: true,
                input: Input::Ops(
                    r#"
create 1 box
set 1 key="app" label="Orders" role=alert flow=column padding_top=8px padding_right=16px padding_bottom=8px padding_left=16px gap=4px full_width=true full_height=true background=#ffffffff
root 1
create 2 box
set 2 key="go" role=button clickable=true flow=row grow=true align=center justify=between text_size=14px bold=true border_width=1px corner_radius=6px cursor=pointer text_color=#333333ff border_color=#aabbccff
insert 1 0 2
create 3 text
text 3 "Go \"now\"\n\u{1b} é 😀"
insert 2 0 3
create 4 box
set 4 clickable=false flow=block padding_top=0.5px justify=center bold=false background=#11223344
insert 1 1 4
create 5 text
insert 4 0 5
create 300 text
set 300 label="a long id"
text 300 "three hundred"
insert 1 2 300
"#,
                ),
            }],
        },
        Source {
            file: "02-patches.json",
            about: "Every operation in patches on one tree: properties set and cleared, text, a new subtree, moves within and across parents, a removed subtree, a new root over the old one, an empty patch, and a whole tree replaced.",
            steps: vec![
                base(),
                patch(
                    "set and clear properties",
                    "set 1 label=\"items\" gap=8px\nclear 1 flow",
                ),
                patch("set text", "text 4 \"changed\""),
                patch(
                    "insert a new subtree",
                    "create 5 box\nset 5 key=\"new\" bold=true\ninsert 1 2 5\ncreate 6 text\ntext 6 \"third\"\ninsert 5 0 6",
                ),
                patch("move within a parent", "insert 1 0 5"),
                patch("move across parents", "insert 3 1 2"),
                patch("remove a subtree", "remove 3"),
                patch(
                    "a new root over the old one",
                    "create 7 box\nset 7 key=\"frame\" padding_top=8px\nroot 7\ninsert 7 0 1",
                ),
                patch("an empty patch", ""),
                patch(
                    "replace the whole tree",
                    "remove 7\ncreate 8 text\ntext 8 \"gone\"\nroot 8",
                ),
                patch("remove the root", "remove 8"),
            ],
        },
        Source {
            file: "03-unknowns.json",
            about: "What a reader does with what it does not know: a skippable record, skippable properties, values from a later vocabulary (the property is cleared), and unknown elements with and without a fallback.",
            steps: vec![
                base(),
                patch(
                    "a skippable unknown record is ignored",
                    "?33 x\"0102\"\nset 1 bold=true",
                ),
                patch(
                    "a skippable unknown property is ignored",
                    "set 1 gap=8px ?1001=x\"00ff\"",
                ),
                patch("clearing a skippable unknown property", "clear 1 gap ?1001"),
                patch(
                    "an enumerated value from a later vocabulary clears the property",
                    "set 3 flow=x\"07\"",
                ),
                patch(
                    "a length in an unknown unit clears the property",
                    "set 1 gap=4px\nset 1 gap=x\"0900000041\"",
                ),
                patch(
                    "an unknown element with a box fallback holds children",
                    "create 9 ?1040 fallback=box\ninsert 1 2 9\ncreate 10 text\ntext 10 \"inside\"\ninsert 9 0 10",
                ),
                patch(
                    "an unknown element with a text fallback holds text",
                    "create 11 ?1042 fallback=text\ntext 11 \"as text\"\ninsert 1 3 11",
                ),
                patch(
                    "an unknown element without a fallback holds children",
                    "create 12 ?44\ninsert 1 4 12\ncreate 13 text\ntext 13 \"child\"\ninsert 12 0 13",
                ),
                patch(
                    "a known element ignores its fallback",
                    "create 14 text fallback=box\ninsert 3 1 14",
                ),
            ],
        },
        Source {
            file: "04-refused.json",
            about: "Batches a reader refuses, each with the byte offset and the error code; the tree stays as it was. The last step shows the tree still takes patches.",
            steps: vec![
                base(),
                raw("a record tag that may not be skipped", "2000"),
                raw("a property tag that may not be skipped", "040401300100"),
                raw("an integer in a longer form than it needs", "0c028300"),
                raw("an integer past 32 bits", "0c05ffffffff7f"),
                raw("a length past the end", "0c0903"),
                raw("bytes that end inside a record", "0c"),
                raw("bytes left over in a fixed payload", "0c020300"),
                raw("text that is not UTF-8", "08020280"),
                raw("a bool that is not 0 or 1", "040401150102"),
                raw("a negative zero length", "04080113050000000080"),
                raw("cleared tags out of ascending order", "0603011309"),
                patch(
                    "properties out of ascending order",
                    "set 1 gap=8px flow=row",
                ),
                raw("a zero id", "0c0100"),
                raw("a zero element tag", "0203090000"),
                patch("a create of an existing id", "create 1 box"),
                patch(
                    "an id used twice in one batch",
                    "remove 4\ncreate 4 text\ninsert 3 0 4",
                ),
                patch("a node that does not exist", "remove 99"),
                patch("text on a box", "text 1 \"x\""),
                patch("a child under a text node", "insert 2 0 4"),
                patch(
                    "a node under its own descendant",
                    "create 9 box\ninsert 3 0 9\ninsert 9 0 3",
                ),
                patch("the root as a child", "insert 3 0 1"),
                patch("a root that has a parent", "root 3"),
                patch("an index past the children", "create 9 text\ninsert 1 3 9"),
                patch("a node left outside the tree", "create 9 box"),
                patch(
                    "a refusal after valid changes undoes them all",
                    "set 1 bold=true\ntext 2 \"changed\"\nremove 3\ncreate 9 box",
                ),
                patch("the tree still takes patches", "text 2 \"still here\""),
            ],
        },
        Source {
            file: "07-controls.json",
            about: "A form with every control and every control property, each created with the fallback its element declares, in the canonical order; then the structures a reader refuses: an option outside a list, a list holding something else, a form inside a form, a control inside a button, and two controls of one form with one name. The last step shows the tree still takes patches.",
            steps: vec![
                Step {
                    name: "a form with every control",
                    snapshot: true,
                    canonical: true,
                    input: Input::Ops(CONTROLS),
                },
                patch(
                    "an option outside a list",
                    "create 20 option fallback=text\ninsert 1 0 20",
                ),
                patch("a list holding a box", "create 20 box\ninsert 9 0 20"),
                patch(
                    "a form inside a form",
                    "create 20 form fallback=box\ninsert 1 0 20",
                ),
                patch(
                    "a control inside a button",
                    "create 20 checkbox fallback=box\ninsert 2 0 20",
                ),
                patch(
                    "two controls of one form with one name",
                    "set 4 name=\"name\"",
                ),
                patch(
                    "the tree still takes patches",
                    "set 3 edits=0\ntext 3 \"Ada L.\"\nset 2 pending=true",
                ),
            ],
        },
        Source {
            file: "10-text-and-links.json",
            about: "Every element and property of text, links and images, each element created with the fallback it declares, in the canonical order; then what a reader refuses: a run outside a paragraph, a box inside one, a link inside a link, a link inside a button, a heading's level out of range, an image without its height, a link that loses its URL, a URL with a scheme no page may use, one that hides it behind a tab, and one that names another host without a scheme. The last step shows the tree still takes patches.",
            steps: vec![
                Step {
                    name: "a page of text, links and an image",
                    snapshot: true,
                    canonical: true,
                    input: Input::Ops(TEXT),
                },
                patch(
                    "a run outside a paragraph",
                    "create 20 strong fallback=text\ninsert 1 0 20",
                ),
                patch("a box inside a paragraph", "create 20 box\ninsert 4 0 20"),
                patch("a link inside a link", "insert 11 0 4"),
                patch(
                    "a link inside a button",
                    "create 20 button fallback=box\ninsert 1 0 20\ninsert 20 0 11",
                ),
                patch("a heading of level seven", "set 2 heading_level=7"),
                patch(
                    "an image without its height",
                    "create 20 image fallback=text\nset 20 src=\"/a.png\" image_width=4\ninsert 1 0 20",
                ),
                patch("a link that loses its URL", "clear 9 href"),
                Step {
                    name: "a URL with a scheme no page may use",
                    snapshot: false,
                    canonical: false,
                    // set 9 href="javascript:x"
                    input: Input::Bytes("040f09470c6a6176617363726970743a78"),
                },
                Step {
                    name: "a scheme behind a tab",
                    snapshot: false,
                    canonical: false,
                    // set 9 href="java\tscript:x"
                    input: Input::Bytes("041009470d6a617661097363726970743a78"),
                },
                Step {
                    name: "another host without a scheme",
                    snapshot: false,
                    canonical: false,
                    // set 10 src="//other.test/a.png"
                    input: Input::Bytes("04150a4b122f2f6f746865722e746573742f612e706e67"),
                },
                patch(
                    "the tree still takes patches",
                    "set 2 heading_level=3\nset 9 href=\"?page=2#list\"\ntext 6 \"unpaid\"\ninsert 4 0 9",
                ),
            ],
        },
        Source {
            file: "11-scroll-and-lists.json",
            about: "A scroll container of each axis and a list that holds two of its hundred rows, each element created with the fallback it declares, in the canonical order; then rows that come and go as the user scrolls; then what a reader refuses: a row at the list's total, two rows with one index, rows out of order, a list that does not say it holds only some of its rows, a box in a list, a row outside one, a list without its rows' height, a total past the limit, a list too high, a list three deep and a scroll container's length that is negative. The last step shows the tree still takes patches.",
            steps: vec![
                Step {
                    name: "a page of scroll containers and a list",
                    snapshot: true,
                    canonical: true,
                    input: Input::Ops(LISTS),
                },
                patch(
                    "the user scrolled: one row goes, one stays, one comes",
                    "remove 6\ncreate 20 row fallback=box\nset 20 row_index=9\ninsert 5 1 20\ncreate 21 text\ntext 21 \"Order 9\"\ninsert 20 0 21",
                ),
                patch(
                    "a row at the list's total",
                    "create 30 row fallback=box\nset 30 row_index=100\ninsert 5 2 30",
                ),
                patch(
                    "two rows with one index",
                    "create 30 row fallback=box\nset 30 row_index=9\ninsert 5 2 30",
                ),
                patch("rows out of order", "insert 5 0 20"),
                patch("a list that does not say it is not whole", "remove 10"),
                patch("a box in a list", "create 30 box\ninsert 5 0 30"),
                patch(
                    "a row outside a list",
                    "create 30 row fallback=box\nset 30 row_index=0\ninsert 1 0 30",
                ),
                patch("a list without its rows' height", "clear 5 row_height"),
                patch("a total past the limit", "set 5 total_rows=1000001"),
                patch("a list too high", "set 5 total_rows=1000000"),
                patch(
                    "a list three deep",
                    "create 30 list fallback=box\nset 30 total_rows=1 row_height=20\ncreate 31 row fallback=box\nset 31 row_index=0\ninsert 30 0 31\ncreate 32 list fallback=box\nset 32 total_rows=0 row_height=20\ninsert 31 0 32\ninsert 20 0 30",
                ),
                raw("a negative length", "0408027b0500000080bf"),
                patch(
                    "the list is shorter now",
                    "remove 8\nremove 10\nset 5 total_rows=1\nset 20 row_index=0",
                ),
            ],
        },
        Source {
            file: "13-behaviours.json",
            about: "What a page declares and the browser carries out (docs/VIEW.md, section 17), in the canonical order; then what a reader refuses: an opacity past a hundred percent, and a disclosure that toggles no node, text, itself, what is around it, one of two nodes with the key, or what another toggles, and a quiet time over its bound, and a key that is none, that is not written in the one way it has, or that somebody else does something with. Then the same page as a reader sees it that does not know the level: the same bytes with each of the level's elements and properties under a tag no level has; the last step shows the tree still takes patches.",
            steps: vec![
                Step {
                    name: "a page that declares them",
                    snapshot: true,
                    canonical: true,
                    input: Input::Ops(BEHAVIOURS),
                },
                patch(
                    "an opacity past a hundred percent",
                    "set 2 hover_opacity=101",
                ),
                patch("a disclosure of no node", "set 4 toggles=\"gone\""),
                patch("a disclosure whose node goes", "remove 6"),
                patch("a disclosure of a text", "clear 6 key\nset 7 key=\"more\""),
                patch("a disclosure of itself", "clear 6 key\nset 4 key=\"more\""),
                patch("a disclosure of what is around it", "insert 6 0 4"),
                patch("a disclosure of two nodes", "set 2 key=\"more\""),
                patch(
                    "two disclosures of one node",
                    "create 20 disclosure fallback=box\nset 20 toggles=\"more\"\ninsert 1 0 20",
                ),
                patch("a disclosure in a button", "insert 2 0 4"),
                patch("a disclosure without a node", "clear 4 toggles"),
                patch("a quiet time over its bound", "set 8 quiet_time=10001"),
                patch("no key", "set 2 shortcut=\"\""),
                patch(
                    "a key a shortcut may not name",
                    "set 2 shortcut=\"secondary-f5\"",
                ),
                patch(
                    "modifiers in another order",
                    "set 2 shortcut=\"shift-secondary-k\"",
                ),
                patch(
                    "a character with shift",
                    "set 2 shortcut=\"secondary-shift-/\"",
                ),
                patch("a letter in upper case", "set 2 shortcut=\"K\""),
                patch(
                    "the browser's own shortcut",
                    "set 2 shortcut=\"secondary-t\"",
                ),
                patch("a key the page scrolls with", "set 2 shortcut=\"pagedown\""),
                patch(
                    "a key web browsers take",
                    "set 2 shortcut=\"secondary-shift-t\"",
                ),
                patch("a hundred percent", "set 2 hover_opacity=100"),
                patch("the longest quiet time", "set 8 quiet_time=10000"),
                patch(
                    "keys in each form",
                    "set 2 shortcut=\"secondary-shift-k\"\nset 4 shortcut=\"?\"",
                ),
                Step {
                    name: "the page for a reader that does not know the level",
                    snapshot: true,
                    canonical: false,
                    input: Input::Ops(BEHAVIOURS_UNKNOWN),
                },
                patch("the tree still takes patches", "set 2 text_color=#000000ff"),
            ],
        },
        Source {
            file: "14-overlays.json",
            about: "Dialogs, popovers and menus (docs/VIEW.md, section 18), in the canonical order; then what a reader refuses: one that no disclosure toggles, an anchor that is not there, that two nodes are, that is a text, or that is the popover or in it, a popover in another dialog than what opens it, what is no item in a menu, a menu two menus down, one in a button, and more of them open than may be. Then the same page as a reader sees it that does not know the level: the same bytes with each of the level's elements and properties under a tag no level has; the last step shows the tree still takes patches.",
            steps: vec![
                Step {
                    name: "a page that declares them",
                    snapshot: true,
                    canonical: true,
                    input: Input::Ops(OVERLAYS),
                },
                patch("a dialog without a disclosure", "remove 2"),
                patch(
                    "a disclosure that toggles another node",
                    "set 2 toggles=\"code\"",
                ),
                patch("an anchor that is not there", "set 20 anchor=\"gone\""),
                patch("an anchor that goes", "remove 19"),
                patch(
                    "an anchor two nodes are",
                    "create 40 box\nset 40 key=\"code\"\ninsert 1 0 40",
                ),
                patch(
                    "an anchor without a box",
                    "clear 19 key\nset 22 key=\"code\"",
                ),
                patch("an anchor that is the popover", "set 20 anchor=\"tip\""),
                patch(
                    "an anchor in the popover",
                    "create 40 box\nset 40 key=\"in\"\ninsert 20 0 40\nset 20 anchor=\"in\"",
                ),
                patch("a popover apart from what opens it", "insert 3 0 20"),
                patch("what opens a popover apart from it", "insert 3 0 18"),
                patch(
                    "a text input in a menu",
                    "create 40 text_input fallback=box\ninsert 9 0 40",
                ),
                patch("a popover in a menu", "insert 9 0 20"),
                patch("what opens a popover in a menu", "insert 9 0 18"),
                patch(
                    "what shows a box in a menu",
                    "set 18 toggles=\"code\"\nset 14 toggles=\"page part\"\ncreate 40 box\nset 40 key=\"page part\"\ninsert 1 0 40\nremove 16\nremove 20",
                ),
                patch(
                    "a menu two menus down",
                    "create 40 disclosure fallback=box\nset 40 toggles=\"third\"\ninsert 16 0 40\ncreate 41 menu fallback=box\nset 41 key=\"third\"\ninsert 1 0 41",
                ),
                patch(
                    "a dialog in a button",
                    "create 40 dialog fallback=box\nset 40 key=\"in\"\ninsert 5 0 40",
                ),
                patch("another side", "set 20 side=left side_align=center"),
                patch(
                    "tooltips, one on a node that takes no press",
                    "set 7 tooltip=\"What you can do\"\nset 1 tooltip=\"The page\"\nset 12 tooltip=\"\"",
                ),
                patch("one the page opens", "set 2 checked=true"),
                Step {
                    name: "more open than may be",
                    snapshot: true,
                    canonical: false,
                    input: Input::Ops(TOO_MANY_OPEN),
                },
                patch(
                    "a side a reader does not know is none",
                    "set 20 side=x\"63\"",
                ),
                Step {
                    name: "the page for a reader that does not know the level",
                    snapshot: true,
                    canonical: false,
                    input: Input::Ops(OVERLAYS_UNKNOWN),
                },
                patch("the tree still takes patches", "set 3 padding_top=8px"),
            ],
        },
        Source {
            file: "16-article.json",
            about: "Text to read (docs/VIEW.md, section 19): an article with one of every block, in the canonical order; the patch that appends more blocks to it; then what a reader refuses: an item, a table's row and a cell outside what holds them, anything else in that, a header that is not the first row, anything in a rule, a button and a box that takes presses in an article, and an article and a menu in one; then an article where one may be, in a popover, which is beside a block of another. Then the same article as a reader sees it that does not know the level: the same bytes with each of the level's elements and properties under a tag no level has; it draws each as its fallback, and all of the text is there, in its order.",
            steps: vec![
                Step {
                    name: "an article",
                    snapshot: true,
                    canonical: true,
                    input: Input::Ops(ARTICLE),
                },
                patch(
                    "more blocks at its end",
                    "create 50 paragraph fallback=box\ncreate 51 text\ntext 51 \"More tea.\"\ninsert 50 0 51\ninsert 1 8 50\ncreate 52 item_list fallback=box\ncreate 53 item fallback=box\ncreate 54 text\ntext 54 \"A pot\"\ninsert 53 0 54\ninsert 52 0 53\ninsert 1 9 52",
                ),
                patch(
                    "every place of a cell's text",
                    "set 32 text_align=left\nset 35 text_align=center\nset 37 text_align=right",
                ),
                patch("an item outside a list", "insert 1 0 11"),
                patch("a row outside a table", "insert 1 0 34"),
                patch("a cell outside a row", "insert 30 0 35"),
                patch("text between the items", "create 60 text\ninsert 10 0 60"),
                patch(
                    "a paragraph between the rows",
                    "create 60 paragraph fallback=box\ninsert 30 2 60",
                ),
                patch("a header that is not the first row", "insert 30 0 34"),
                patch("something in a rule", "create 60 text\ninsert 40 0 60"),
                patch(
                    "a button in an article",
                    "create 60 button fallback=box\ninsert 20 0 60",
                ),
                patch(
                    "a box that takes presses in an article",
                    "create 60 box\nset 60 clickable=true\ninsert 1 0 60",
                ),
                patch(
                    "an article in an article",
                    "create 60 article fallback=box\ninsert 15 0 60",
                ),
                patch(
                    "a menu in an article, with what opens it",
                    "create 60 menu fallback=box\nset 60 key=\"over\"\ninsert 20 0 60\ncreate 61 disclosure fallback=box\nset 61 toggles=\"over\"\ninsert 20 1 61",
                ),
                Step {
                    name: "an article in a popover that is beside a block of another",
                    snapshot: true,
                    canonical: true,
                    input: Input::Ops(ARTICLE_OVER),
                },
                Step {
                    name: "the article for a reader that does not know the level",
                    snapshot: true,
                    canonical: false,
                    input: Input::Ops(ARTICLE_UNKNOWN),
                },
                patch(
                    "the tree still takes patches",
                    "create 50 ?1040 fallback=box\ninsert 1 8 50",
                ),
            ],
        },
        Source {
            file: "17-templates.json",
            about: "Templates (docs/VIEW.md, section 20): a page that declares one and uses it for two rows of a list, which is the page the next step sends row by row; a use in a later patch, with the later changes to its nodes by their ids; a template with a hole of every type, one that is a whole page, and what a reader does not know in one; then what is refused, in a template, in a use and in what the uses write out, and that a refused batch adds no template; then a snapshot, which begins again with none, and one that is refused and leaves those there were. A step's dump shows the nodes only: the steps that use a template say which there are. Then the bounds: on what the uses of a batch write out, on the nodes of a template, on the values of a use and on how many templates there are. Last, the first page as a reader sees it that does not know the level: the same bytes with the two records under tags no level has, which are even, so it refuses them.",
            steps: vec![
                Step {
                    name: "two rows of one template",
                    snapshot: true,
                    canonical: false,
                    input: Input::Ops(TEMPLATES),
                },
                Step {
                    name: "the same rows without it",
                    snapshot: true,
                    canonical: true,
                    input: Input::Ops(TEMPLATES_PLAIN),
                },
                Step {
                    name: "the page again",
                    snapshot: true,
                    canonical: false,
                    input: Input::Ops(TEMPLATES),
                },
                patch(
                    "a row of a template declared before, in the place of another",
                    "remove 3\nuse_template 1 12 2 1 11 url:\"/orders/11\" \"Order 11\"",
                ),
                patch(
                    "changes to nodes of uses, by their ids",
                    "text 8 \"Nine\"\nset 14 label=\"last\"\nclear 12 gap",
                ),
                patch(
                    "a hole of every type",
                    "template 2 8 0:box key=$1 clickable=$2 flow=$3 gap=$4 background=$5 1:heading fallback=box heading_level=$6 2:text $7 1:link_box fallback=box href=$8\nuse_template 2 20 1 1 \"k\" true enum:1 0.5px #01020304 3 \"t\" url:\"/u\"",
                ),
                patch(
                    "holes in two places, one of them properties of two enumerated types, a text that is empty, and no hole at all",
                    "template 3 2 0:box key=$1 flow=$2 justify=$2 1:text $1 label=$1\ntemplate 4 0 0:text \"the same\"\nuse_template 3 30 1 2 \"\" enum:1\nuse_template 4 32 1 3\nuse_template 4 33 1 4",
                ),
                patch(
                    "a template that a patch declared, in the next one",
                    "use_template 4 34 1 5",
                ),
                patch(
                    "what the reader does not know: an element, a property and values",
                    "template 5 3 0:?1040 fallback=box flow=$1 gap=$2 ?1001=x\"00ff\" ?1003=$3 1:text \"in it\"\nuse_template 5 40 1 5 enum:99 length:x\"0900000041\" \"any\"",
                ),
                raw("a template with id 0", "1006000003000100"),
                raw("a template with no node", "10020600"),
                raw("more holes than a template may have", "1006064103000100"),
                raw("a node longer than its template", "1006060004000100"),
                raw("a first node inside another", "1006060003010100"),
                raw("two first nodes", "100a06000300010003000100"),
                raw(
                    "a node two deeper than the one before it",
                    "100a06000300010003020100",
                ),
                raw("an element of 0", "1006060003000000"),
                raw("a hole past those it says it has", "10080601050002000002"),
                raw("a hole no node has", "10080602050002000001"),
                raw(
                    "one hole for a string and a bool",
                    "100a06010700010001010701",
                ),
                raw(
                    "a node's properties out of order",
                    "100a06010700010001010101",
                ),
                raw(
                    "a hole in an unknown property that is not skippable",
                    "10080601050001000201",
                ),
                raw(
                    "a fixed value that is not of its type",
                    "100a06000700010007000102",
                ),
                raw("a use of template 0", "120400320106"),
                raw("a use whose first node is 0", "120404000106"),
                raw("a use with no index", "1203043201"),
                raw("a value of a type there is not", "1206013202010800"),
                raw("a bool of 2", "1206013202010102"),
                raw("a length that is no number", "120a0132020102000000c07f"),
                raw("a string longer than its use", "120701320201040261"),
                raw("a string that is not UTF-8", "1207013202010401ff"),
                raw("a URL no page may lead to", "1209013202010503613a62"),
                patch("an id another template has", "template 1 0 0:box"),
                patch(
                    "two templates of one batch with the same id",
                    "template 6 0 0:box\ntemplate 6 0 0:text",
                ),
                patch("a template there is not", "use_template 6 50 1 0"),
                patch(
                    "a template declared after its use",
                    "use_template 6 50 1 0\ntemplate 6 0 0:box",
                ),
                patch(
                    "fewer values than holes",
                    "use_template 1 50 2 0 8 url:\"/\"",
                ),
                patch(
                    "more values than holes",
                    "use_template 1 50 2 0 8 url:\"/\" \"a\" \"b\"",
                ),
                patch(
                    "a value of another type than its hole's",
                    "use_template 1 50 2 0 8 \"/\" \"a\"",
                ),
                patch(
                    "a node's id that is in the tree",
                    "use_template 1 11 2 0 8 url:\"/\" \"a\"",
                ),
                patch(
                    "ids past the last there is",
                    "use_template 1 4294967294 2 0 8 url:\"/\" \"a\"",
                ),
                patch(
                    "a place under a node there is not",
                    "use_template 1 50 99 0 8 url:\"/\" \"a\"",
                ),
                patch(
                    "a place under itself",
                    "use_template 1 50 50 0 8 url:\"/\" \"a\"",
                ),
                patch(
                    "a place past the end",
                    "use_template 1 50 2 9 8 url:\"/\" \"a\"",
                ),
                patch(
                    "a row where no row may be",
                    "use_template 1 50 1 0 8 url:\"/\" \"a\"",
                ),
                patch(
                    "a row with the index of another",
                    "use_template 1 50 2 1 9 url:\"/\" \"a\"",
                ),
                patch(
                    "a text for a node that holds none",
                    "template 6 1 0:box $1\nuse_template 6 50 1 0 \"a\"",
                ),
                patch(
                    "a template and its use, and then an error",
                    "template 6 0 0:box\nuse_template 6 50 1 0\nremove 99",
                ),
                patch("the template of the refused batch", "use_template 6 50 1 0"),
                patch(
                    "a template, and then an error that only the end of the batch has",
                    "template 6 0 0:box\ncreate 60 box",
                ),
                patch("the template of that batch", "use_template 6 50 1 0"),
                Step {
                    name: "a whole page of one template",
                    snapshot: true,
                    canonical: false,
                    input: Input::Ops(
                        "template 1 1 0:box 1:text \"Hello\" 1:text $1\nuse_template 1 1 root \"you\"",
                    ),
                },
                patch(
                    "a template of the page before",
                    "use_template 2 50 1 0 \"k\" true enum:1 0.5px #01020304 3 \"t\" url:\"/u\"",
                ),
                patch(
                    "its id is free",
                    "template 2 0 0:box\nuse_template 2 50 1 0",
                ),
                Step {
                    name: "a snapshot that uses one it does not declare",
                    snapshot: true,
                    canonical: false,
                    input: Input::Ops("use_template 1 1 root \"you\""),
                },
                patch(
                    "a template there was before the refused snapshot",
                    "use_template 2 51 1 1",
                ),
                long(
                    "uses that stand for more operations than a batch may have",
                    &more_operations_than_a_batch_may_have(),
                ),
                long(
                    "a use that stands for more bytes than a batch may have",
                    &more_bytes_than_a_batch_may_have(),
                ),
                long("a template of 65 nodes", &of_texts(3, 64)),
                long(
                    "a use with 65 values",
                    &format!("use_template 1 100 1 0{}", " \"\"".repeat(65)),
                ),
                patch(
                    "with the two there are, as many templates as a tree may have",
                    templates(62).leak(),
                ),
                patch("one template more", "template 65 0 0:box"),
                Step {
                    name: "the first page, to a reader that does not know the level",
                    snapshot: true,
                    canonical: false,
                    input: Input::Ops(TEMPLATES_UNKNOWN),
                },
            ],
        },
        Source {
            file: "18-rows.json",
            about: "The rows of long lists as a producer sends them to a reader that knows templates (docs/VIEW.md, section 20). Each step is what one producer makes of the page the step's dump shows, the steps in order; a snapshot after the first is of one that was told its reader no longer follows. So a producer in any language, given the same pages, writes these bytes. The steps: rows that are alike; the list moved on, by a row that is a use of what was declared before; what was the same in all of them differing in some; rows of a second kind among them; rows that are alike but have too little in common for a template to pay, and one that no other is like; the same page, which sends nothing; two rows whose own lists hold rows, alike and not; and the view whole again, which declares anew what it uses, before one row more of it. Then what a rule only near this one gets wrong: one row that says another word, which gets a template because there is one of its kind; two rows whose template goes on from the last of their kind and not from the first; two new kinds in one batch, their templates in the order of the first row of each, and the same two the other way round; a whole view after a node in two of its rows was replaced, whose ids count up only as far as that node; the rows in rows of two kinds, looked at in the order of the batch and not a kind at a time; a row of more nodes than a template may have, whose inner row is looked at together with the rows around it; and a whole view after a node of a row that holds rows was replaced, twice: before the list of them, and in the second of them. The rows that begin after that node are looked at together with the rows around the one that holds them.",
            steps: rows(),
        },
    ]
}

/// The pages of `18-rows.json`, and what a producer sends for each.
fn rows() -> Vec<Step> {
    let mut producer = Producer::for_level(Limits::DEFAULT, template::LEVEL);
    let sent = |state| move |index| order(index, state, None);
    let late = |index| order(index, "late", Some("It is snowing."));
    // Each of its values is its own.
    let named = |index: u32| {
        known(Element::Row, vec![], |p| {
            p.set_row_index(index);
            p.set_key(format!("a{index}"));
            p.set_label(format!("b{index}"));
            p.set_name(format!("c{index}"));
            p.set_tooltip(format!("d{index}"));
            p.set_value(format!("e{index}"));
        })
    };
    let holds = |index, inner| known(Element::Row, vec![inner], |p| p.set_row_index(index));
    let of_lists = |index, held: Range<u32>| holds(index, list(held.map(sent("sent"))));
    let parcel = |index| {
        let words = [format!("Order {index}"), "sent".into()].map(Desc::text);
        made_of(index, "a parcel", words.into())
    };
    // An order that has no word yet.
    let empty = |index| {
        let nothing = known(Element::Box, vec![], |_| {});
        let words = vec![Desc::text(format!("Order {index}")), nothing];
        made_of(index, "an order", words)
    };
    // Thirteen of these rows have 65 strings, one more than a template has holes.
    let of_named = |index, held: Range<u32>| holds(index, list(held.map(named)));
    let of_three_kinds = |index| {
        let rows = [late(0), late(1), named(30), named(31)];
        let more = [sent("sent")(32), sent("sent")(33)];
        let inner = list(rows.into_iter().chain(more));
        let words = Desc::text("Three kinds");
        known(Element::Row, vec![words, inner], |p| p.set_row_index(index))
    };
    // A row of 65 nodes, one more than a template may have: itself, the list and what that holds.
    let of_boxes = |index| {
        let boxes = (0..57).map(|_| known(Element::Box, vec![], |_| {}));
        let held = boxes.chain([list([sent("sent")(0)])]).collect();
        known(Element::Row, held, |p| p.set_row_index(index))
    };
    // A row that holds `first`, and after it a list of one order.
    let after = |index, first| {
        let held = vec![first, list([sent("sent")(0)])];
        known(Element::Row, held, |p| p.set_row_index(index))
    };
    let pages = [
        ("rows that are alike", list((7..10).map(sent("sent")))),
        (
            "one row more, and one less",
            list((8..11).map(sent("sent"))),
        ),
        (
            "a word that is another in some of the new rows",
            list([
                sent("sent")(10),
                sent("packed")(11),
                sent("packed")(12),
                sent("sent")(13),
            ]),
        ),
        (
            "rows of two kinds",
            list([
                sent("lost")(13),
                late(14),
                late(15),
                sent("lost")(16),
                late(17),
            ]),
        ),
        (
            "rows with too little in common for a template, and one that no other is like",
            list([named(18), named(19), late(20), of_lists(21, 0..1)]),
        ),
        (
            "the same rows",
            list([named(18), named(19), late(20), of_lists(21, 0..1)]),
        ),
        (
            "lists in rows that are alike",
            list([of_lists(30, 0..3), of_lists(31, 3..6)]),
        ),
        (
            "lists in rows that are not alike",
            list([of_lists(32, 6..9), of_lists(33, 9..10)]),
        ),
        ("the view whole again", list((0..4).map(sent("sent")))),
        ("one row more of it", list((1..5).map(sent("sent")))),
        (
            "a row that says another word, alone in its batch",
            list((1..5).map(sent("sent")).chain([sent("lost")(5)])),
        ),
        (
            "the word of the first rows again, in a box that says another",
            list([sent("lost")(5), parcel(6), parcel(7)]),
        ),
        (
            "a whole view with rows of two kinds, fewer of the first",
            list(
                [10, 11]
                    .map(sent("sent"))
                    .into_iter()
                    .chain((12..15).map(late)),
            ),
        ),
        (
            "a whole view with more of the first, which is the other kind",
            list((20..23).map(late).chain([23, 24].map(sent("sent")))),
        ),
        (
            "a whole view with a box in two rows where the others have a text",
            list([sent("sent")(30), empty(31), empty(32), sent("sent")(33)]),
        ),
        ("the text there", list((30..34).map(sent("sent")))),
        (
            "a whole view of the same rows, in two of which a node came later",
            list((30..34).map(sent("sent"))),
        ),
        (
            "a whole view of rows alike that hold many",
            list([of_named(40, 0..13), of_named(41, 0..13)]),
        ),
        (
            "one row like them, one with too many values of its own, and between them another",
            list([
                of_named(42, 0..13),
                of_three_kinds(43),
                of_named(44, 13..26),
            ]),
        ),
        (
            "a whole view with a row of more nodes than a template may have, and in it one like the next",
            list([of_boxes(50), sent("sent")(51)]),
        ),
        (
            "a row with a box and a list of one row, and one like that beside it",
            list([
                after(60, known(Element::Box, vec![], |_| {})),
                sent("sent")(61),
            ]),
        ),
        (
            "a text where the box was, which is a later node",
            list([after(60, Desc::text("Later")), sent("sent")(61)]),
        ),
        (
            "a whole view of it, with one template for the row after that text and the one beside",
            list([after(60, Desc::text("Later")), sent("sent")(61)]),
        ),
        (
            "a row that holds three, the second with a box where the others have a text",
            list([
                holds(70, list([sent("sent")(0), empty(1), sent("sent")(2)])),
                sent("sent")(71),
            ]),
        ),
        (
            "the text there, inside",
            list([of_lists(70, 0..3), sent("sent")(71)]),
        ),
        (
            "a whole view of it, with the third looked at beside the row around it, before the first",
            list([of_lists(70, 0..3), sent("sent")(71)]),
        ),
    ];
    let steps = pages.into_iter().map(|(name, page)| {
        if name.contains("whole") {
            producer.resync();
        }
        let sent = producer.render(&page).expect(name);
        Step {
            name,
            snapshot: sent.kind == BatchKind::Snapshot,
            input: Input::Produced(sent.ops),
            canonical: false,
        }
    });
    steps.collect()
}

fn known(element: Element, children: Vec<Desc>, set: impl Fn(&mut Props)) -> Desc {
    let mut props = Props::new();
    set(&mut props);
    Desc {
        kind: NodeKind::Known(element),
        props,
        content: DescContent::Children(children),
    }
}

/// Row `index` of a list of orders: a link to the order, with what it is and, in some, why.
fn order(index: u32, state: &str, why: Option<&str>) -> Desc {
    let mut words = vec![Desc::text(format!("Order {index}")), Desc::text(state)];
    words.extend(why.map(Desc::text));
    made_of(index, "an order", words)
}

/// Row `index` of a list of orders: a link to the order with `words`, in a box that says `label`.
fn made_of(index: u32, label: &str, words: Vec<Desc>) -> Desc {
    let inside = known(Element::Box, words, |p| p.set_label(label));
    let link = known(Element::LinkBox, vec![inside], |p| {
        p.set_href(Url::new(format!("/orders/{index}")).expect("a URL"));
    });
    known(Element::Row, vec![link], |p| p.set_row_index(index))
}

/// A list of 1,000 rows that holds `rows`.
fn list(rows: impl IntoIterator<Item = Desc>) -> Desc {
    let rest = known(Element::ListRest, vec![], |_| {});
    known(
        Element::List,
        rows.into_iter().chain([rest]).collect(),
        |p| {
            p.set_total_rows(1000);
            p.set_row_height(20);
        },
    )
}

const ARTICLE_OVER: &str = r#"
create 1 box
root 1
create 2 disclosure fallback=box
set 2 toggles="over"
insert 1 0 2
create 3 popover fallback=box
set 3 key="over" anchor="line"
insert 1 1 3
create 4 article fallback=box
insert 3 0 4
create 5 text
text 5 "Tea"
insert 4 0 5
create 6 article fallback=box
insert 1 2 6
create 7 rule fallback=box
set 7 key="line"
insert 6 0 7
"#;

const OVERLAYS: &str = r#"
create 1 box
set 1 key="page" flow=column gap=8px
root 1
create 2 disclosure fallback=box
set 2 toggles="ask"
insert 1 0 2
create 3 dialog fallback=box
set 3 key="ask" must_answer=true
insert 1 1 3
create 4 text
text 4 "Cancel the order?"
insert 3 0 4
create 5 button fallback=box
set 5 key="yes" clickable=true closes=true tooltip="The order is not \"sent\"."
insert 3 1 5
create 6 text
text 6 "Yes"
insert 5 0 6
create 7 disclosure fallback=box
set 7 key="actions" report=edit toggles="menu"
insert 1 2 7
create 8 text
text 8 "Actions"
insert 7 0 8
create 9 menu fallback=box
set 9 key="menu" side_align=end
insert 1 3 9
create 10 button fallback=box
set 10 clickable=true
insert 9 0 10
create 11 text
text 11 "Edit"
insert 10 0 11
create 12 checkbox fallback=box
set 12 tooltip="Keep it on top"
insert 9 1 12
create 13 text
text 13 "Pin"
insert 12 0 13
create 14 disclosure fallback=box
set 14 toggles="ways"
insert 9 2 14
create 15 text
text 15 "Share"
insert 14 0 15
create 16 menu fallback=box
set 16 key="ways" side=right
insert 1 4 16
create 17 text
text 17 "By mail"
insert 16 0 17
create 18 disclosure fallback=box
set 18 toggles="tip"
insert 1 5 18
create 19 text_input fallback=text
set 19 key="code"
insert 1 6 19
create 20 popover fallback=box
set 20 key="tip" anchor="code" side=top side_align=center
insert 1 7 20
create 22 text
text 22 "Eight digits"
insert 20 0 22
"#;

const OVERLAYS_UNKNOWN: &str = r#"
create 1 box
set 1 key="page" flow=column gap=8px
root 1
create 2 disclosure fallback=box
set 2 toggles="ask"
insert 1 0 2
create 3 ?1028 fallback=box
set 3 key="ask" ?1167=x"01"
insert 1 1 3
create 4 text
text 4 "Cancel the order?"
insert 3 0 4
create 5 button fallback=box
set 5 key="yes" clickable=true ?1169=x"01" ?1171=x"4f6e6365"
insert 3 1 5
create 6 text
text 6 "Yes"
insert 5 0 6
create 7 disclosure fallback=box
set 7 key="actions" report=edit toggles="menu"
insert 1 2 7
create 9 ?1030 fallback=box
set 9 key="menu" ?1165=x"02"
insert 1 3 9
create 18 disclosure fallback=box
set 18 toggles="tip"
insert 1 4 18
create 19 text_input fallback=text
set 19 key="code"
insert 1 5 19
create 20 ?1029 fallback=box
set 20 key="tip" ?1161=x"636f6465" ?1163=x"01" ?1165=x"01"
insert 1 6 20
create 22 text
text 22 "Eight digits"
insert 20 0 22
"#;

const TOO_MANY_OPEN: &str = r#"
create 1 box
root 1
create 2 disclosure fallback=box
set 2 checked=true toggles="a"
insert 1 0 2
create 3 disclosure fallback=box
set 3 checked=true toggles="b"
insert 1 1 3
create 4 disclosure fallback=box
set 4 checked=true toggles="c"
insert 1 2 4
create 5 disclosure fallback=box
set 5 checked=true toggles="d"
insert 1 3 5
create 6 disclosure fallback=box
set 6 checked=true toggles="e"
insert 1 4 6
create 7 disclosure fallback=box
set 7 checked=true toggles="f"
insert 1 5 7
create 8 disclosure fallback=box
set 8 checked=true toggles="g"
insert 1 6 8
create 9 disclosure fallback=box
set 9 checked=true toggles="h"
insert 1 7 9
create 10 disclosure fallback=box
set 10 checked=true toggles="i"
insert 1 8 10
create 11 dialog fallback=box
set 11 key="a"
insert 1 9 11
create 12 popover fallback=box
set 12 key="b"
insert 1 10 12
create 13 popover fallback=box
set 13 key="c"
insert 1 11 13
create 14 popover fallback=box
set 14 key="d"
insert 1 12 14
create 15 popover fallback=box
set 15 key="e"
insert 1 13 15
create 16 popover fallback=box
set 16 key="f"
insert 1 14 16
create 17 popover fallback=box
set 17 key="g"
insert 1 15 17
create 18 popover fallback=box
set 18 key="h"
insert 1 16 18
create 19 menu fallback=box
set 19 key="i"
insert 1 17 19
"#;

const BEHAVIOURS: &str = r#"
create 1 box
set 1 key="page" flow=column gap=8px
root 1
create 2 button fallback=box
set 2 key="send" clickable=true text_color=#333333ff hover_background=#eeeeeeff hover_text_color=#000000ff hover_border_color=#aaaaaaff hover_opacity=90 pressed_background=#ccccccff pressed_text_color=#111111ff pressed_border_color=#999999ff pressed_opacity=80 focus_background=#ddddffff focus_text_color=#0000ffff focus_border_color=#0000ffff focus_opacity=95 disabled_background=#f8f8f8ff disabled_text_color=#99999980 disabled_border_color=#dddddd00 disabled_opacity=0 shortcut="secondary-enter"
insert 1 0 2
create 3 text
text 3 "Send"
insert 2 0 3
create 4 disclosure fallback=box
set 4 checked=true report=edit toggles="more"
insert 1 1 4
create 5 text
text 5 "More"
insert 4 0 5
create 6 box
set 6 key="more"
insert 1 2 6
create 7 text
text 7 "By road"
insert 6 0 7
create 8 text_input fallback=text
set 8 name="find" report=edit quiet_time=300
insert 1 3 8
"#;

const BEHAVIOURS_UNKNOWN: &str = r#"
create 1 box
set 1 key="page" flow=column gap=8px
root 1
create 2 button fallback=box
set 2 key="send" clickable=true text_color=#333333ff ?1081=x"ffeeeeee" ?1117=x"7365636f6e646172792d656e746572"
insert 1 0 2
create 3 text
text 3 "Send"
insert 2 0 3
create 4 ?1020 fallback=box
set 4 checked=true report=edit ?1113=x"6d6f7265"
insert 1 1 4
create 5 text
text 5 "More"
insert 4 0 5
create 6 box
set 6 key="more"
insert 1 2 6
create 7 text
text 7 "By road"
insert 6 0 7
create 8 text_input fallback=text
set 8 name="find" report=edit ?1115=x"ac02"
insert 1 3 8
"#;

const TEXT: &str = r#"
create 1 box
set 1 flow=column gap=8px
root 1
create 2 heading fallback=box
set 2 key="title" heading_level=1
insert 1 0 2
create 3 text
text 3 "Order 7"
insert 2 0 3
create 4 paragraph fallback=box
set 4 text_size=14px
insert 1 1 4
create 5 text
text 5 "It is "
insert 4 0 5
create 6 strong fallback=text
text 6 "paid"
insert 4 1 6
create 7 emphasis fallback=text
text 7 " and sent"
insert 4 2 7
create 8 code fallback=text
text 8 "A-7"
insert 4 3 8
create 9 link fallback=text
set 9 label="All orders" href="/orders?page=1"
text 9 "back"
insert 4 4 9
create 10 image fallback=text
set 10 corner_radius=4px src="/chair.png" image_width=320 image_height=200
text 10 "A green chair"
insert 1 2 10
create 11 link_box fallback=box
set 11 padding_top=8px href="https://shop.test/chairs"
insert 1 3 11
create 12 text
text 12 "More chairs"
insert 11 0 12
"#;

const CONTROLS: &str = r#"
create 1 form fallback=box
set 1 key="order" flow=column gap=8px
root 1
create 2 button fallback=box
set 2 key="send" pending=false submits=true
insert 1 0 2
create 10 text
text 10 "Send"
insert 2 0 10
create 3 text_input fallback=text
set 3 name="name" required=true placeholder="Your name" max_length=40 report=done
text 3 "Ada"
insert 1 1 3
create 4 text_area fallback=text
set 4 name="note" edits=0 read_only=false report=edit
text 4 "line one\nline two"
insert 1 2 4
create 5 checkbox fallback=box
set 5 name="gift" checked=true
insert 1 3 5
create 11 text
text 11 "Gift wrap"
insert 5 0 11
create 6 switch fallback=box
set 6 name="fast" checked=false disabled=true
insert 1 4 6
create 7 radio_group fallback=box
set 7 name="size" value="large"
insert 1 5 7
create 8 option fallback=text
set 8 value="small"
text 8 "Small"
insert 7 0 8
create 12 option fallback=text
set 12 value="large"
text 12 "Large"
insert 7 1 12
create 9 select fallback=box
set 9 name="colour" report=submit
insert 1 6 9
create 13 option fallback=text
set 13 value="red"
text 13 "Red"
insert 9 0 13
"#;

const ARTICLE: &str = r#"
create 1 article fallback=box
set 1 title="Tea"
root 1
create 2 heading fallback=box
set 2 heading_level=1
insert 1 0 2
create 3 text
text 3 "Tea"
insert 2 0 3
create 4 paragraph fallback=box
set 4 as_written=true
insert 1 1 4
create 5 text
text 5 "One  \ntwo "
insert 4 0 5
create 6 struck fallback=text
set 6 bold=true
text 6 "three"
insert 4 1 6
create 7 link fallback=text
set 7 href="/tea" italic=true monospace=true strikethrough=true
text 7 "four"
insert 4 2 7
create 10 item_list fallback=box
set 10 list_start=3
insert 1 2 10
create 11 item fallback=box
insert 10 0 11
create 12 paragraph fallback=box
insert 11 0 12
create 13 text
text 13 "Boil"
insert 12 0 13
create 14 item_list fallback=box
insert 11 1 14
create 15 item fallback=box
insert 14 0 15
create 16 text
text 16 "the water"
insert 15 0 16
create 20 quote fallback=box
insert 1 3 20
create 21 paragraph fallback=box
insert 20 0 21
create 22 text
text 22 "Quoted"
insert 21 0 22
create 25 code_block fallback=text
set 25 language="rust"
text 25 "fn a() {\n    b < c\n}"
insert 1 4 25
create 30 table fallback=box
insert 1 5 30
create 31 table_row fallback=box
set 31 header_row=true
insert 30 0 31
create 32 table_cell fallback=box
set 32 text_align=right
insert 31 0 32
create 33 text
text 33 "Leaf"
insert 32 0 33
create 34 table_row fallback=box
insert 30 1 34
create 35 table_cell fallback=box
set 35 text_align=right
insert 34 0 35
create 36 text
text 36 "Oolong"
insert 35 0 36
create 37 table_cell fallback=box
insert 34 1 37
create 40 rule fallback=box
insert 1 6 40
create 45 figure fallback=box
insert 1 7 45
create 46 picture fallback=text
set 46 src="/tea.png"
text 46 "A cup"
insert 45 0 46
create 47 paragraph fallback=box
insert 45 1 47
create 48 text
text 48 "The cup"
insert 47 0 48
"#;

const ARTICLE_UNKNOWN: &str = r#"
create 1 ?1032 fallback=box
set 1 ?1201=x"546561"
root 1
create 2 heading fallback=box
set 2 heading_level=1
insert 1 0 2
create 3 text
text 3 "Tea"
insert 2 0 3
create 4 paragraph fallback=box
set 4 ?1211=x"01"
insert 1 1 4
create 5 text
text 5 "One  \ntwo "
insert 4 0 5
create 6 ?1043 fallback=text
set 6 bold=true
text 6 "three"
insert 4 1 6
create 7 link fallback=text
set 7 href="/tea" ?1213=x"01" ?1215=x"01" ?1217=x"01"
text 7 "four"
insert 4 2 7
create 10 ?1033 fallback=box
set 10 ?1203=x"03"
insert 1 2 10
create 11 ?1034 fallback=box
insert 10 0 11
create 12 paragraph fallback=box
insert 11 0 12
create 13 text
text 13 "Boil"
insert 12 0 13
create 14 ?1033 fallback=box
insert 11 1 14
create 15 ?1034 fallback=box
insert 14 0 15
create 16 text
text 16 "the water"
insert 15 0 16
create 20 ?1035 fallback=box
insert 1 3 20
create 21 paragraph fallback=box
insert 20 0 21
create 22 text
text 22 "Quoted"
insert 21 0 22
create 25 ?1036 fallback=text
set 25 ?1205=x"72757374"
text 25 "fn a() {\n    b < c\n}"
insert 1 4 25
create 30 ?1037 fallback=box
insert 1 5 30
create 31 ?1038 fallback=box
set 31 ?1207=x"01"
insert 30 0 31
create 32 ?1039 fallback=box
set 32 ?1209=x"02"
insert 31 0 32
create 33 text
text 33 "Leaf"
insert 32 0 33
create 34 ?1038 fallback=box
insert 30 1 34
create 35 ?1039 fallback=box
set 35 ?1209=x"02"
insert 34 0 35
create 36 text
text 36 "Oolong"
insert 35 0 36
create 37 ?1039 fallback=box
insert 34 1 37
create 40 ?1040 fallback=box
insert 1 6 40
create 45 ?1041 fallback=box
insert 1 7 45
create 46 ?1042 fallback=text
set 46 src="/tea.png"
text 46 "A cup"
insert 45 0 46
create 47 paragraph fallback=box
insert 45 1 47
create 48 text
text 48 "The cup"
insert 47 0 48
"#;

const LISTS: &str = r#"
create 1 box
set 1 flow=column
root 1
create 2 scroll fallback=box
set 2 flow=column gap=4px max_height=80px
insert 1 0 2
create 3 scroll fallback=box
set 3 gap=4px scroll_axis=horizontal
insert 1 1 3
create 4 scroll fallback=box
set 4 scroll_axis=vertical
insert 1 2 4
create 5 list fallback=box
set 5 key="orders" total_rows=100 row_height=20
insert 1 3 5
create 6 row fallback=box
set 6 row_index=7
insert 5 0 6
create 7 text
text 7 "Order 7"
insert 6 0 7
create 8 row fallback=box
set 8 row_index=8
insert 5 1 8
create 9 text
text 9 "Order 8"
insert 8 0 9
create 10 list_rest fallback=box
insert 5 2 10
create 11 text
text 11 "100 orders in all"
insert 10 0 11
"#;

const TEMPLATES: &str = r#"
create 1 box
root 1
create 2 list fallback=box
set 2 total_rows=100 row_height=20
insert 1 0 2
template 1 3 0:row fallback=box gap=4px row_index=$1 1:link_box fallback=box href=$2 2:text $3
use_template 1 3 2 0 7 url:"/orders/7" "Order 7"
use_template 1 6 2 1 9 url:"/orders/9" "Order 9"
create 9 list_rest fallback=box
insert 2 2 9
create 10 text
text 10 "100 orders in all"
insert 9 0 10
"#;

const TEMPLATES_PLAIN: &str = r#"
create 1 box
root 1
create 2 list fallback=box
set 2 total_rows=100 row_height=20
insert 1 0 2
create 3 row fallback=box
set 3 gap=4px row_index=7
insert 2 0 3
create 4 link_box fallback=box
set 4 href="/orders/7"
insert 3 0 4
create 5 text
text 5 "Order 7"
insert 4 0 5
create 6 row fallback=box
set 6 gap=4px row_index=9
insert 2 1 6
create 7 link_box fallback=box
set 7 href="/orders/9"
insert 6 0 7
create 8 text
text 8 "Order 9"
insert 7 0 8
create 9 list_rest fallback=box
insert 2 2 9
create 10 text
text 10 "100 orders in all"
insert 9 0 10
"#;

const TEMPLATES_UNKNOWN: &str = r#"
create 1 box
root 1
create 2 list fallback=box
set 2 total_rows=100 row_height=20
insert 1 0 2
?1040 x"01030e001a011300050000008040810101050113014702050202000003"
?1042 x"01030200070705092f6f72646572732f3704074f726465722037"
?1042 x"01060201070905092f6f72646572732f3904074f726465722039"
create 9 list_rest fallback=box
insert 2 2 9
create 10 text
text 10 "100 orders in all"
insert 9 0 10
"#;

// ---- generating -----------------------------------------------------------------------------

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn unhex(s: &str) -> Vec<u8> {
    assert!(s.len().is_multiple_of(2), "odd hex `{s}`");
    (0..s.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap())
        .collect()
}

fn q(s: &str) -> String {
    serde_json::to_string(s).unwrap()
}

fn apply(t: &mut Tree, snapshot: bool, bytes: &[u8]) -> Result<(), rweb_view::Error> {
    let limits = Limits::default();
    if snapshot {
        t.apply_snapshot(bytes, &limits).map(|_| ())
    } else {
        t.apply_patch(bytes, &limits).map(|_| ())
    }
}

/// Writes the records of `ops`, and gives their bytes.
fn write_records(out: &mut String, ops: &[Op]) -> Vec<u8> {
    writeln!(out, "      \"records\": [").unwrap();
    for (j, op) in ops.iter().enumerate() {
        let comma = if j + 1 < ops.len() { "," } else { "" };
        writeln!(
            out,
            "        [{}, \"{}\"]{comma}",
            q(&op.to_string()),
            hex(&encode(std::slice::from_ref(op)))
        )
        .unwrap();
    }
    writeln!(out, "      ],").unwrap();
    encode(ops)
}

fn generate(src: &Source) -> String {
    let mut out = String::new();
    writeln!(out, "{{\n  \"about\": {},\n  \"steps\": [", q(src.about)).unwrap();
    let mut tree = Tree::new();
    for (i, step) in src.steps.iter().enumerate() {
        writeln!(out, "    {{").unwrap();
        writeln!(out, "      \"name\": {},", q(step.name)).unwrap();
        let kind = if step.snapshot { "snapshot" } else { "patch" };
        writeln!(out, "      \"kind\": \"{kind}\",").unwrap();
        let bytes = match &step.input {
            Input::Ops(text) => {
                let ops = parse_ops(text).unwrap_or_else(|e| panic!("{}: {e}", step.name));
                if step.canonical {
                    writeln!(out, "      \"canonical\": true,").unwrap();
                }
                write_records(&mut out, &ops)
            }
            Input::Produced(ops) => {
                writeln!(out, "      \"produced\": true,").unwrap();
                write_records(&mut out, ops)
            }
            Input::Bytes(h) => {
                writeln!(out, "      \"bytes\": \"{h}\",").unwrap();
                unhex(h)
            }
        };
        if let Err(e) = apply(&mut tree, step.snapshot, &bytes) {
            writeln!(
                out,
                "      \"error\": {{ \"offset\": {}, \"code\": \"{}\" }},",
                e.offset,
                e.kind.code()
            )
            .unwrap();
        }
        let dump = tree.dump();
        let lines: Vec<String> = dump.lines().map(q).collect();
        if lines.is_empty() {
            writeln!(out, "      \"dump\": []").unwrap();
        } else {
            writeln!(
                out,
                "      \"dump\": [\n        {}\n      ]",
                lines.join(",\n        ")
            )
            .unwrap();
        }
        let comma = if i + 1 < src.steps.len() { "," } else { "" };
        writeln!(out, "    }}{comma}").unwrap();
    }
    writeln!(out, "  ]\n}}").unwrap();
    out
}

fn events_vector() -> String {
    let id = |n| NodeId::new(n).unwrap();
    let events = [
        Event::Click { node: id(2) },
        Event::Click { node: id(300) },
        Event::Unknown {
            tag: 1001,
            node: id(5),
            payload: vec![0xab, 0xcd],
        },
    ];
    let mut out = String::new();
    out.push_str("{\n  \"about\": \"Events, as records of the same form as a batch's: a click, a click on a node whose id takes two bytes, and a skippable event this reader does not know (its tag, its node and the rest of its payload).\",\n  \"events\": [\n");
    for (i, e) in events.iter().enumerate() {
        let (name, rest) = match e {
            Event::Click { .. } => ("click".to_owned(), String::new()),
            Event::Unknown { tag, payload, .. } => (format!("?{tag}"), hex(payload)),
            _ => unreachable!("the control events are in their own file"),
        };
        let comma = if i + 1 < events.len() { "," } else { "" };
        writeln!(
            out,
            "    {{ \"event\": \"{name}\", \"node\": {}, \"rest\": \"{rest}\", \"bytes\": \"{}\" }}{comma}",
            e.node().unwrap(),
            hex(&encode_events(std::slice::from_ref(e)))
        )
        .unwrap();
    }
    out.push_str("  ]\n}\n");
    out
}

/// A control state in the vectors' JSON: `true`/`false`, `{"text": ..}`, `{"chosen": ..}` or
/// `{"chosen": null}`.
fn state_json(v: &ControlValue) -> String {
    match v {
        ControlValue::Checked(c) => c.to_string(),
        ControlValue::Text(t) => format!("{{ \"text\": {} }}", q(t)),
        ControlValue::Chosen(Some(c)) => format!("{{ \"chosen\": {} }}", q(c)),
        ControlValue::Chosen(None) => "{ \"chosen\": null }".to_owned(),
    }
}

fn state_of(v: &Json) -> ControlValue {
    if let Some(b) = v.as_bool() {
        return ControlValue::Checked(b);
    }
    if let Some(t) = v.get("text") {
        return ControlValue::Text(t.as_str().unwrap().to_owned());
    }
    ControlValue::Chosen(v["chosen"].as_str().map(str::to_owned))
}

fn control_events() -> Vec<Event> {
    let id = |n| NodeId::new(n).unwrap();
    vec![
        Event::Value {
            node: id(3),
            edits: 2,
            value: "ab".to_owned(),
        },
        Event::Value {
            node: id(4),
            edits: 200,
            value: "line one\nline \"two\" é".to_owned(),
        },
        Event::Change {
            node: id(5),
            edits: 1,
            value: ControlValue::Checked(true),
        },
        Event::Change {
            node: id(6),
            edits: 3,
            value: ControlValue::Checked(false),
        },
        Event::Change {
            node: id(7),
            edits: 1,
            value: ControlValue::Chosen(Some("large".to_owned())),
        },
        Event::Submit {
            node: id(1),
            fields: vec![
                Field {
                    node: id(3),
                    name: "name".to_owned(),
                    edits: 2,
                    value: ControlValue::Text("ab".to_owned()),
                },
                Field {
                    node: id(5),
                    name: "gift".to_owned(),
                    edits: 1,
                    value: ControlValue::Checked(true),
                },
                Field {
                    node: id(7),
                    name: "size".to_owned(),
                    edits: 0,
                    value: ControlValue::Chosen(None),
                },
            ],
        },
        Event::Submit {
            node: id(300),
            fields: Vec::new(),
        },
    ]
}

fn control_events_vector() -> String {
    let mut out = String::new();
    out.push_str("{\n  \"about\": \"The controls' events: a text input's value (with the edit count it was read at), a change of a checkbox, switch, radio group or select (with its count and new state), and a form's submit (every named control: its node, name, count and state). A state is a byte, 0 off, 1 on, 2 text, 3 an option chosen, 4 none chosen; text and a chosen option's value follow as a length and UTF-8 bytes.\",\n  \"events\": [\n");
    let events = control_events();
    for (i, e) in events.iter().enumerate() {
        let body = match e {
            Event::Value { edits, value, .. } => {
                format!(
                    "\"event\": \"value\", \"node\": {}, \"edits\": {edits}, \"value\": {}",
                    e.node().unwrap(),
                    q(value)
                )
            }
            Event::Change { edits, value, .. } => format!(
                "\"event\": \"change\", \"node\": {}, \"edits\": {edits}, \"state\": {}",
                e.node().unwrap(),
                state_json(value)
            ),
            Event::Submit { fields, .. } => {
                let fields: Vec<String> = fields
                    .iter()
                    .map(|f| {
                        format!(
                            "{{ \"node\": {}, \"name\": {}, \"edits\": {}, \"state\": {} }}",
                            f.node,
                            q(&f.name),
                            f.edits,
                            state_json(&f.value)
                        )
                    })
                    .collect();
                format!(
                    "\"event\": \"submit\", \"node\": {}, \"fields\": [{}]",
                    e.node().unwrap(),
                    fields.join(", ")
                )
            }
            _ => unreachable!(),
        };
        let comma = if i + 1 < events.len() { "," } else { "" };
        writeln!(
            out,
            "    {{ {body}, \"bytes\": \"{}\" }}{comma}",
            hex(&encode_events(std::slice::from_ref(e)))
        )
        .unwrap();
    }
    out.push_str("  ]\n}\n");
    out
}

fn viewport_events_vector() -> String {
    let mut out = String::new();
    out.push_str("{\n  \"about\": \"The event a list sends when it needs other rows than it holds: the first and the last it should hold, counted from 0, both included.\",\n  \"events\": [\n");
    let ranges = [(2, 0, 0), (5, 7, 60), (300, 999_000, 999_999)];
    for (i, (node, first, last)) in ranges.into_iter().enumerate() {
        let event = Event::Viewport {
            node: NodeId::new(node).unwrap(),
            rows: RowRange { first, last },
        };
        let comma = if i + 1 < ranges.len() { "," } else { "" };
        writeln!(
            out,
            "    {{ \"event\": \"viewport\", \"node\": {node}, \"first\": {first}, \"last\": {last}, \"bytes\": \"{}\" }}{comma}",
            hex(&encode_events(&[event]))
        )
        .unwrap();
    }
    out.push_str("  ]\n}\n");
    out
}

fn timer_events_vector() -> String {
    let mut out = String::new();
    out.push_str("{\n  \"about\": \"The event of a timer whose time came: about no node, with the number of the request that started the timer where other events have a node's id.\",\n  \"events\": [\n");
    let timers = [1, 300];
    for (i, timer) in timers.into_iter().enumerate() {
        let event = Event::Timer {
            timer: std::num::NonZeroU32::new(timer).unwrap(),
        };
        let comma = if i + 1 < timers.len() { "," } else { "" };
        writeln!(
            out,
            "    {{ \"event\": \"timer\", \"timer\": {timer}, \"bytes\": \"{}\" }}{comma}",
            hex(&encode_events(&[event]))
        )
        .unwrap();
    }
    out.push_str("  ]\n}\n");
    out
}

fn dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("vectors")
}

fn bless() -> bool {
    std::env::var_os("RWEB_VIEW_BLESS").is_some()
}

#[test]
fn the_vectors_are_current() {
    let mut files: Vec<(String, String)> = sources()
        .iter()
        .map(|s| (s.file.to_owned(), generate(s)))
        .collect();
    files.push(("05-events.json".to_owned(), events_vector()));
    files.push(("08-control-events.json".to_owned(), control_events_vector()));
    files.push((
        "12-viewport-events.json".to_owned(),
        viewport_events_vector(),
    ));
    files.push(("15-timer-events.json".to_owned(), timer_events_vector()));
    for (file, generated) in files {
        let path = dir().join(&file);
        if bless() {
            std::fs::create_dir_all(dir()).unwrap();
            std::fs::write(&path, &generated).unwrap();
            continue;
        }
        let current = std::fs::read_to_string(&path).unwrap_or_default();
        assert!(
            current == generated,
            "vectors/{file} is stale: run `RWEB_VIEW_BLESS=1 cargo test -p rweb-view --test vectors`"
        );
    }
}

// ---- checking, from the files alone ---------------------------------------------------------

fn vector_files() -> Vec<(String, Json)> {
    let mut out: Vec<(String, Json)> = std::fs::read_dir(dir())
        .unwrap()
        .map(|e| e.unwrap().path())
        .filter(|p| p.extension().is_some_and(|e| e == "json"))
        .map(|p| {
            let text = std::fs::read_to_string(&p).unwrap();
            (
                p.file_name().unwrap().to_string_lossy().into_owned(),
                serde_json::from_str(&text).unwrap(),
            )
        })
        .collect();
    out.sort_by(|a, b| a.0.cmp(&b.0));
    assert!(out.len() >= 5, "the vectors are in vectors/");
    out
}

fn str_of<'a>(v: &'a Json, key: &str) -> &'a str {
    v[key].as_str().unwrap_or_else(|| panic!("`{key}` in {v}"))
}

#[test]
fn each_record_encodes_from_its_text_and_decodes_back() {
    let mut records = 0;
    for (file, v) in vector_files() {
        let Some(steps) = v["steps"].as_array() else {
            continue;
        };
        for step in steps {
            for r in step["records"].as_array().into_iter().flatten() {
                let text = r[0].as_str().unwrap();
                let bytes = unhex(r[1].as_str().unwrap());
                let op = Op::parse(text).unwrap_or_else(|e| panic!("{file}: {e}"));
                assert_eq!(encode(std::slice::from_ref(&op)), bytes, "{file}: `{text}`");
                // A refused step's records may not decode (that is what refuses them).
                if step.get("error").is_none() {
                    let decoded = decode(&bytes, &Limits::default()).unwrap();
                    assert_eq!(decoded, [op], "{file}: `{text}`");
                }
                records += 1;
            }
        }
    }
    assert!(records > 100, "{records}");
}

#[test]
fn each_step_decodes_to_its_dump_or_its_error() {
    let mut refusals = 0;
    for (file, v) in vector_files() {
        let Some(steps) = v["steps"].as_array() else {
            continue;
        };
        let mut tree = Tree::new();
        for step in steps {
            let name = str_of(step, "name");
            let bytes: Vec<u8> = match step["records"].as_array() {
                Some(records) => records
                    .iter()
                    .flat_map(|r| unhex(r[1].as_str().unwrap()))
                    .collect(),
                None => unhex(str_of(step, "bytes")),
            };
            let snapshot = str_of(step, "kind") == "snapshot";
            let before = tree.clone();
            match (apply(&mut tree, snapshot, &bytes), step.get("error")) {
                (Ok(()), None) => {}
                (Err(e), Some(expected)) => {
                    assert_eq!(
                        e.offset as u64,
                        expected["offset"].as_u64().unwrap(),
                        "{file}: {name}"
                    );
                    assert_eq!(e.kind.code(), str_of(expected, "code"), "{file}: {name}");
                    assert_eq!(tree, before, "{file}: {name}: the tree is unchanged");
                    let same = tree.templates().eq(before.templates());
                    assert!(same, "{file}: {name}: and so are its templates");
                    refusals += 1;
                }
                (r, expected) => panic!("{file}: {name}: {r:?}, expected {expected:?}"),
            }
            let dump: Vec<&str> = step["dump"]
                .as_array()
                .unwrap()
                .iter()
                .map(|l| l.as_str().unwrap())
                .collect();
            assert_eq!(
                tree.dump().lines().collect::<Vec<_>>(),
                dump,
                "{file}: {name}"
            );
            if step.get("canonical").and_then(Json::as_bool) == Some(true) {
                assert_eq!(tree.snapshot(), bytes, "{file}: {name}: the one encoding");
            }
        }
    }
    assert!(refusals >= 20, "{refusals}");
}

#[test]
fn a_producer_given_the_same_pages_writes_the_same_bytes() {
    let mut steps = 0;
    for (file, v) in vector_files() {
        let Some(all) = v["steps"].as_array() else {
            continue;
        };
        let mut producer = Producer::for_level(Limits::DEFAULT, template::LEVEL);
        let mut tree = Tree::new();
        for step in all.iter().filter(|step| step["produced"] == true) {
            let name = str_of(step, "name");
            let records = step["records"].as_array().unwrap();
            let bytes: Vec<u8> = records
                .iter()
                .flat_map(|r| unhex(r[1].as_str().unwrap()))
                .collect();
            let snapshot = str_of(step, "kind") == "snapshot";
            apply(&mut tree, snapshot, &bytes).unwrap();
            if snapshot {
                producer.resync();
            }
            let page = Desc::of_tree(&tree).unwrap();
            let sent = producer.render(&page).unwrap();
            assert_eq!(sent.encode(), bytes, "{file}: {name}");
            steps += 1;
        }
    }
    assert!(steps >= 10, "{steps}");
}

#[test]
fn events_encode_and_decode() {
    for (file, v) in vector_files() {
        let Some(events) = v["events"].as_array() else {
            continue;
        };
        for e in events {
            let timer = e["timer"].as_u64().map(|n| u32::try_from(n).unwrap());
            if let Some(timer) = timer.and_then(std::num::NonZeroU32::new) {
                let bytes = unhex(str_of(e, "bytes"));
                let event = [Event::Timer { timer }];
                assert_eq!(encode_events(&event), bytes, "{file}");
                assert_eq!(decode_events(&bytes, &Limits::default()).unwrap(), event);
                continue;
            }
            let node = NodeId::new(u32::try_from(e["node"].as_u64().unwrap()).unwrap()).unwrap();
            let edits = || u32::try_from(e["edits"].as_u64().unwrap()).unwrap();
            let event = match str_of(e, "event") {
                "click" => Event::Click { node },
                "value" => Event::Value {
                    node,
                    edits: edits(),
                    value: str_of(e, "value").to_owned(),
                },
                "change" => Event::Change {
                    node,
                    edits: edits(),
                    value: state_of(&e["state"]),
                },
                "submit" => Event::Submit {
                    node,
                    fields: e["fields"]
                        .as_array()
                        .unwrap()
                        .iter()
                        .map(|f| Field {
                            node: NodeId::new(u32::try_from(f["node"].as_u64().unwrap()).unwrap())
                                .unwrap(),
                            name: str_of(f, "name").to_owned(),
                            edits: u32::try_from(f["edits"].as_u64().unwrap()).unwrap(),
                            value: state_of(&f["state"]),
                        })
                        .collect(),
                },
                "viewport" => {
                    let row = |key: &str| u32::try_from(e[key].as_u64().unwrap()).unwrap();
                    let (first, last) = (row("first"), row("last"));
                    Event::Viewport {
                        node,
                        rows: RowRange { first, last },
                    }
                }
                other => Event::Unknown {
                    tag: other.strip_prefix('?').unwrap().parse().unwrap(),
                    node,
                    payload: unhex(str_of(e, "rest")),
                },
            };
            let bytes = unhex(str_of(e, "bytes"));
            assert_eq!(encode_events(std::slice::from_ref(&event)), bytes, "{file}");
            assert_eq!(
                decode_events(&bytes, &Limits::default()).unwrap(),
                [event],
                "{file}"
            );
        }
    }
}
