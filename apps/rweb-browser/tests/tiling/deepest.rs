//! The deepest page a server can send is drawn with room to spare on the stack of the thread that draws. Each
//! level is a call in a call for all that goes through a page: its layout, its place, its picture and the find
//! through it.

use rweb_view::Limits;

use super::*;

/// Half of what the main thread of the browser has (`build.rs`): the other half is for what calls the drawing,
/// and for a page's elements to become more than they are.
const STACK_BYTES: usize = 4 * 1024 * 1024;

/// A page as deep as the limits let one be: a text in elements of these kinds in turn. The one that holds the
/// text has the key "last".
fn deepest(kinds: &[&str]) -> Vec<u8> {
    let depth = Limits::DEFAULT.max_depth;
    let mut ops = String::new();
    for (i, kind) in (1..depth).zip(kinds.iter().cycle()) {
        ops += &match *kind {
            "tip" => format!("create {i} box\nset {i} tooltip=\"tip {i}\"\n"),
            "scroll" => format!("create {i} scroll\nset {i} scroll_axis=vertical\n"),
            kind => format!("create {i} {kind}\n"),
        };
    }
    ops += &format!("set {} key=\"last\"\n", depth - 1);
    ops += &format!("create {depth} text\ntext {depth} \"the end\"\n");
    for i in (1..depth).rev() {
        ops += &format!("insert {i} 0 {}\n", i + 1);
    }
    ops += "root 1\n";
    interactive_page("/deep", &ops)
}

#[gpui_kit::test]
#[ignore = "drawn on a stack of its own by the test below"]
async fn the_deepest_pages(cx: &mut TestAppContext) {
    for kinds in [
        &["box"][..],
        &["scroll"],
        &["tip"],
        &["box", "scroll", "tip"],
    ] {
        let server = scripted::Server::default();
        server.answer("/deep", scripted::Answer::frames(&deepest(kinds)));
        let h = open(cx, Rc::new(server.clone()));
        go(&h, cx, "/deep");
        h.ready(cx).await;
        rest(&h, cx);
        h.press(cx, "secondary-f", 1);
        h.types(cx, "the end");
        rest(&h, cx);
        assert_eq!(h.found(cx), (1, Some(0)), "{kinds:?}");
        let last = h.frame(cx, |w, _| w.within("page").find("last").bounds());
        assert!(
            last.size.width > px(0.) && last.size.height > px(0.),
            "{kinds:?}"
        );
    }
}

#[test]
fn the_deepest_page_is_drawn_on_the_stack_the_browser_has() {
    let drawing = std::thread::Builder::new().stack_size(STACK_BYTES);
    let drawing = drawing.spawn(the_deepest_pages).expect("a thread");
    drawing.join().expect("the pages are drawn");
}
