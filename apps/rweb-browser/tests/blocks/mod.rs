//! The blocks of a text (`docs/VIEW.md`, section 19) in an interactive page, in the window: a table
//! whose cells and rows are nodes as any other, which something may be beside and a disclosure hides.

use gpui_kit::Pixels;
use rweb_view::guest::section::{Description, NAME};

use super::*;

/// The page: an article with a table, what opens a popover beside one of its cells, and what
/// shows and hides one of its rows and a cell of another.
const PAGE: &str = "create 1 box
root 1
create 2 disclosure fallback=box
set 2 key=\"open\" toggles=\"over\"
insert 1 0 2
create 3 popover fallback=box
set 3 key=\"over\" anchor=\"right\"
insert 1 1 3
create 4 text
text 4 \"In the cell\"
insert 3 0 4
create 5 disclosure fallback=box
set 5 key=\"rows\" toggles=\"more\"
insert 1 2 5
create 6 disclosure fallback=box
set 6 key=\"cells\" toggles=\"note\"
insert 1 3 6
create 10 article fallback=box
insert 1 4 10
create 11 table fallback=box
insert 10 0 11
create 12 table_row fallback=box
set 12 key=\"head\" header_row=true
insert 11 0 12
create 13 table_cell fallback=box
set 13 key=\"left\"
insert 12 0 13
create 14 text
text 14 \"Leaf\"
insert 13 0 14
create 15 table_cell fallback=box
set 15 key=\"note\"
insert 12 1 15
create 16 text
text 16 \"Note\"
insert 15 0 16
create 17 table_row fallback=box
insert 11 1 17
create 18 table_cell fallback=box
set 18 key=\"right\" text_align=right
insert 17 0 18
create 19 text
text 19 \"Oolong\"
insert 18 0 19
create 20 table_row fallback=box
set 20 key=\"more\"
insert 11 2 20
create 21 table_cell fallback=box
insert 20 0 21
create 22 text
text 22 \"Assam\"
insert 21 0 22";

fn leb(out: &mut Vec<u8>, mut n: usize) {
    while n > 0x7f {
        out.push((n & 0x7f) as u8 | 0x80);
        n >>= 7;
    }
    out.push(n as u8);
}

/// A module whose page of route `route` is `ops`, and which does nothing more.
pub(super) fn module(route: &str, ops: &str) -> Vec<u8> {
    let batch = rweb_view::encode(&rweb_view::parse_ops(ops).unwrap());
    // A snapshot's record: its tag, its length and the batch.
    let mut record = vec![0x02];
    leb(&mut record, batch.len());
    record.extend_from_slice(&batch);
    let size = record.len();
    // What it is given goes behind that.
    let (pages, free) = (size / 0x1_0000 + 2, (size / 0x1_0000 + 1) * 0x1_0000);
    let record: String = record.iter().map(|b| format!("\\{b:02x}")).collect();
    let mut bytes = wat::parse_str(format!(
        r#"(module
  (import "rweb" "output" (func $output (param i32 i32)))
  (memory (export "memory") {pages})
  (data (i32.const 0) "{record}")
  (func (export "rweb_alloc") (param i32) (result i32) (i32.const {free}))
  (func (export "rweb_start") (param i32 i32) (result i32)
    (call $output (i32.const 0) (i32.const {size})) (i32.const 0))
  (func (export "rweb_input") (param i32 i32) (result i32) (i32.const 0)))"#
    ))
    .unwrap();
    let mut section = Vec::new();
    leb(&mut section, NAME.len());
    section.extend_from_slice(NAME.as_bytes());
    section.extend(
        Description {
            contract: rweb_view::guest::CONTRACT,
            level: Some(rweb_view::vocab::LEVEL),
            routes: vec![route.into()],
            build: None,
        }
        .encode(),
    );
    bytes.push(0);
    leb(&mut bytes, section.len());
    bytes.extend(section);
    bytes
}

/// Where the page's element `id` is, when it is drawn.
fn at(h: &Harness, cx: &mut TestAppContext, id: &'static str) -> Option<Bounds<Pixels>> {
    // What is beside something is where the frame before had that.
    h.frame(cx, |_, _| ());
    h.frame(cx, |w, _| {
        let found = w.within("page").try_find(id);
        found.map(|e| e.bounds())
    })
}

#[gpui_kit::test]
async fn a_table_s_rows_and_cells_are_hidden_and_have_things_beside_them(cx: &mut TestAppContext) {
    let server = scripted::Server::default();
    let h = open(cx, Rc::new(server.clone()));
    let bytes = module("/teas", PAGE);
    server.answer(
        "/teas",
        scripted::Answer::frames(&fixture::stream_of(&bytes, "/teas", CapabilityMask::EMPTY)),
    );
    fixture::serve_bytes(&server, &bytes);
    go(&h, cx, "/teas");
    h.ready(cx).await;

    // A cell's words are at the side it says, in columns of one width.
    let near = |a: Pixels, b: Pixels| (a - b).abs() <= px(1.);
    let (left, right) = (at(&h, cx, "left").unwrap(), at(&h, cx, "right").unwrap());
    assert!(near(left.right(), right.right()), "{left:?} {right:?}");
    assert!(right.left() > left.left() + px(8.), "{left:?} {right:?}");

    // A disclosure hides a row, and a cell of one.
    for (opener, target) in [("rows", "more"), ("cells", "note")] {
        assert_eq!(at(&h, cx, target), None, "{target} is closed");
        h.click(cx, opener);
        assert!(at(&h, cx, target).is_some(), "{target} is open");
        h.click(cx, opener);
        assert_eq!(at(&h, cx, target), None, "{target} is closed again");
    }

    // A popover is beside the cell it names.
    assert_eq!(at(&h, cx, "over"), None);
    h.click(cx, "open");
    let over = at(&h, cx, "over").expect("it is beside the cell");
    assert!(near(over.top(), right.bottom()), "{over:?} {right:?}");
}
