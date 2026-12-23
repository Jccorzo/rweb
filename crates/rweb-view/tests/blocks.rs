//! Text to read (`docs/VIEW.md`, section 19): what its blocks may hold, the bounds on them, what
//! an older reader shows, and what they are in HTML.

use std::sync::LazyLock;

use rweb_view::{
    Element, ErrorKind, Limits, NodeId, NodeKind, Op, Prop, PropEntry, Tree, encode, html,
    parse_ops,
};

/// An article with one of every block and every style of a run.
const PAGE: &str = "\
create 1 article fallback=box
set 1 title=\"Tea\"
root 1
create 2 heading fallback=box
set 2 heading_level=1
insert 1 0 2
create 3 text
text 3 \"Tea\"
insert 2 0 3
create 4 paragraph fallback=box
set 4 as_written=true
insert 1 1 4
create 5 text
text 5 \"One  \\ntwo \"
insert 4 0 5
create 6 struck fallback=text
set 6 bold=true
text 6 \"three\"
insert 4 1 6
create 7 link fallback=text
set 7 href=\"/tea\" italic=true monospace=true strikethrough=true
text 7 \"four\"
insert 4 2 7
create 10 item_list fallback=box
set 10 list_start=3
insert 1 2 10
create 11 item fallback=box
insert 10 0 11
create 12 paragraph fallback=box
insert 11 0 12
create 13 text
text 13 \"Boil\"
insert 12 0 13
create 14 item_list fallback=box
insert 11 1 14
create 15 item fallback=box
insert 14 0 15
create 16 text
text 16 \"the water\"
insert 15 0 16
create 20 quote fallback=box
insert 1 3 20
create 21 paragraph fallback=box
insert 20 0 21
create 22 text
text 22 \"Quoted\"
insert 21 0 22
create 25 code_block fallback=text
set 25 language=\"rust\"
text 25 \"fn a() {\\n    b < c\\n}\"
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
text 33 \"Leaf\"
insert 32 0 33
create 34 table_row fallback=box
insert 30 1 34
create 35 table_cell fallback=box
set 35 text_align=right
insert 34 0 35
create 36 text
text 36 \"Oolong\"
insert 35 0 36
create 37 table_cell fallback=box
insert 34 1 37
create 40 rule fallback=box
insert 1 6 40
create 45 figure fallback=box
insert 1 7 45
create 46 picture fallback=text
set 46 src=\"/tea.png\"
text 46 \"A cup\"
insert 45 0 46
create 47 paragraph fallback=box
insert 45 1 47
create 48 text
text 48 \"The cup\"
insert 47 0 48";

fn id(n: u32) -> NodeId {
    NodeId::new(n).unwrap()
}

fn bytes(ops: &str) -> Vec<u8> {
    encode(&parse_ops(ops).unwrap())
}

fn page() -> Tree {
    static PAGE_TREE: LazyLock<Tree> = LazyLock::new(|| {
        let mut t = Tree::new();
        t.apply_snapshot(&bytes(PAGE), &Limits::DEFAULT).unwrap();
        t
    });
    PAGE_TREE.clone()
}

/// The page with much after it, so that a patch is a small part of the tree.
fn long_page() -> Tree {
    static LONG_TREE: LazyLock<Tree> = LazyLock::new(|| {
        let mut t = page();
        let mut ops = String::from("create 1000 box\ninsert 1 8 1000\n");
        for i in 1..=6000 {
            ops += &format!("create {0} text\ninsert 1000 0 {0}\n", 1000 + i);
        }
        t.apply_patch(&bytes(&ops), &Limits::DEFAULT).unwrap();
        t
    });
    LONG_TREE.clone()
}

/// Applies patch `ops` to the page: a refused one leaves it as it was. A reader looks at the
/// whole tree or only at what changed; either way it says the same.
fn patch_within(ops: &str, limits: &Limits) -> Result<Tree, ErrorKind> {
    let apply = |before: Tree| {
        let mut t = before.clone();
        match t.apply_patch(&bytes(ops), limits) {
            Ok(_) => Ok(t),
            Err(e) => {
                assert_eq!(t, before, "a refused batch changes nothing");
                Err(e.kind)
            }
        }
    };
    let result = apply(page());
    assert_eq!(
        apply(long_page()).map(|_| ()),
        result.clone().map(|_| ()),
        "in a long page: {ops}"
    );
    result
}

fn patch(ops: &str) -> Result<Tree, ErrorKind> {
    patch_within(ops, &Limits::DEFAULT)
}

fn limits(f: impl Fn(&mut Limits)) -> Limits {
    let mut l = Limits::DEFAULT;
    f(&mut l);
    l
}

fn misplaced(ops: &str, node: u32) {
    assert_eq!(patch(ops), Err(ErrorKind::Misplaced(id(node))), "{ops}");
}

#[test]
fn an_item_a_row_and_a_cell_are_only_in_what_holds_them() {
    for (element, homes) in [
        ("item fallback=box", [10, 14]),
        ("table_row fallback=box", [30, 30]),
        ("table_cell fallback=box", [31, 34]),
        // One this reader draws as an item is one.
        ("?1040 fallback=item", [10, 14]),
    ] {
        for into in [1, 10, 11, 14, 15, 20, 30, 31, 34, 35, 45] {
            let ops = format!("create 60 {element}\ninsert {into} 0 60");
            // A row before the header makes the header the second one.
            if homes.contains(&into) && into != 30 {
                patch(&ops).unwrap();
            } else if into == 30 && element.starts_with("table_row") {
                misplaced(&ops, 31);
            } else {
                misplaced(&ops, 60);
            }
        }
    }
    // They hold nothing else.
    for into in [10, 30, 34] {
        for other in ["text", "box", "paragraph fallback=box", "?1040"] {
            let at = u32::from(into == 30);
            misplaced(&format!("create 60 {other}\ninsert {into} {at} 60"), 60);
        }
    }
    // Moved, too.
    misplaced("insert 1 0 11", 11);
    misplaced("insert 10 0 12", 12);
    patch("insert 14 0 11\nremove 10").unwrap_err();
    patch("insert 10 0 15").unwrap();
}

#[test]
fn only_a_table_s_first_row_is_its_header() {
    misplaced("set 34 header_row=true", 34);
    misplaced("insert 30 0 34", 31);
    patch("set 34 header_row=false").unwrap();
    patch("insert 30 0 34\nclear 31 header_row").unwrap();
    patch("remove 31\nset 34 header_row=true").unwrap();
    let row = "create 60 table_row fallback=box\nset 60 header_row=true\n";
    misplaced(&format!("{row}insert 30 2 60"), 60);
    patch(&format!("{row}insert 30 0 60\nset 31 header_row=false")).unwrap();
}

#[test]
fn a_rule_holds_nothing() {
    misplaced("create 60 text\ninsert 40 0 60", 60);
    misplaced("insert 40 0 20", 20);
}

#[test]
fn nothing_in_an_article_is_acted_on_but_its_links() {
    for (element, set) in [
        ("button fallback=box", ""),
        ("form fallback=box", ""),
        ("text_input fallback=text", ""),
        ("checkbox fallback=box", ""),
        ("select fallback=box", "set 60 name=\"a\"\n"),
        ("link_box fallback=box", "set 60 href=\"/a\"\n"),
        ("scroll fallback=box", ""),
        ("list fallback=box", "set 60 total_rows=0 row_height=9\n"),
        ("article fallback=box", ""),
        ("?1040 fallback=button", ""),
        ("box", "set 60 clickable=true\n"),
    ] {
        for into in [1, 15, 20, 35, 45] {
            misplaced(&format!("create 60 {element}\n{set}insert {into} 0 60"), 60);
        }
        // Around one, or beside one, it is where it may be.
        if element.starts_with("scroll") || element == "box" {
            patch(&format!("create 60 {element}\n{set}root 60\ninsert 60 0 1")).unwrap();
        }
    }
    // A box is its children, and stays one.
    let boxed = patch("create 60 box\ninsert 1 0 60\ninsert 60 0 20");
    assert!(boxed.is_ok());
    misplaced(
        "create 60 box\ninsert 1 0 60\ncreate 61 button fallback=box\ninsert 60 0 61",
        61,
    );
    let mut t = long_page();
    t.apply_patch(&bytes("create 60 box\ninsert 20 0 60"), &Limits::DEFAULT)
        .unwrap();
    let e = t
        .apply_patch(&bytes("set 60 clickable=true"), &Limits::DEFAULT)
        .unwrap_err();
    assert_eq!(e.kind, ErrorKind::Misplaced(id(60)));
}

#[test]
fn the_bounds_on_blocks_hold_exactly() {
    // The page's deepest is a list in a list; a quote in it is the third.
    let deeper = "create 60 quote fallback=box\ninsert 15 0 60";
    patch_within(deeper, &limits(|l| l.max_block_depth = 3)).unwrap();
    assert_eq!(
        patch_within(deeper, &limits(|l| l.max_block_depth = 2)),
        Err(ErrorKind::BlocksTooDeep {
            node: id(60),
            limit: 2
        })
    );
    // Moved in one piece, what is inside counts from where it is now.
    assert_eq!(
        patch_within("insert 20 0 10", &limits(|l| l.max_block_depth = 2)),
        Err(ErrorKind::BlocksTooDeep {
            node: id(14),
            limit: 2
        })
    );
    let row = "create 60 table_row fallback=box\ninsert 30 2 60";
    patch_within(row, &limits(|l| l.max_table_rows = 3)).unwrap();
    assert_eq!(
        patch_within(row, &limits(|l| l.max_table_rows = 2)),
        Err(ErrorKind::TooManyTableRows {
            node: id(30),
            limit: 2
        })
    );
    let cell = "create 60 table_cell fallback=box\ninsert 34 2 60";
    patch_within(cell, &limits(|l| l.max_table_columns = 3)).unwrap();
    assert_eq!(
        patch_within(cell, &limits(|l| l.max_table_columns = 2)),
        Err(ErrorKind::TooManyColumns {
            node: id(34),
            limit: 2
        })
    );
    // An article's pictures are counted with a page's images.
    let picture = "create 60 picture fallback=text\ninsert 1 0 60";
    patch_within(picture, &limits(|l| l.max_images = 2)).unwrap();
    assert_eq!(
        patch_within(picture, &limits(|l| l.max_images = 1)),
        Err(ErrorKind::TooManyImages {
            images: 2,
            limit: 1
        })
    );
}

/// The page as a reader of the level before reads it.
fn older() -> Tree {
    let from = Element::Article.level();
    let ops: Vec<Op> = page()
        .snapshot_ops()
        .into_iter()
        .map(|op| match op {
            Op::Create {
                id,
                element,
                fallback,
            } if Element::from_tag(element).is_some_and(|e| e.level() == from) => Op::Create {
                id,
                element: element + 1000,
                fallback,
            },
            Op::Set { id, props } => Op::Set {
                id,
                props: props
                    .into_iter()
                    .filter(|p| !matches!(p, PropEntry::Value(prop, _) if prop.level() == from))
                    .collect(),
            },
            op => op,
        })
        .collect();
    let mut older = Tree::new();
    older
        .apply_snapshot(&encode(&ops), &Limits::DEFAULT)
        .unwrap();
    older
}

#[test]
fn an_article_may_be_in_a_dialog_and_none_in_an_article() {
    let over = |element: &str, id: u32| {
        format!("create {id} {element} fallback=box\nset {id} key=\"over\"\n")
    };
    let opener = "create 61 disclosure fallback=box\nset 61 toggles=\"over\"\n";
    for element in ["dialog", "popover", "menu"] {
        // What is read holds nothing that is shown over it, nor what opens it, at any depth. Of two
        // nodes that are misplaced the one that comes first is named.
        let ops = over(element, 60) + opener;
        misplaced(&format!("{ops}insert 1 0 60\ninsert 1 1 61"), 60);
        misplaced(&format!("{ops}insert 20 0 61\ninsert 20 1 60"), 61);
        // Beside what opens it one holds an article, whose links are used as anywhere.
        let page = format!(
            "create 100 box\nroot 100\n{ops}insert 100 0 61\ninsert 100 1 60\n\
             create 101 article fallback=box\ninsert 60 0 101\n\
             create 102 paragraph fallback=box\ninsert 101 0 102\n\
             create 103 link fallback=text\nset 103 href=\"/tea\" tooltip=\"Tea\"\n\
             text 103 \"tea\"\ninsert 102 0 103"
        );
        let mut t = Tree::new();
        t.apply_snapshot(&bytes(&page), &Limits::DEFAULT)
            .unwrap_or_else(|e| panic!("{element}: {e}"));
        // A tooltip is of what the user presses: on a link in a text it says nothing.
        let link = t.get(id(103)).unwrap();
        assert_eq!(rweb_view::overlay::tooltip(link.kind(), link.props()), None);
    }
    // One in the page opens beside a block of an article, which has a box as any node has.
    let page = "create 100 box\nroot 100\n\
         create 61 disclosure fallback=box\nset 61 toggles=\"over\"\ninsert 100 0 61\n\
         create 60 popover fallback=box\nset 60 key=\"over\" anchor=\"block\"\ninsert 100 1 60\n\
         create 101 article fallback=box\ninsert 100 2 101\n\
         create 102 rule fallback=box\nset 102 key=\"block\"\ninsert 101 0 102";
    Tree::new()
        .apply_snapshot(&bytes(page), &Limits::DEFAULT)
        .unwrap();
}

#[test]
fn an_older_reader_shows_all_of_the_text_in_its_order() {
    let (new, older) = (page(), older());
    let texts = |t: &Tree| -> Vec<String> {
        t.walk()
            .filter_map(|(_, n, _)| n.text().map(str::to_owned))
            .collect()
    };
    assert_eq!(texts(&older), texts(&new));
    let mut seen = Vec::new();
    for (node, n, _) in new.walk() {
        let NodeKind::Known(e) = n.kind() else {
            panic!("{node}")
        };
        if e.level() == Element::Article.level() {
            seen.push(e);
            assert_eq!(older.get(node).unwrap().kind().drawn(), e.fallback());
        }
    }
    // Each new element is on the page.
    for e in Element::ALL {
        assert!(
            e.tag() < Element::Article.tag() || seen.contains(&e),
            "{e:?}"
        );
    }
    // A run is a run to it: the words of a paragraph follow each other.
    assert!(html::tree(&older).contains(
        "<p data-rweb-node=\"4\" class=\"rweb-text\" style=\"margin:0;\">One  \ntwo three\
         <a data-rweb-node=\"7\" class=\"rweb-link\" href=\"/tea\">four</a></p>"
    ));
}

#[test]
fn an_article_is_the_platform_s_own_elements() {
    let flex = "display:flex;flex-direction:column;gap:12px;";
    assert_eq!(
        html::tree(&page()),
        format!(
            "<article data-rweb-node=\"1\" class=\"rweb-article\" style=\"{flex}\">\
             <h1 data-rweb-node=\"2\" class=\"rweb-heading\" style=\"margin:0;\">Tea</h1>\
             <p data-rweb-node=\"4\" class=\"rweb-text\" style=\"margin:0;white-space:pre-wrap;\">\
             One  \ntwo <s data-rweb-node=\"6\" style=\"font-weight:700;\">three</s>\
             <a data-rweb-node=\"7\" class=\"rweb-link\" style=\"font-style:italic;\
             font-family:monospace;text-decoration:underline line-through;\" href=\"/tea\">four</a></p>\
             <ol data-rweb-node=\"10\" class=\"rweb-items\" style=\"margin:0;\" start=\"3\">\
             <li data-rweb-node=\"11\" class=\"rweb-item\">\
             <p data-rweb-node=\"12\" class=\"rweb-text\" style=\"margin:0;\">Boil</p>\
             <ul data-rweb-node=\"14\" class=\"rweb-items\" style=\"margin:0;\">\
             <li data-rweb-node=\"15\" class=\"rweb-item\">the water</li></ul></li></ol>\
             <blockquote data-rweb-node=\"20\" class=\"rweb-quote\" \
             style=\"margin:0;padding-left:16px;border-left:3px solid;{flex}\">\
             <p data-rweb-node=\"21\" class=\"rweb-text\" style=\"margin:0;\">Quoted</p></blockquote>\
             <pre data-rweb-node=\"25\" class=\"rweb-code\" style=\"margin:0;overflow:auto;\">\
             <code class=\"language-rust\">fn a() {{\n    b &lt; c\n}}</code></pre>\
             <table data-rweb-node=\"30\" class=\"rweb-table\" style=\"border-collapse:collapse;\">\
             <tbody><tr data-rweb-node=\"31\" class=\"rweb-table-row\">\
             <th data-rweb-node=\"32\" class=\"rweb-cell\" \
             style=\"padding:4px 8px;text-align:right;\" scope=\"col\">Leaf</th></tr>\
             <tr data-rweb-node=\"34\" class=\"rweb-table-row\">\
             <td data-rweb-node=\"35\" class=\"rweb-cell\" \
             style=\"padding:4px 8px;text-align:right;\">Oolong</td>\
             <td data-rweb-node=\"37\" class=\"rweb-cell\" style=\"padding:4px 8px;\"></td></tr>\
             </tbody></table>\
             <hr data-rweb-node=\"40\" class=\"rweb-rule\" style=\"margin:0;\">\
             <figure data-rweb-node=\"45\" class=\"rweb-figure\" style=\"margin:0;\">\
             <img data-rweb-node=\"46\" class=\"rweb-picture\" \
             style=\"display:block;max-width:100%;\" src=\"/tea.png\" alt=\"A cup\">\
             <figcaption data-rweb-node=\"47\" class=\"rweb-text\" style=\"margin:0;\">The cup\
             </figcaption></figure></article>"
        )
    );
    // Every attribute is one of the fixed lists, in its order.
    let t = page();
    for (node, _, _) in t.walk() {
        let Some(shape) = html::shape(&t, node) else {
            continue;
        };
        let at = |n: &str| html::ATTRIBUTES.iter().position(|a| *a == n).unwrap();
        assert!(
            shape.attrs.iter().map(|(n, _)| at(n)).is_sorted(),
            "{shape:?}"
        );
        for (n, _) in shape.inner.iter().flat_map(|i| &i.attrs) {
            assert!(html::INNER_ATTRIBUTES.contains(n), "{shape:?}");
        }
    }
}

#[test]
fn the_element_that_holds_an_element_s_children_is_told_by_its_tag() {
    let page = page();
    let mut inner = 0;
    for (id, _, _) in page.walk() {
        let Some(shape) = html::shape(&page, id) else {
            continue;
        };
        let held = shape.inner.as_ref().map(|i| i.tag);
        assert_eq!(html::inner_tag(shape.tag), held, "{}", shape.tag);
        inner += usize::from(held.is_some());
    }
    assert_eq!(inner, 2, "the code and the table");
}

#[test]
fn a_change_names_every_attribute_and_tag_it_changes() {
    let before = page();
    let shape = |t: &Tree, n: u32| html::shape(t, id(n)).unwrap();
    for (ops, node, prop) in [
        ("set 10 list_start=4", 10, Prop::ListStart),
        ("clear 10 list_start", 10, Prop::ListStart),
        ("set 1 title=\"x\"", 1, Prop::Title),
        ("set 37 text_align=center", 37, Prop::TextAlign),
        ("clear 4 as_written", 4, Prop::AsWritten),
        ("clear 6 bold", 6, Prop::Bold),
        ("clear 7 italic", 7, Prop::Italic),
        ("clear 7 monospace", 7, Prop::Monospace),
        ("clear 7 strikethrough", 7, Prop::Strikethrough),
        ("set 46 src=\"/x\"", 46, Prop::Src),
        ("set 31 header_row=false", 31, Prop::HeaderRow),
        ("set 25 language=\"c\"", 25, Prop::Language),
    ] {
        let after = patch(ops).unwrap();
        let (a, b) = (shape(&before, node), shape(&after, node));
        for name in html::ATTRIBUTES {
            let of = |s: &html::Shape| s.attrs.iter().find(|(n, _)| *n == name).cloned();
            if of(&a) != of(&b) {
                assert!(html::affected(prop).contains(&name), "{ops}: {name}");
            }
        }
        if a.inner != b.inner {
            assert!(html::affected(prop).contains(&"class"), "{ops}");
        }
        if a.tag != b.tag {
            assert!(html::retags(prop), "{ops}");
        }
    }
    // A header's cells are the elements that say so.
    let after = patch("set 31 header_row=false").unwrap();
    assert!(html::retags_children(Prop::HeaderRow));
    assert_eq!(
        (shape(&before, 32).tag, shape(&after, 32).tag),
        ("th", "td")
    );
    // And what a node is in says what it is.
    let after = patch("insert 45 0 12\ninsert 34 0 32").unwrap();
    for (n, tags) in [(12, ("p", "figcaption")), (32, ("th", "td"))] {
        assert_eq!((shape(&before, n).tag, shape(&after, n).tag), tags);
        let element = before.get(id(n)).unwrap().kind().drawn();
        assert!(html::tag_by_parent(element), "{n}");
    }
}
