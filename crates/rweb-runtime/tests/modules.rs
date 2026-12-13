//! Page code split over modules: calls, methods and associated functions across modules run the
//! page's own declarations, never a host function that happens to end in the same name.

mod support;

use std::rc::Rc;

use rweb::doc::{DocBlock, Document};
use rweb_runtime::tab::{PageOutput, View};
use rweb_runtime::tree::TreeElement;
use rweb_runtime::{DefaultEmbedder, Runtime, RuntimeLimits};
use support::*;

const MODELS: &str = "\
pub struct Order { pub id: u64, pub lines: Vec<u64> }
// item
impl Order {
    pub fn new(id: u64) -> Order { Order { id, lines: Vec::new() } }
    pub fn add(&mut self, cents: u64) { self.lines.push(cents); }
    pub fn total(&self) -> u64 {
        let mut t = 0;
        for c in &self.lines { t += *c; }
        t
    }
}";

// `text` is also the last segment of the host's `DocBlock::text` and `InlineSpan::text`.
const UTIL: &str = "pub fn text(n: u64) -> String { format!(\"total {}\", n) }";

// `Order::new` shares its last segment with the host's `Document::new`; `add` takes `&mut self`.
const PAGES: &str = "\
use crate::models::Order;
use crate::util::text;
use rweb::prelude::*;
// item
pub fn page() -> Document {
    let mut o = Order::new(7);
    o.add(150);
    o.add(250);
    Document::new().title(text(o.total())).block(DocBlock::text(format!(\"#{}\", o.id)))
}";

fn document(view: &View<TreeElement>) -> &Document {
    match view {
        View::Page {
            output: PageOutput::Document(d),
            banner: None,
            ..
        } => d,
        other => panic!("not a clean document page: {other:?}"),
    }
}

#[test]
fn calls_across_modules_reach_the_page_s_own_items() {
    let server = Server::default();
    let modules = [("models", MODELS), ("util", UTIL), ("pages", PAGES)];
    server.answer(
        "/o",
        Answer::frames(
            &PageSpec::page("/o", ("pages", "page"), &modules)
                .props(vec![])
                .encode()
                .all(),
        ),
    );
    let rt = Runtime::new(
        Rc::new(server.clone()),
        Rc::new(DefaultEmbedder),
        RuntimeLimits::DEFAULT,
    );
    let mut t = rt.open_tree_tab(ORIGIN).unwrap();
    run(t.handle().navigate("/o"));
    let view = t.render();
    let doc = document(&view);
    assert_eq!(doc.title.as_deref(), Some("total 400"));
    assert_eq!(doc.blocks, vec![DocBlock::text("#7")]);
}
