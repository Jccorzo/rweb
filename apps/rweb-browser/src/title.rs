//! What a tab is called: the title its page gives itself, or its first large heading, or else where the
//! page is. All of it is a page's to choose, so whoever shows it does so as
//! [`BrowserTab::title`](crate::tab::BrowserTab::title) has it: one short line, beside signs that are the
//! browser's.

use rweb::data::PageData;
use rweb::doc::{DocBlock, Document, InlineSpan};
use rweb_view::{Element, NodeKind, Tree, text};

use crate::address::Address;
use crate::ai::shortened;
use crate::tab::said_in_a_row;

/// The most bytes of the path in what a page is called by its address.
const MAX_PATH_BYTES: usize = 100;

/// What the page of `data` calls itself: a document's title, or else its first heading of the first level.
/// A scene has none.
pub fn of_data(data: &PageData) -> Option<String> {
    match data {
        PageData::Document(document) => of_document(document),
        PageData::Scene(_) => None,
    }
}

fn of_document(document: &Document) -> Option<String> {
    let title = document.title.as_ref().filter(|t| !t.trim().is_empty());
    title.cloned().or_else(|| {
        document.blocks.iter().find_map(|block| match block {
            DocBlock::Heading { level: 1, spans } => Some(words(spans)),
            _ => None,
        })
    })
}

/// The text of `spans`, one after the other.
fn words(spans: &[InlineSpan]) -> String {
    let of_one = |span: &InlineSpan| match span {
        InlineSpan::Text(text) | InlineSpan::Code(text) => text.clone(),
        InlineSpan::Emphasis(spans)
        | InlineSpan::Strong(spans)
        | InlineSpan::Strikethrough(spans)
        | InlineSpan::Link { spans, .. } => words(spans),
        InlineSpan::LineBreak => " ".into(),
    };
    spans.iter().map(of_one).collect()
}

/// What the interactive page `tree` calls itself: its first heading of the first level.
pub fn of_tree(tree: &Tree) -> Option<String> {
    let is_title = |node: &rweb_view::Node| {
        node.kind() == NodeKind::Known(Element::Heading) && node.props().heading_level() == Some(1)
    };
    let (heading, ..) = tree.walk().find(|(_, node, _)| is_title(node))?;
    let runs = text::runs(tree, heading).into_iter();
    Some(runs.map(|(_, text)| text).collect())
}

/// What a page at `address` is called that does not say: the last two parts of its path, and the host
/// (`host` is it as it is shown) behind them, or the host alone. Not what an address asks for behind its
/// path, which can hold what nobody but the user is to see.
pub fn of_address(address: &Address, host: &str) -> String {
    match of_path(address) {
        None => host.to_owned(),
        // The host is there whatever the path is.
        Some(path) => format!("{path} · {host}"),
    }
}

/// The same without the host: `None` where the path has no parts.
pub fn of_path(address: &Address) -> Option<String> {
    let parts = parts(address);
    let last = &parts[parts.len().saturating_sub(2)..];
    (!last.is_empty()).then(|| shortened(&last.join("/"), MAX_PATH_BYTES))
}

/// The last part of the path of `address`, if there is one, as it can be said behind a title. It is a site's
/// to choose, as the title is.
pub fn end_of(address: &Address) -> Option<String> {
    let last = shortened(&said_in_a_row(parts(address).pop()?), MAX_PATH_BYTES);
    Some(last).filter(|last| !last.is_empty())
}

/// `titles` with the pages they are of, where some are the same: such ones have the last part of the path
/// of their page behind them, where it has one.
pub fn told_apart(titles: &mut [(String, Option<&Address>)]) {
    let mut same = std::collections::BTreeMap::new();
    for (title, _) in titles.iter() {
        *same.entry(title.clone()).or_insert(0) += 1;
    }
    for (title, address) in titles {
        if same[title] > 1
            && let Some(last) = address.and_then(end_of)
        {
            *title = format!("{title} · {last}");
        }
    }
}

/// The parts of the path of `address`.
fn parts(address: &Address) -> Vec<&str> {
    let path = address.path.split(['?', '#']).next().unwrap_or_default();
    path.split('/').filter(|part| !part.is_empty()).collect()
}

#[cfg(test)]
mod tests {
    use rweb::scene::{Camera3d, Scene3dDesc};

    use super::*;

    #[test]
    fn a_document_is_called_what_it_says_or_as_its_first_large_heading() {
        let of = |document: Document| of_data(&PageData::Document(document));
        let link = InlineSpan::link("/x", "forty");
        let heading = DocBlock::Heading {
            level: 1,
            spans: vec![
                InlineSpan::text("Order "),
                InlineSpan::Strong(vec![link]),
                InlineSpan::LineBreak,
                InlineSpan::Code("two".into()),
            ],
        };
        let blocks = [DocBlock::heading(2, "Before it"), heading];
        let document = Document::new().blocks(blocks);
        assert_eq!(of(document.clone()).as_deref(), Some("Order forty two"));
        assert_eq!(of(document.clone().title("Hats")).as_deref(), Some("Hats"));
        assert_eq!(of(document.title(" ")).as_deref(), Some("Order forty two"));
        let without = Document::new().block(DocBlock::heading(2, "Small"));
        assert_eq!(of(without), None);
        let scene = Scene3dDesc::new(Camera3d::perspective(45.0));
        assert_eq!(of_data(&PageData::Scene(Box::new(scene))), None);
    }

    #[test]
    fn an_interactive_page_is_called_as_its_first_large_heading() {
        let of = |ops: &str| {
            let mut tree = Tree::new();
            let batch = rweb_view::encode(&rweb_view::parse_ops(ops).unwrap());
            tree.apply_snapshot(&batch, &rweb_view::Limits::DEFAULT)
                .unwrap();
            of_tree(&tree)
        };
        let headings = "create 1 box\ncreate 2 heading\nset 2 heading_level=2\ncreate 3 text\ntext 3 \"Small\"\n\
                        insert 2 0 3\ninsert 1 0 2\ncreate 4 heading\nset 4 heading_level=1\ncreate 5 text\n\
                        text 5 \"All  \"\ncreate 6 text\ntext 6 \"hats\"\ninsert 4 0 5\ninsert 4 1 6\ninsert 1 1 4\nroot 1";
        assert_eq!(of(headings).as_deref(), Some("All hats"));
        assert_eq!(of("create 1 box\nroot 1"), None);
    }

    fn at(url: &str) -> Address {
        Address::parse(url).unwrap()
    }

    #[test]
    fn a_page_that_does_not_say_is_called_by_where_it_is() {
        let of = |url| of_address(&at(url), "a.test");
        assert_eq!(of("https://a.test/"), "a.test");
        assert_eq!(of("https://a.test/?token=1"), "a.test");
        assert_eq!(of("https://a.test/orders"), "orders · a.test");
        assert_eq!(
            of("https://a.test/shop/orders/42/?token=1#x"),
            "orders/42 · a.test"
        );
    }

    #[test]
    fn titles_that_are_the_same_are_told_apart_by_the_end_of_the_path() {
        let [one, two, root] =
            ["/orders/1", "/orders/2", "/"].map(|p| at(&format!("https://a.test{p}")));
        let mut titles = vec![
            ("Order".to_owned(), Some(&one)),
            ("New tab".to_owned(), None),
            ("Order".to_owned(), Some(&two)),
            ("Hats".to_owned(), Some(&two)),
            ("Order".to_owned(), Some(&root)),
            ("New tab".to_owned(), None),
        ];
        told_apart(&mut titles);
        let titles: Vec<&str> = titles.iter().map(|(title, _)| title.as_str()).collect();
        let expected = [
            "Order · 1",
            "New tab",
            "Order · 2",
            "Hats",
            "Order",
            "New tab",
        ];
        assert_eq!(titles, expected);
    }
}
