//! An interactive page whose text is larger or smaller than usual: it is the same page, with all that is on
//! it, and its reader is where they were.

use std::collections::BTreeMap;

use gpui_kit::accesskit::Role;
use gpui_kit::{
    ElementId, Hsla, Quad, ScaledPixels, ScrollDelta, ScrollEvent, SharedString, point, rgba,
};
use rweb_browser::tip::REST;
use rweb_flow::theme::{Color, Theme};
use rweb_flow::units::Lu;
use rweb_view::NodeId;
use rweb_view::vocab::Prop;

use super::bar::resize;
use super::larger::{set, there_and_back};
use super::*;

/// Writes the operations that make a page, node by node.
#[derive(Default)]
struct Page {
    ops: String,
    /// How many children each node has, the first being node 1.
    children: Vec<u32>,
}

impl Page {
    /// Adds a node `kind` with these properties to `parent`, as the last in it. The first node is the root.
    fn add(&mut self, parent: u32, kind: &str, set: &str) -> u32 {
        self.children.push(0);
        let id = self.children.len() as u32;
        self.ops += &format!("create {id} {kind}\n");
        if !set.is_empty() {
            // A batch has them by their tags. The spaces between them are those outside quotation marks.
            let mut quoted = false;
            let parts = set.split(|c: char| {
                quoted ^= c == '"';
                c == ' ' && !quoted
            });
            let mut props: Vec<&str> = parts.filter(|prop| !prop.is_empty()).collect();
            props.sort_by_key(|prop| {
                let name = prop.split('=').next().unwrap_or_default();
                Prop::from_name(name).expect("a property").tag()
            });
            self.ops += &format!("set {id} {}\n", props.join(" "));
        }
        match parent {
            0 => self.ops += &format!("root {id}\n"),
            _ => {
                let at = &mut self.children[parent as usize - 1];
                self.ops += &format!("insert {parent} {at} {id}\n");
                *at += 1;
            }
        }
        id
    }

    /// The same for one that is a text.
    fn text(&mut self, parent: u32, kind: &str, set: &str, text: &str) -> u32 {
        let id = self.add(parent, kind, set);
        self.ops += &format!("text {id} \"{text}\"\n");
        id
    }

    /// Has `server` answer `path` with it.
    fn serve(&self, server: &scripted::Server, path: &str) {
        let bytes = crate::blocks::module(path, self.ops.trim_end());
        let stream = fixture::stream_of(&bytes, path, CapabilityMask::EMPTY);
        server.answer(path, scripted::Answer::frames(&stream));
        fixture::serve_bytes(server, &bytes);
    }
}

/// A page with something of each kind, none of which is wrapped in a window of the usual width. The dialog
/// in it is open when it `asks`.
fn everything(asks: bool) -> Page {
    let mut p = Page::default();
    let root = p.add(
        0,
        "box",
        "key=\"root\" flow=column gap=7px padding_left=5px",
    );
    let text = |p: &mut Page, parent, says: &str| p.text(parent, "text", "", says);
    let framed = p.add(
        root,
        "box",
        "key=\"framed\" border_width=1px corner_radius=6px padding_top=3px padding_left=9px",
    );
    text(&mut p, framed, "A text by itself");
    let large = p.add(root, "box", "key=\"large\" text_size=20px");
    text(&mut p, large, "A larger one");
    let para = p.add(root, "paragraph", "key=\"para\"");
    text(&mut p, para, "Words, ");
    p.text(para, "strong", "", "strong ones, ");
    p.text(para, "code", "", "code");
    text(&mut p, para, " and ");
    p.text(para, "link", "key=\"link\" href=\"/b\"", "a link");
    for level in 1..=3 {
        let set = format!("key=\"heading-{level}\" heading_level={level}");
        let heading = p.add(root, "heading", &set);
        text(&mut p, heading, "A heading");
    }
    let image = "key=\"image\" src=\"/none.png\" image_width=61 image_height=43";
    p.text(root, "image", image, "none");
    p.text(root, "picture", "key=\"picture\" src=\"/dot.png\"", "dot");
    let card = p.add(root, "link_box", "key=\"card\" href=\"/c\" padding_top=8px");
    text(&mut p, card, "A card");
    let row = p.add(root, "box", "key=\"row\" flow=row gap=5px");
    let press = p.add(row, "button", "key=\"press\" tooltip=\"What it does\"");
    text(&mut p, press, "Press");
    let busy = p.add(row, "button", "key=\"busy\" pending=true");
    text(&mut p, busy, "Wait");
    p.add(
        root,
        "text_input",
        "key=\"name\" required=true label=\"Name\"",
    );
    p.add(root, "text_area", "key=\"note\" label=\"Note\"");
    let check = p.add(root, "checkbox", "key=\"check\" checked=true");
    text(&mut p, check, "Yes");
    for kind in ["radio_group", "select"] {
        let list = p.add(root, kind, &format!("key=\"{kind}\" value=\"a\""));
        p.text(list, "option", "value=\"a\"", "The one");
        p.text(list, "option", "value=\"b\"", "The other");
    }
    let article = p.add(root, "article", "key=\"article\"");
    let items = p.add(article, "item_list", "key=\"items\" list_start=9");
    for n in 1..=2 {
        let item = p.add(items, "item", &format!("key=\"item-{n}\""));
        let says = p.add(item, "paragraph", "");
        text(&mut p, says, "An item");
    }
    let quote = p.add(article, "quote", "key=\"quote\"");
    let says = p.add(quote, "paragraph", "key=\"quoted\"");
    text(&mut p, says, "Somebody said");
    p.text(article, "code_block", "key=\"code\"", "let a = 1;");
    let table = p.add(article, "table", "key=\"table\"");
    for (n, set) in ["header_row=true", ""].into_iter().enumerate() {
        let row = p.add(
            table,
            "table_row",
            &format!("key=\"row-{n}\" padding_left=3px {set}"),
        );
        for (m, set) in ["padding_top=2px", "text_align=right"]
            .into_iter()
            .enumerate()
        {
            let cell = p.add(row, "table_cell", &format!("key=\"cell-{n}-{m}\" {set}"));
            text(&mut p, cell, "Tea");
        }
    }
    p.add(article, "rule", "key=\"rule\"");
    let scroll = p.add(root, "scroll", "key=\"scroll\" max_height=61px gap=3px");
    let wide = p.add(
        root,
        "scroll",
        "key=\"wide\" scroll_axis=horizontal gap=3px",
    );
    let list = p.add(
        root,
        "list",
        "key=\"list\" total_rows=9 row_height=31 border_width=1px",
    );
    for n in 0..3 {
        let says = p.add(scroll, "paragraph", &format!("key=\"line-{n}\""));
        text(&mut p, says, "A line in a container");
        let set = format!("key=\"wide-{n}\" src=\"/none.png\" image_width=700 image_height=11");
        p.text(wide, "image", &set, "");
        let row = p.add(
            list,
            "row",
            &format!("key=\"listed-{n}\" row_index={} padding_top=2px", n * 2),
        );
        text(&mut p, row, "A row");
    }
    p.add(list, "list_rest", "");
    let opens = p.add(
        root,
        "disclosure",
        "key=\"opens\" checked=true toggles=\"over\"",
    );
    text(&mut p, opens, "More");
    let over = p.add(
        root,
        "popover",
        "key=\"over\" anchor=\"heading-1\" side=right padding_left=9px",
    );
    text(&mut p, over, "Beside it");
    let ask = p.add(
        root,
        "disclosure",
        &format!("key=\"ask\" checked={asks} toggles=\"sheet\""),
    );
    text(&mut p, ask, "Ask");
    let set = "key=\"sheet\" padding_top=8px padding_left=12px border_width=1px gap=6px";
    let sheet = p.add(root, "dialog", set);
    let says = p.add(sheet, "paragraph", "key=\"asks\"");
    text(&mut p, says, "Is it so?");
    let yes = p.add(sheet, "button", "key=\"yes\"");
    text(&mut p, yes, "Yes");
    // The toolkit's switch has a size of its own, so there is nothing after it.
    let switch = p.add(root, "switch", "key=\"switch\" checked=true");
    text(&mut p, switch, "On");
    p
}

/// Opens `page` in a window, alone.
async fn open_page(cx: &mut TestAppContext, page: &Page) -> (Harness, scripted::Server, TabKey) {
    let server = scripted::Server::default();
    let h = open(cx, Rc::new(server.clone()));
    // A picture that says nothing of its size.
    let dot = rweb_3d::glb::png(30, 20, &[200; 30 * 20 * 4]);
    server.answer("/dot.png", scripted::Answer::full(200, "image/png", &dot));
    page.serve(&server, "/page");
    go(&h, cx, "/page");
    h.ready(cx).await;
    drawn(&h, cx);
    let tab = active(&h, cx);
    (h, server, tab)
}

/// Where each element of the page of `tab` is that has an id, from the top left of its page area, by the ids
/// around it.
pub(super) fn places(
    h: &Harness,
    cx: &mut TestAppContext,
    tab: TabKey,
) -> BTreeMap<String, Bounds<Pixels>> {
    in_square(h, cx, tab, |s, _| {
        let origin = s.find("page").bounds().origin;
        let elements = s.within("page").elements();
        let places = elements.iter().map(|e| {
            let at = e.bounds();
            (
                format!("{:?}", e.path()),
                Bounds::new(at.origin - origin, at.size),
            )
        });
        places.collect()
    })
}

/// Has the pointer rest on element `id` of the page of `tab`.
fn rest_on(h: &Harness, cx: &mut TestAppContext, tab: TabKey, id: &'static str) {
    let position = place(h, cx, tab, id).center();
    h.frame(cx, |w, cx| {
        let to = MouseMoveEvent {
            position,
            ..Default::default()
        };
        w.dispatch_event(to.to_platform_input(), cx);
    });
    drawn(h, cx);
    cx.executor().advance_clock(REST);
    cx.run_until_parked();
    drawn(h, cx);
}

#[gpui_kit::test]
async fn a_page_at_twice_the_size_is_the_same_twice_as_large(cx: &mut TestAppContext) {
    for asks in [false, true] {
        look_at_twice_the_size(cx, asks).await;
    }
}

/// `asks`: with its dialog open, behind which there is no tooltip.
async fn look_at_twice_the_size(cx: &mut TestAppContext, asks: bool) {
    let (h, _, tab) = open_page(cx, &everything(asks)).await;
    resize(&h, cx, 1000., 1500.);
    let area = in_square(&h, cx, tab, |s, _| s.find("page").bounds().size);
    assert!(draws(&h, cx, tab, "over"));
    let dot = place(&h, cx, tab, "rweb-pixels").size;
    assert_eq!(dot, size(px(30.), px(20.)));
    // What is scrolled is as far into it.
    turn_wheel(&h, cx, tab, Some("wide"), point(px(130.), px(0.)));
    rest_on(&h, cx, tab, "press");
    assert_eq!(draws(&h, cx, tab, "rweb-tooltip"), !asks);
    assert_eq!(draws(&h, cx, tab, "sheet"), asks);
    let by_itself = places(&h, cx, tab);
    let painted = lines_and_corners(&h, cx, tab);

    // A page area twice as wide and high, with the rows of the browser as they are.
    set(&h, cx, tab, 200);
    resize(
        &h,
        cx,
        1000. + f32::from(area.width),
        1500. + f32::from(area.height),
    );
    let twice = in_square(&h, cx, tab, |s, _| s.find("page").bounds().size);
    assert_eq!(twice, area + area);
    rest_on(&h, cx, tab, "press");
    let larger = places(&h, cx, tab);
    assert_eq!(
        by_itself.keys().collect::<Vec<_>>(),
        larger.keys().collect::<Vec<_>>()
    );
    assert!(by_itself.len() > 50, "{}", by_itself.len());
    for (path, was) in &by_itself {
        let is = larger[path];
        let sides = [
            (was.left(), is.left()),
            (was.top(), is.top()),
            (was.right(), is.right()),
            (was.bottom(), is.bottom()),
        ];
        let off = sides.iter().map(|(was, is)| (*was * 2. - *is).abs());
        let off = off.fold(px(0.), Pixels::max);
        // A box is drawn at whole pixels of the display. What the toolkit has in pixels stays: the line
        // around a field, and its switch, of which the largest is taken. A field of several lines is given
        // some of the room around its text, which its box is not told of.
        let most = match path {
            path if path.contains("rweb-check") && path.contains("switch") => px(28.),
            path if path.contains("Textarea") => px(10.),
            path if path.contains("input-state") => px(2.),
            _ => px(1.),
        };
        assert!(off <= most, "{path}: {was:?} {is:?}");
    }
    let twice = painted.iter().map(|sides| sides.map(|of| of * 2.));
    assert_eq!(lines_and_corners(&h, cx, tab), twice.collect::<Vec<_>>());
    assert!(painted.len() > 30, "{}", painted.len());
}

/// How thick the lines are around what is on the page of `tab`, and how round its corners are, in the order it is
/// painted in, but for the fields and the marks, which the toolkit draws.
fn lines_and_corners(h: &Harness, cx: &mut TestAppContext, tab: TabKey) -> Vec<[f32; 2]> {
    let toolkit = ["name", "note", "check", "switch", "radio_group"];
    let toolkit = toolkit.map(|id| place(h, cx, tab, id));
    let page = in_square(h, cx, tab, |s, _| s.find("page").bounds());
    h.frame(cx, |w, _| {
        let scale = w.scale_factor();
        let is_its = |q: &Quad| {
            let at = q.bounds.center();
            let is_in = |around: Bounds<Pixels>| around.scale(scale).contains(&at);
            is_in(page) && !toolkit.iter().any(|of| is_in(*of))
        };
        let quads = w.painted_quads().into_iter().filter(is_its);
        let sides = quads.map(|q| [q.border_widths.left, q.corner_radii.top_left]);
        sides.map(|sides| sides.map(|of| of.0 / scale)).collect()
    })
}

/// What a picture is like that is higher than a view of it at each size.
const MORE: &str = "src=\"/none.png\" image_width=61 image_height=2000";

/// Adds a text of so many words to `parent` of `p`, of which each is a link, so that it can be seen where it is:
/// `w-` and its number. `next` is that of the first.
fn add_words(p: &mut Page, parent: u32, next: &mut usize, count: usize) {
    let para = p.add(parent, "paragraph", "");
    for _ in 0..count {
        let says = ["a", "word", "beside", "another"][*next % 4];
        p.text(para, "link", &format!("key=\"w-{next}\" href=\"/b\""), says);
        p.text(para, "text", "", " ");
        *next += 1;
    }
}

/// How many words each text of [`words`] has.
const WORDS: usize = 90;

/// Which of them are in the container.
const BOXED: Range<usize> = 2 * WORDS..4 * WORDS;

/// A page of long texts ([`add_words`]). The third and the fourth are in a container.
fn words() -> Page {
    let mut p = Page::default();
    let root = p.add(0, "box", "key=\"root\" flow=column gap=11px");
    let mut word = 0;
    let mut text = |p: &mut Page, parent: u32| add_words(p, parent, &mut word, WORDS);
    text(&mut p, root);
    p.add(
        root,
        "image",
        "src=\"/none.png\" image_width=61 image_height=143",
    );
    text(&mut p, root);
    let scroll = p.add(root, "scroll", "key=\"scroll\" max_height=150px gap=9px");
    text(&mut p, scroll);
    text(&mut p, scroll);
    text(&mut p, root);
    p.add(root, "image", MORE);
    p
}

/// Which words of [`long_container`] are in the container.
const LONG: Range<usize> = 200..1_000;

/// A page of longer texts, of which four are in a container that is 300 pixels high at most and one is before
/// it.
fn long_container() -> Page {
    let mut p = Page::default();
    let root = p.add(0, "box", "key=\"root\" flow=column gap=11px");
    let mut word = 0;
    let mut text = |p: &mut Page, parent: u32| add_words(p, parent, &mut word, 200);
    text(&mut p, root);
    let scroll = p.add(root, "scroll", "key=\"scroll\" max_height=300px gap=9px");
    for _ in 0..4 {
        text(&mut p, scroll);
    }
    p.add(root, "image", MORE);
    p
}

/// Turns the wheel by `by` pixels over the page of `tab`: over element `id` of it, or beside all that is on
/// it.
fn wheel(h: &Harness, cx: &mut TestAppContext, tab: TabKey, id: Option<&'static str>, by: f32) {
    let by = point(px(0.), px(by));
    turn_wheel(h, cx, tab, id, by);
}

/// The same with two fingers, which go to the side too.
fn turn_wheel(
    h: &Harness,
    cx: &mut TestAppContext,
    tab: TabKey,
    id: Option<&'static str>,
    by: Point<Pixels>,
) {
    let position = match id {
        Some(id) => place(h, cx, tab, id).center(),
        None => {
            let page = in_square(h, cx, tab, |s, _| s.find("page").bounds());
            page.origin + point(px(1.), page.size.height / 2.)
        }
    };
    h.frame(cx, |w, cx| {
        let turned = ScrollEvent {
            position,
            delta: ScrollDelta::Pixels(-by),
            ..Default::default()
        };
        w.dispatch_event(turned.to_platform_input(), cx);
    });
    drawn(h, cx);
}

/// Words of [`words`] and where they are.
type Placed = Vec<(usize, Bounds<Pixels>)>;

/// Where each word of the page of `tab` is, and its page area and container.
fn words_at(h: &Harness, cx: &mut TestAppContext, tab: TabKey) -> (Placed, [Bounds<Pixels>; 2]) {
    in_square(h, cx, tab, |s, _| {
        let area = s.find("page").bounds();
        let page = s.within("page");
        let elements = page.elements();
        let words = elements.iter().filter_map(|e| {
            let Some(ElementId::Name(name)) = e.path().last() else {
                return None;
            };
            Some((name.strip_prefix("w-")?.parse().ok()?, e.bounds()))
        });
        (words.collect(), [area, page.find("scroll").bounds()])
    })
}

/// How far word `n` is below the top of the page area, and of the container.
fn word_below(h: &Harness, cx: &mut TestAppContext, tab: TabKey, n: usize) -> [Pixels; 2] {
    let (words, areas) = words_at(h, cx, tab);
    let (_, at) = words
        .iter()
        .find(|(word, _)| *word == n)
        .expect("it is drawn");
    areas.map(|area| at.top() - area.top())
}

/// The word that the first line of the page begins with that is in view, and of the container, and how far
/// each is below the top of that.
fn first_words(h: &Harness, cx: &mut TestAppContext, tab: TabKey) -> [Option<(usize, Pixels)>; 2] {
    let (words, [area, container]) = words_at(h, cx, tab);
    let first = |boxed: bool| {
        let in_view = words.iter().filter(|(n, at)| {
            let is_in_it = BOXED.contains(n);
            let top = match is_in_it {
                true => area.top().max(container.top()),
                false => area.top(),
            };
            (is_in_it || !boxed) && at.top() >= top - px(1.) && at.top() < area.bottom()
        });
        // Those of a line are at one height, but for the rounding.
        let of_line = in_view.min_by_key(|(_, at)| {
            let half = |px: Pixels| (f32::from(px) * 2.) as i32;
            (half(at.top()) / 3, half(at.left()))
        });
        let below = if boxed { container } else { area };
        of_line.map(|(n, at)| (*n, at.top() - below.top()))
    };
    [first(false), first(true)]
}

#[gpui_kit::test]
async fn the_line_a_page_and_each_container_begins_with_stays_at_every_size(
    cx: &mut TestAppContext,
) {
    let (h, server, tab) = open_page(cx, &words()).await;
    resize(&h, cx, 1000., 500.);
    // Another page beside it, whose size and place are its own.
    words().serve(&server, "/other");
    let other = beside(&h, cx, "/other").await;
    set(&h, cx, other, 125);
    wheel(&h, cx, other, None, 200.);
    let elsewhere = places(&h, cx, other);
    stage(&h, cx, StageMove::Focus(tab));
    let anchor =
        |h: &Harness, cx: &mut TestAppContext| h.update(cx, |w, _| w.page_scroll_of(tab)).unwrap();

    // At its top it stays there.
    for percent in [150, 67, 100] {
        set(&h, cx, tab, percent);
        assert_eq!(anchor(&h, cx).offset, Lu::ZERO, "{percent}");
    }
    // In the middle of a long text; in the picture, before the next one; at the container, whose own reader
    // is in the middle of it; and with the container's top above the view, where one line is that of both.
    let container = place(&h, cx, tab, "scroll").top() - place(&h, cx, tab, "root").top();
    let container = f32::from(container);
    let cases = [
        (100., 0.),
        (340., 0.),
        (container - 20., 120.),
        (container + 50., 90.),
    ];
    let mut scrolled = 0.;
    for (down, in_it) in cases {
        wheel(&h, cx, tab, None, -100_000.);
        wheel(&h, cx, tab, None, down);
        if in_it > 0. {
            wheel(&h, cx, tab, Some("scroll"), in_it - scrolled);
            scrolled = in_it;
        }
        let was = anchor(&h, cx);
        let lines = first_words(&h, cx, tab);
        // Of a container that is at its top there is none to keep.
        let lines = [lines[0], lines[1].filter(|_| in_it > 0.)];
        assert!(lines[0].is_some());
        let stay = |h: &Harness, cx: &mut TestAppContext, what: &str| {
            for (area, line) in lines.iter().enumerate() {
                let Some((n, y)) = line else { continue };
                let now = word_below(h, cx, tab, *n)[area];
                // The container can have too little above the line to have it so far down, and is at its top.
                let is_at_top = area == 1 && word_below(h, cx, tab, BOXED.start)[1] >= px(0.);
                assert!(
                    (now - *y).abs() <= px(1.) || is_at_top && now < *y,
                    "{down} {what}: {now:?} {lines:?}"
                );
            }
        };
        for size in there_and_back() {
            set(&h, cx, tab, size);
            stay(&h, cx, &format!("at {size}"));
        }
        let is = anchor(&h, cx);
        assert_eq!(is.block, was.block);
        assert!(
            (is.offset - was.offset).to_px().abs() <= 1.,
            "{is:?} {was:?}"
        );
        // Several steps before a frame are one, and show what the last of them alone does.
        h.update(cx, |w, cx| {
            for percent in [200, 50, 175] {
                w.set_text_size(tab, super::larger::step(percent), cx);
            }
        });
        stay(&h, cx, "at once");
        set(&h, cx, tab, 100);
    }
    assert_eq!(places(&h, cx, other), elsewhere);
}

/// The first frame at another size has the page where it is to be: nobody sees it jump there.
#[gpui_kit::test]
async fn no_frame_shows_the_page_anywhere_else(cx: &mut TestAppContext) {
    let (h, _, tab) = open_page(cx, &words()).await;
    wheel(&h, cx, tab, None, 200.);
    let line = first_words(&h, cx, tab)[0].expect("a line in view");
    for percent in [150, 67] {
        h.update(cx, |w, cx| {
            w.set_text_size(tab, super::larger::step(percent), cx)
        });
        let now = h.frame(cx, |w, _| {
            let top = w.find("page").bounds().top();
            let word = ElementId::from(SharedString::from(format!("w-{}", line.0)));
            w.within("page").find(word).bounds().top() - top
        });
        assert!(
            (now - line.1).abs() <= px(1.),
            "{percent}: {now:?} {line:?}"
        );
    }
}

#[gpui_kit::test]
async fn a_page_left_at_another_size_is_gone_back_to_at_the_line_it_was_left_at(
    cx: &mut TestAppContext,
) {
    let (h, server, tab) = open_page(cx, &words()).await;
    for (from, to) in [(100, 175), (175, 67), (67, 67), (67, 100)] {
        set(&h, cx, tab, from);
        wheel(&h, cx, tab, None, -100_000.);
        wheel(&h, cx, tab, None, 200.);
        let line = first_words(&h, cx, tab)[0].expect("a line in view");
        server.answer("/b", scripted::Answer::frames(&doc_bytes("/b", "B")));
        go(&h, cx, "/b");
        h.ready(cx).await;
        set(&h, cx, tab, to);
        // The page is loaded again, unless it is still there.
        words().serve(&server, "/page");
        h.press(cx, "secondary-[", 1);
        h.until(cx, "the page", |w, _| w.page_scroll().is_some())
            .await;
        let [now, _] = word_below(&h, cx, tab, line.0);
        assert!(
            (now - line.1).abs() <= px(1.),
            "{from} to {to}: {now:?} {line:?}"
        );
    }
    // Another page is there by now, whose texts say something else: it is as far into it as they were.
    wheel(&h, cx, tab, None, -100_000.);
    wheel(&h, cx, tab, None, 200.);
    let was = h.update(cx, |w, _| w.page_scroll()).unwrap();
    let mut others = words();
    others.ops = others.ops.replace("beside", "after");
    stage(&h, cx, StageMove::Close(tab));
    others.serve(&server, "/page");
    h.press(cx, "secondary-shift-t", 1);
    let back = active(&h, cx);
    set(&h, cx, back, 200);
    h.until(cx, "the page", |w, _| w.page_scroll().is_some())
        .await;
    drawn(&h, cx);
    let is = h.update(cx, |w, _| w.page_scroll()).unwrap();
    assert_eq!((is.block, is.offset), (was.block, was.offset));
}

/// What is at the node of the line a page was left at says something else by now, and is elsewhere: the page is as
/// far down as it was, and from there on it is read as any other.
#[gpui_kit::test]
async fn a_page_that_is_another_one_now_is_read_on_from_where_it_is(cx: &mut TestAppContext) {
    let mut others = words();
    others.ops = others.ops.replace("beside", "after");
    others.ops = others.ops.replace("image_height=143", "image_height=40");
    assert!(others.ops.contains("image_height=40"));
    for (to, then) in [(200, 100), (125, 175), (125, 67)] {
        let (h, server, tab) = open_page(cx, &words()).await;
        resize(&h, cx, 1000., 500.);
        wheel(&h, cx, tab, None, 200.);
        let left = h.update(cx, |w, _| w.page_scroll());
        server.answer("/b", scripted::Answer::frames(&doc_bytes("/b", "B")));
        go(&h, cx, "/b");
        h.ready(cx).await;
        set(&h, cx, tab, to);
        others.serve(&server, "/page");
        h.press(cx, "secondary-[", 1);
        h.until(cx, "the page", |w, _| w.page_scroll().is_some())
            .await;
        drawn(&h, cx);
        assert_eq!(h.update(cx, |w, _| w.page_scroll()), left, "{to}");
        let line = first_words(&h, cx, tab)[0].expect("a line in view");
        set(&h, cx, tab, then);
        if then == 100 {
            // This is the size it was left at: it is where it was, to the pixel.
            assert_eq!(h.update(cx, |w, _| w.page_scroll()), left);
            continue;
        }
        for then in [then, 150] {
            set(&h, cx, tab, then);
            let [now, _] = word_below(&h, cx, tab, line.0);
            assert!(near(now, line.1), "{to} to {then}: {now:?} {line:?}");
        }
    }
}

/// The history says nothing of where a container was scrolled to: it shows the line the page is gone back to at.
#[gpui_kit::test]
async fn a_page_left_in_a_container_is_gone_back_to_there(cx: &mut TestAppContext) {
    for percent in [100, 110, 90, 200] {
        let (h, server, tab) = open_page(cx, &long_container()).await;
        resize(&h, cx, 800., 600.);
        // Its text was read on in it, and 100 of its 300 pixels are above the view.
        wheel(&h, cx, tab, Some("scroll"), 700.);
        let area = in_square(&h, cx, tab, |s, _| s.find("page").bounds());
        let top = place(&h, cx, tab, "scroll").top() - area.top();
        wheel(&h, cx, tab, None, f32::from(top) + 100.);
        let line = first_words(&h, cx, tab)[0].expect("a line in view");
        assert!(LONG.contains(&line.0), "{line:?}");
        server.answer("/b", scripted::Answer::frames(&doc_bytes("/b", "B")));
        go(&h, cx, "/b");
        h.ready(cx).await;
        set(&h, cx, tab, percent);
        long_container().serve(&server, "/page");
        h.press(cx, "secondary-[", 1);
        h.until(cx, "the page", |w, _| w.page_scroll().is_some())
            .await;
        drawn(&h, cx);
        let container = place(&h, cx, tab, "scroll");
        let view = area.intersect(&container);
        assert!(
            view.size.height > px(0.),
            "{percent}: {container:?} is out of {area:?}"
        );
        if percent == 100 {
            // How far it was scrolled says all, and what is there now may be something else.
            assert!(near(container.top(), area.top() - px(100.)));
            continue;
        }
        let (words, _) = words_at(&h, cx, tab);
        let (_, at) = words.iter().find(|(n, _)| *n == line.0).unwrap();
        assert!(near(at.top() - area.top(), line.1), "{percent}: {at:?}");
        assert!(at.top() >= view.top() - px(1.) && at.bottom() <= view.bottom() + px(1.));
    }
}

/// What is above a container stays above it: a line that did not show at the top of that is the first in it
/// again.
#[gpui_kit::test]
async fn a_container_below_a_picture_is_gone_back_to_there(cx: &mut TestAppContext) {
    let mut p = Page::default();
    let root = p.add(0, "box", "key=\"root\" flow=column gap=11px");
    let tall = "key=\"tall\" src=\"/none.png\" image_width=61 image_height=300";
    p.add(root, "image", tall);
    let scroll = p.add(root, "scroll", "key=\"scroll\" max_height=300px gap=9px");
    let mut word = LONG.start;
    for _ in 0..4 {
        add_words(&mut p, scroll, &mut word, 200);
    }
    p.add(root, "image", MORE);
    // Larger, for at the top of a page nothing can be further down.
    for percent in [110, 125] {
        let (h, server, tab) = open_page(cx, &p).await;
        resize(&h, cx, 800., 600.);
        wheel(&h, cx, tab, Some("scroll"), 700.);
        wheel(&h, cx, tab, None, 20.);
        // The picture is no line: the first is in the container.
        let (words, [area, container]) = words_at(&h, cx, tab);
        let in_view = words.iter().filter(|(_, at)| at.top() >= container.top());
        let (first, at) = in_view.min_by_key(|(n, _)| *n).expect("a line in view");
        let (first, down) = (*first, at.top() - area.top());
        server.answer("/b", scripted::Answer::frames(&doc_bytes("/b", "B")));
        go(&h, cx, "/b");
        h.ready(cx).await;
        set(&h, cx, tab, percent);
        p.serve(&server, "/page");
        h.press(cx, "secondary-[", 1);
        h.until(cx, "the page", |w, _| w.page_scroll().is_some())
            .await;
        drawn(&h, cx);
        let (words, [area, container]) = words_at(&h, cx, tab);
        let (_, at) = words.iter().find(|(n, _)| *n == first).unwrap();
        assert!(near(at.top() - area.top(), down), "{percent}: {at:?}");
        let below = at.top() - container.top();
        assert!(
            below >= px(-1.) && below < at.size.height,
            "{percent}: {below:?} of the container is above the line"
        );
    }
}

/// The sizes at which it is looked where things are: one smaller and one larger.
const LOOKED_AT: [u16; 2] = [67, 175];

/// Whether two lengths are the same but for the rounding to the display's pixels.
fn near(a: Pixels, b: Pixels) -> bool {
    (a - b).abs() <= px(1.5)
}

/// Where the link in the text of the fixture's page of links is, from the beginning of that.
fn of_link(h: &Harness, cx: &mut TestAppContext, tab: TabKey) -> Bounds<Pixels> {
    let (text, link) = (place(h, cx, tab, "text"), place(h, cx, tab, "next"));
    Bounds::new(link.origin - text.origin, link.size)
}

/// A link lies over its words, wherever these are, and leads where it says.
#[gpui_kit::test]
async fn a_link_is_over_its_words_at_every_size(cx: &mut TestAppContext) {
    let server = scripted::Server::default();
    let (h, tabs) = squares(cx, &server, &["/links"]).await;
    let tab = tabs[0];
    let by_itself = of_link(&h, cx, tab);
    for percent in LOOKED_AT {
        set(&h, cx, tab, percent);
        let is = of_link(&h, cx, tab);
        let at = |length: Pixels| length * (f32::from(percent) / 100.);
        let sides = [
            (by_itself.left(), is.left()),
            (by_itself.right(), is.right()),
            (by_itself.top(), is.top()),
            (by_itself.bottom(), is.bottom()),
        ];
        for (was, is) in sides {
            assert!(near(at(was), is), "{percent}: {was:?} {is:?}");
        }
    }
    server.answer("/b", scripted::Answer::frames(&doc_bytes("/b", "B")));
    click(&h, cx, tab, "next");
    h.until(cx, "the next page", |w, _| {
        let is_there = matches!(w.active().load_state(), LoadState::Ready { .. });
        is_there && w.active().address().is_some_and(|a| a.path == "/b")
    })
    .await;
    assert_eq!(h.document_title(cx), "B");
}

/// What find found is marked on its words, and that moves none of them.
#[gpui_kit::test]
async fn marks_are_on_their_words_at_every_size(cx: &mut TestAppContext) {
    let server = scripted::Server::default();
    let (h, tabs) = squares(cx, &server, &["/links"]).await;
    let tab = tabs[0];
    for percent in LOOKED_AT {
        set(&h, cx, tab, percent);
        let before = of_link(&h, cx, tab);
        // The one is in a text of the document engine, and the other the toolkit draws.
        for (words, id) in [("next page", "next"), ("Far below", "far")] {
            h.update(cx, |w, cx| w.find_text(words, cx));
            drawn(&h, cx);
            h.press(cx, "enter", 1);
            drawn(&h, cx);
            assert_eq!(of_link(&h, cx, tab), before);
            let link = place(&h, cx, tab, id);
            let scale = h.frame(cx, |w, _| w.scale_factor());
            let link = link.scale(scale);
            let marks = marks(&h, cx);
            let is_on_it = |mark: &Bounds<ScaledPixels>| {
                let near = |a: ScaledPixels, b: ScaledPixels| (a - b).0.abs() <= 1.5 * scale;
                near(mark.left(), link.left())
                    && near(mark.top(), link.top())
                    && near(mark.bottom(), link.bottom())
            };
            assert!(marks.iter().any(is_on_it), "{percent}: {marks:?} {link:?}");
        }
        h.update(cx, |w, cx| w.close_find(cx));
        wheel(&h, cx, tab, None, -100_000.);
    }
}

/// A click is on what is under the pointer, and what opens beside something is beside that: a dialog, and a
/// menu in it.
#[gpui_kit::test]
async fn what_is_clicked_is_what_is_drawn_there_at_every_size(cx: &mut TestAppContext) {
    let server = scripted::Server::default();
    let (h, tabs) = squares(cx, &server, &["/layers"]).await;
    let tab = tabs[0];
    for (n, percent) in LOOKED_AT.into_iter().enumerate() {
        set(&h, cx, tab, percent);
        click(&h, cx, tab, "inc");
        let count = (n + 1).to_string();
        h.until(cx, "the count", |w, _| text_in(w, tab, "n") == count)
            .await;
        click(&h, cx, tab, "ask");
        click(&h, cx, tab, "more");
        let more = place(&h, cx, tab, "more");
        let choices = place(&h, cx, tab, "choices");
        assert!(near(choices.left(), more.left()), "{choices:?} {more:?}");
        assert!(near(choices.top(), more.bottom()), "{choices:?} {more:?}");
        let page = in_square(&h, cx, tab, |s, _| s.find("page").bounds());
        let sheet = place(&h, cx, tab, "sheet");
        assert!(near(sheet.center().x, page.center().x), "{sheet:?}");
        assert!(near(sheet.center().y, page.center().y), "{sheet:?}");
        click(&h, cx, tab, "one");
        assert!(!draws(&h, cx, tab, "choices"));
        h.press(cx, "escape", 1);
        drawn(&h, cx);
        assert!(!draws(&h, cx, tab, "sheet"));
    }
}

/// A press anywhere on a line has the caret in it, up to its edges.
#[gpui_kit::test]
async fn a_line_takes_a_press_on_all_of_its_height_at_every_size(cx: &mut TestAppContext) {
    let server = scripted::Server::default();
    let (h, tabs) = squares(cx, &server, &["/draft"]).await;
    let tab = tabs[0];
    click(&h, cx, tab, "draft");
    let field = field_with_focus(&h, cx);
    let was = in_field(&h, cx, &field).0;
    for percent in [50, 125, 200] {
        set(&h, cx, tab, percent);
        let line = place(&h, cx, tab, "draft");
        for (x, y) in [(0., -1.), (0., 1.), (-1., 0.), (1., 0.)] {
            // On nothing first, so that the press alone gives it the keyboard.
            h.frame(cx, |w, cx| w.blur(cx));
            let rim = line.size / 2. - size(px(1.5), px(1.5));
            let at = line.center() + point(rim.width * x, rim.height * y);
            press_at(&h, cx, at);
            h.types(cx, "a");
            let written = in_field(&h, cx, &field).0;
            assert_eq!(written.len(), was.len() + 1, "{percent}: {x}, {y}");
            h.press(cx, "backspace", 1);
        }
    }
}

#[gpui_kit::test]
async fn a_tooltip_is_below_what_it_is_about_at_every_size(cx: &mut TestAppContext) {
    let (h, _, tab) = open_page(cx, &everything(false)).await;
    resize(&h, cx, 1000., 1900.);
    for percent in LOOKED_AT {
        set(&h, cx, tab, percent);
        rest_on(&h, cx, tab, "opens");
        assert!(!draws(&h, cx, tab, "rweb-tooltip"));
        rest_on(&h, cx, tab, "press");
        let tip = place(&h, cx, tab, "rweb-tooltip");
        let press = place(&h, cx, tab, "press");
        // The room between them goes with the size too.
        let gap = tip.top() - press.bottom();
        let expected = px(4. * f32::from(percent) / 100.);
        assert!((gap - expected).abs() <= px(1.), "{percent}: {gap:?}");
        assert!(near(tip.left(), press.left()), "{tip:?} {press:?}");
    }
}

/// Where what find found is marked in the window.
fn marks(h: &Harness, cx: &mut TestAppContext) -> Vec<Bounds<ScaledPixels>> {
    let colors = Theme::default().colors;
    let color = |c: Color| Hsla::from(rgba(c.0));
    let colors = [color(colors.find_match), color(colors.find_current)];
    h.frame(cx, |w, _| {
        let quads = w.painted_quads().into_iter();
        let marks = quads.filter(|q| q.background.as_solid().is_some_and(|c| colors.contains(&c)));
        marks.map(|q| q.bounds).collect()
    })
}

/// What the user does in a page goes on while its text gets another size.
#[gpui_kit::test]
async fn a_page_keeps_all_that_is_done_in_it_at_another_size(cx: &mut TestAppContext) {
    let server = scripted::Server::default();
    let (h, tabs) = squares(cx, &server, &["/draft"]).await;
    let tab = tabs[0];
    click(&h, cx, tab, "draft");
    let field = field_with_focus(&h, cx);
    h.press(cx, "home", 1);
    h.press(cx, "right", 2);
    h.frame(cx, |w, cx| {
        TestInput::new(handler(&field), w).compose_text(None, "ab", Some(1..1), cx);
    });
    let composing = ("fiabrst".to_owned(), Some(2..4), 3..3);
    assert_eq!(in_field(&h, cx, &field), composing);
    let was = place(&h, cx, tab, "draft").size.height;
    for percent in [150, 50, 200] {
        set(&h, cx, tab, percent);
        assert_eq!(in_field(&h, cx, &field), composing, "{percent}");
        assert_eq!(field_with_focus(&h, cx), field);
        // The toolkit's field is as much higher as the text in it is larger.
        let high = place(&h, cx, tab, "draft").size.height;
        let expected = was * (f32::from(percent) / 100.);
        assert!((high - expected).abs() <= px(1.), "{percent}: {high:?}");
    }

    // The hit find is at stays the one, and is not scrolled to.
    let (h, _, tab) = open_page(cx, &words()).await;
    let stays_there = |h: &Harness, cx: &mut TestAppContext| {
        let line = first_words(h, cx, tab)[0].expect("a line in view");
        for percent in [125, 80, 100] {
            set(h, cx, tab, percent);
            let [now, _] = word_below(h, cx, tab, line.0);
            let off = (now - line.1).abs();
            assert!(off <= px(1.), "{percent}: {now:?} {line:?}");
        }
    };
    h.update(cx, |w, cx| w.find_text("beside", cx));
    drawn(&h, cx);
    h.press(cx, "enter", 1);
    let says = |h: &Harness, cx: &mut TestAppContext| super::find::said(h, cx, tab);
    let at = says(&h, cx);
    wheel(&h, cx, tab, None, 200.);
    stays_there(&h, cx);
    assert_eq!(says(&h, cx), at);
    // So does the focus of a link that was scrolled away from.
    h.update(cx, |w, cx| w.close_find(cx));
    wheel(&h, cx, tab, None, -100_000.);
    h.frame(cx, |w, cx| w.focus_next(cx));
    drawn(&h, cx);
    let with_focus = |h: &Harness, cx: &mut TestAppContext| {
        in_square(h, cx, tab, |s, _| {
            let page = s.within("page");
            let elements = page.elements();
            let mut with_it = elements.iter().filter(|e| e.focused() == Some(true));
            let link = with_it.find(|e| e.role() == Some(Role::Link));
            link.and_then(|e| e.path().last().cloned())
        })
    };
    let link = with_focus(&h, cx);
    assert!(link.is_some());
    wheel(&h, cx, tab, None, 200.);
    stays_there(&h, cx);
    assert_eq!(with_focus(&h, cx), link);
}

/// A container is not as much higher as its text is longer: who reads the last lines in view of one whose top is
/// above the view goes on seeing the line they are at, whether they scrolled it or not.
#[gpui_kit::test]
async fn the_line_read_in_a_container_stays_in_sight(cx: &mut TestAppContext) {
    for scrolled in [0., 400.] {
        let (h, _, tab) = open_page(cx, &long_container()).await;
        resize(&h, cx, 800., 600.);
        wheel(&h, cx, tab, Some("scroll"), scrolled);
        // The last 100 of its 300 pixels are in view, at the top of the page area.
        let area = in_square(&h, cx, tab, |s, _| s.find("page").bounds());
        let top = place(&h, cx, tab, "scroll").top() - area.top();
        wheel(&h, cx, tab, None, f32::from(top) + 200.);
        let (words, _) = words_at(&h, cx, tab);
        let in_view = words.iter().filter(|(_, at)| at.top() >= area.top());
        let (reads, was) = in_view.min_by_key(|(n, _)| *n).expect("a line in view");
        assert!(LONG.contains(reads), "{reads}");
        let all = places(&h, cx, tab);
        for percent in [125, 200, 67, 50, 150, 100] {
            set(&h, cx, tab, percent);
            let (words, [area, container]) = words_at(&h, cx, tab);
            let (_, at) = words.iter().find(|(n, _)| n == reads).unwrap();
            assert!((at.top() - was.top()).abs() <= px(1.), "{percent}: {at:?}");
            let view = area.intersect(&container);
            let is_seen = at.top() >= view.top() - px(1.) && at.bottom() <= view.bottom() + px(1.);
            assert!(is_seen, "{scrolled}, {percent}: {at:?} in {view:?}");
        }
        // A size that comes back shows what it showed.
        for (path, is) in places(&h, cx, tab) {
            let off = (is.top() - all[&path].top()).abs();
            assert!(off <= px(1.), "{path}: {off:?}");
        }
    }
}

/// A container that the page was scrolled past has its reader's line where it was too: they find it there when
/// they scroll back.
#[gpui_kit::test]
async fn a_container_out_of_sight_keeps_its_line(cx: &mut TestAppContext) {
    let (h, _, tab) = open_page(cx, &long_container()).await;
    resize(&h, cx, 800., 900.);
    wheel(&h, cx, tab, Some("scroll"), 400.);
    let (words, [area, container]) = words_at(&h, cx, tab);
    let in_it = words
        .iter()
        .filter(|(n, at)| LONG.contains(n) && at.top() >= container.top());
    let (reads, at) = in_it.min_by_key(|(n, _)| *n).unwrap();
    let was = at.top() - container.top();
    wheel(&h, cx, tab, None, 1000.);
    assert!(place(&h, cx, tab, "scroll").bottom() < area.top());
    for percent in [125, 200, 50, 100] {
        set(&h, cx, tab, percent);
        let [_, is] = word_below(&h, cx, tab, *reads);
        assert!((is - was).abs() <= px(1.), "{percent}: {is:?} {was:?}");
    }
}

/// Who looks at a picture that fills the view goes on seeing that part of it, also when they come back to the
/// page.
#[gpui_kit::test]
async fn a_picture_that_fills_the_view_stays(cx: &mut TestAppContext) {
    let mut p = Page::default();
    let root = p.add(0, "box", "key=\"root\" flow=column gap=11px");
    let mut word = 0;
    let mut texts = |p: &mut Page| (0..4).for_each(|_| add_words(p, root, &mut word, 150));
    texts(&mut p);
    let picture = "key=\"picture\" src=\"/none.png\" image_width=700 image_height=900";
    p.text(root, "image", picture, "");
    texts(&mut p);
    let (h, server, tab) = open_page(cx, &p).await;
    resize(&h, cx, 800., 600.);
    let top = in_square(&h, cx, tab, |s, _| s.find("page").bounds().top());
    let down = place(&h, cx, tab, "picture").top() - top;
    // A tenth of it is above the view.
    wheel(&h, cx, tab, None, f32::from(down) + 90.);
    let stays = |h: &Harness, cx: &mut TestAppContext, what: &str| {
        let is = place(h, cx, tab, "picture");
        let part = (top - is.top()) / is.size.height;
        assert!((part - 0.1).abs() < 0.002, "{what}: {part}");
    };
    for percent in there_and_back() {
        set(&h, cx, tab, percent);
        stays(&h, cx, &percent.to_string());
    }
    server.answer("/b", scripted::Answer::frames(&doc_bytes("/b", "B")));
    go(&h, cx, "/b");
    h.ready(cx).await;
    set(&h, cx, tab, 200);
    p.serve(&server, "/page");
    h.press(cx, "secondary-[", 1);
    h.until(cx, "the page", |w, _| w.page_scroll().is_some())
        .await;
    stays(&h, cx, "gone back to");
}

/// What scrolls from side to side is at no line. It has room for all it holds at a smaller size, and is where it
/// was when that size is over, also if the page was scrolled meanwhile with the pointer over it.
#[gpui_kit::test]
async fn a_strip_is_where_it_was_when_the_size_comes_back(cx: &mut TestAppContext) {
    let (h, _, tab) = open_page(cx, &everything(false)).await;
    resize(&h, cx, 1200., 1500.);
    turn_wheel(&h, cx, tab, Some("wide"), point(px(300.), px(0.)));
    let along = |h: &Harness, cx: &mut TestAppContext| {
        place(h, cx, tab, "wide-0").left() - place(h, cx, tab, "wide").left()
    };
    assert_eq!(along(&h, cx), px(-300.));
    for (percent, is) in [(50, 0.), (100, -300.), (125, -375.), (100, -300.)] {
        set(&h, cx, tab, percent);
        assert_eq!(along(&h, cx), px(is), "{percent}");
        wheel(&h, cx, tab, Some("wide"), 10.);
    }
}

/// The toolkit has the corners of a checkbox as round as at the usual size, so a small one would be a circle, as
/// a radio button is.
#[gpui_kit::test]
async fn a_checkbox_is_no_circle_at_any_size(cx: &mut TestAppContext) {
    let (h, _, tab) = open_page(cx, &everything(false)).await;
    resize(&h, cx, 1000., 1900.);
    for percent in there_and_back() {
        set(&h, cx, tab, percent);
        let mark = in_square(&h, cx, tab, |s, _| {
            let page = s.within("page");
            let elements = page.elements();
            let mut marks = elements.iter().filter(|e| {
                let path = format!("{:?}", e.path());
                path.contains("rweb-check") && path.contains("\"check\"")
            });
            marks.next().expect("its mark").bounds()
        });
        let quads = h.frame(cx, |w, _| {
            let mark = mark.scale(w.scale_factor());
            let quads = w.painted_quads().into_iter();
            quads
                .filter(|q| mark.contains(&q.bounds.center()))
                .collect::<Vec<_>>()
        });
        let round = quads.iter().map(|q| {
            let corner = q.corner_radii.top_left.0 * 2. / q.bounds.size.width.0;
            (q.bounds.size.width.0, corner)
        });
        let round: Vec<_> = round.collect();
        assert!(!round.is_empty());
        assert!(
            round.iter().all(|(_, corner)| *corner < 0.7),
            "{percent}: {round:?}"
        );
    }
}

/// The node of the page of the active tab that has this id.
fn node(h: &Harness, cx: &mut TestAppContext, key: &str) -> NodeId {
    h.update(cx, |w, _| {
        let page = w.active().guest_page().expect("a page that runs");
        let tree = page.tree();
        let found = tree.walk().find(|(_, n, _)| n.props().key() == Some(key));
        found.expect("an element").0
    })
}

/// The text of a field of several lines is as far from its sides as that of one line above it, at each size, and
/// who presses there writes in it.
#[gpui_kit::test]
async fn the_room_around_the_text_of_a_field_goes_with_the_size(cx: &mut TestAppContext) {
    let (h, _, tab) = open_page(cx, &everything(false)).await;
    resize(&h, cx, 1000., 1900.);
    // From the top left of a field to its caret, in an empty one.
    let caret = |h: &Harness, cx: &mut TestAppContext, id: &'static str, at: Point<Pixels>| {
        let field = place(h, cx, tab, id);
        h.frame(cx, |w, cx| w.blur(cx));
        press_at(h, cx, field.origin + at);
        drawn(h, cx);
        let carets = h.frame(cx, |w, _| {
            let scale = w.scale_factor();
            let quads = w.painted_quads().into_iter();
            let within = quads.filter(|q| field.scale(scale).contains(&q.bounds.center()));
            let thin = within.filter(|q| q.bounds.size.width.0 <= 2. * scale);
            thin.map(|q| q.bounds.origin.map(|at| px(at.0 / scale)))
                .collect::<Vec<_>>()
        });
        assert_eq!(carets.len(), 1, "{id}");
        carets[0] - field.origin
    };
    for percent in there_and_back() {
        set(&h, cx, tab, percent);
        let by = f32::from(percent) / 100.;
        let middle = point(px(60. * by), px(10. * by));
        let (line, lines) = (caret(&h, cx, "name", middle), caret(&h, cx, "note", middle));
        assert!(
            (line.x - lines.x).abs() <= px(1.),
            "{percent}: {line:?} {lines:?}"
        );
        // The line around it is a pixel, and what is over the letters of a line is in it.
        let above = lines.y - px(8. * by + 1.);
        assert!(
            above >= px(-1.) && above <= px(4. * by),
            "{percent}: {lines:?}"
        );
        // Beside the text, right at the line around it.
        let beside = caret(&h, cx, "note", point(px(1.5), px(30. * by)));
        assert_eq!(beside, lines, "{percent}");
    }
}

/// The caret at the end of a text that is longer than its field stays where it is in that, and a field nobody is
/// writing in begins with the same letter.
#[gpui_kit::test]
async fn a_field_is_as_far_along_a_long_line_at_every_size(cx: &mut TestAppContext) {
    let (h, _, tab) = open_page(cx, &everything(false)).await;
    resize(&h, cx, 1000., 1900.);
    click(&h, cx, tab, "name");
    let long = "0123456789".repeat(20);
    h.types(cx, &long);
    drawn(&h, cx);
    let field = field_with_focus(&h, cx);
    // From the left of the field: where a letter begins, and how wide the field is.
    let at = |cx: &mut TestAppContext, letter: usize| {
        field.read_with(cx, |field, _| {
            let (all, letter) = (
                field.input_bounds(),
                field.range_to_bounds(&(letter..letter)),
            );
            (
                letter.expect("a letter").left() - all.left(),
                all.size.width,
            )
        })
    };
    let end = long.len();
    let (was, wide) = at(cx, end);
    assert!(was > wide - px(20.) && was <= wide, "{was:?} of {wide:?}");
    for percent in [125, 200, 100] {
        set(&h, cx, tab, percent);
        let (is, wide) = at(cx, end);
        assert!(
            is >= wide - px(20.) && is <= wide,
            "{percent}: {is:?} of {wide:?}"
        );
    }
    // In the middle of the text the caret has room to both sides.
    for _ in 0..70 {
        h.press(cx, "left", 1);
    }
    drawn(&h, cx);
    let (was, _) = at(cx, end - 70);
    for percent in [150, 200, 100, 50, 125] {
        set(&h, cx, tab, percent);
        let (is, wide) = at(cx, end - 70);
        assert!(is >= px(0.) && is <= wide, "{percent}: {is:?} of {wide:?}");
        // All of the text has room at half its size, so nothing of it is scrolled then, nor right after.
        if ![50, 125].contains(&percent) {
            assert!((is - was).abs() <= px(2.), "{percent}: {is:?}, {was:?}");
        }
    }
    h.frame(cx, |w, cx| w.blur(cx));
    drawn(&h, cx);
    let first = |cx: &mut TestAppContext| (0..end).find(|n| at(cx, *n).0 >= px(0.));
    let was = first(cx);
    assert!(was > Some(0));
    for percent in [125, 200, 100] {
        set(&h, cx, tab, percent);
        assert_eq!(first(cx), was, "{percent}");
    }
}

/// What can be pressed is called the text in it, or what its page calls it.
#[gpui_kit::test]
async fn the_controls_of_a_page_are_called_what_is_in_them(cx: &mut TestAppContext) {
    let mut p = Page::default();
    let root = p.add(0, "box", "key=\"root\" flow=column gap=7px");
    for (kind, key, set, says) in [
        ("button", "press", "", "Press"),
        ("button", "busy", "pending=true", "Wait"),
        ("button", "x", "label=\"Close\"", "×"),
        ("disclosure", "opens", "toggles=\"over\"", "More"),
        ("link_box", "card", "href=\"/c\"", "A card"),
        ("switch", "on", "", "On"),
    ] {
        let one = p.add(root, kind, &format!("key=\"{key}\" {set}"));
        p.text(one, "text", "", says);
    }
    let picture = "src=\"/none.png\" image_width=9 image_height=9";
    for (kind, key, set, label, says) in [
        ("button", "bin", "", "label=\"Delete\"", "a bin"),
        ("button", "mute", "", "", ""),
        ("button", "blank", "label=\" \"", "", ""),
        ("link_box", "mute-card", "href=\"/m\"", "", ""),
    ] {
        let one = p.add(root, kind, &format!("key=\"{key}\" {set}"));
        p.text(one, "image", &format!("{picture} {label}"), says);
    }
    let over = p.add(root, "menu", "key=\"over\"");
    for (kind, key, set) in [
        ("button", "keep", ""),
        ("checkbox", "tell", ""),
        ("box", "go", "clickable=true"),
    ] {
        let one = p.add(over, kind, &format!("key=\"{key}\" {set}"));
        p.text(one, "text", "", &format!("To {key}"));
    }
    let (h, _, tab) = open_page(cx, &p).await;
    let called = |h: &Harness, cx: &mut TestAppContext, id: &'static str| {
        in_square(h, cx, tab, |s, _| {
            let element = s.within("page").find(id);
            element.label().map(str::to_owned)
        })
    };
    for (id, says) in [
        ("press", "Press"),
        ("busy", "Wait"),
        ("x", "Close"),
        ("opens", "More"),
        ("card", "A card"),
        ("bin", "Delete"),
    ] {
        assert_eq!(called(&h, cx, id).as_deref(), Some(says));
    }
    // They have no name, and are not said to have one.
    for id in ["mute", "blank", "mute-card"] {
        assert_eq!(called(&h, cx, id), None, "{id}");
    }
    click(&h, cx, tab, "opens");
    for (id, says) in [("keep", "To keep"), ("tell", "To tell"), ("go", "To go")] {
        assert_eq!(called(&h, cx, id).as_deref(), Some(says));
    }
}

/// A field of several lines that its page has off is off in each frame, and no press has the caret in it.
#[gpui_kit::test]
async fn a_field_of_several_lines_can_be_off(cx: &mut TestAppContext) {
    let mut p = Page::default();
    let root = p.add(0, "box", "key=\"root\" flow=column gap=7px");
    p.add(root, "text_input", "key=\"name\"");
    p.add(root, "text_area", "key=\"note\" disabled=true");
    let (h, _, tab) = open_page(cx, &p).await;
    click(&h, cx, tab, "name");
    h.types(cx, "a");
    let note = node(&h, cx, "note");
    let field = h.update(cx, |w, _| w.text_area(note)).expect("its field");
    for _ in 0..3 {
        drawn(&h, cx);
        assert!(field.read_with(cx, |f, _| f.presentation().is_disabled()));
    }
    click(&h, cx, tab, "note");
    h.types(cx, "b");
    assert_eq!(field.read_with(cx, |f, _| f.value().to_string()), "");
}

/// A page with fields that it has off, by themselves and in a popover.
fn with_fields_off() -> Page {
    let mut p = Page::default();
    let root = p.add(0, "box", "key=\"root\" flow=column gap=7px");
    let opens = p.add(root, "disclosure", "key=\"opens\" toggles=\"over\"");
    p.text(opens, "text", "", "More");
    for (kind, key, set) in [
        ("text_input", "one", ""),
        ("text_input", "off", "disabled=true"),
        ("text_area", "off-too", "disabled=true"),
        ("text_area", "two", ""),
        ("text_area", "last-off", "disabled=true"),
        ("text_input", "three", ""),
    ] {
        p.add(root, kind, &format!("key=\"{key}\" {set}"));
    }
    let set = "key=\"over\" anchor=\"opens\" side=right padding_left=9px";
    let over = p.add(root, "popover", set);
    p.add(over, "text_input", "key=\"in-it\" disabled=true");
    let card = p.add(
        root,
        "box",
        "key=\"card\" padding_top=9px hover_background=#eeddccff",
    );
    p.add(card, "text_input", "key=\"in-card\" disabled=true");
    let lines: Vec<String> = (0..40).map(|n| format!("line {n}")).collect();
    let set = "key=\"long\" disabled=true";
    p.text(root, "text_area", set, &lines.join("\\n"));
    let set = "key=\"wide\" disabled=true";
    p.text(root, "text_input", set, &lines.concat());
    let ask = p.add(root, "disclosure", "key=\"ask\" toggles=\"sheet\"");
    p.text(ask, "text", "", "Ask");
    let sheet = p.add(root, "dialog", "key=\"sheet\" padding_top=8px");
    p.add(sheet, "text_input", "key=\"asked\"");
    p.add(sheet, "text_input", "key=\"asked-off\" disabled=true");
    p.add(root, "image", MORE);
    p
}

/// Such a field is a place in what is around it: that has the pointer in it, and takes the focus of a press.
#[gpui_kit::test]
async fn a_field_that_is_off_is_a_place_in_what_is_around_it(cx: &mut TestAppContext) {
    let (h, _, tab) = open_page(cx, &with_fields_off()).await;
    resize(&h, cx, 1000., 1100.);
    let is_over = |h: &Harness, cx: &mut TestAppContext| {
        let card = place(h, cx, tab, "card");
        h.frame(cx, |w, _| {
            let card = card.scale(w.scale_factor());
            let over = Hsla::from(rgba(0xeedd_ccff)).into();
            let mut drawn = w.painted_quads().into_iter();
            drawn.any(|q| q.bounds == card && q.background == over)
        })
    };
    assert!(!is_over(&h, cx));
    rest_on(&h, cx, tab, "in-card");
    assert!(is_over(&h, cx));
    rest_on(&h, cx, tab, "one");
    assert!(!is_over(&h, cx));

    // A press on the page, and what was typed in is no longer.
    for id in ["off", "off-too", "in-card"] {
        click(&h, cx, tab, "one");
        assert!(focused(&h, cx, tab, "one"));
        click(&h, cx, tab, id);
        assert!(
            !focused(&h, cx, tab, "one") && !focused(&h, cx, tab, id),
            "{id}"
        );
    }
    // In a dialog the keyboard stays there.
    click(&h, cx, tab, "ask");
    click(&h, cx, tab, "asked");
    click(&h, cx, tab, "asked-off");
    assert!(draws(&h, cx, tab, "sheet") && !focused(&h, cx, tab, "asked-off"));
    h.press(cx, "tab", 1);
    assert!(focused(&h, cx, tab, "asked"));
}

/// The wheel goes through the text of a field that is off, as through that of any other, and past one that has
/// no more of it than shows.
#[gpui_kit::test]
async fn the_wheel_goes_through_a_field_that_is_off(cx: &mut TestAppContext) {
    let (h, _, tab) = open_page(cx, &with_fields_off()).await;
    resize(&h, cx, 1000., 1100.);
    let page = |h: &Harness, cx: &mut TestAppContext| h.update(cx, |w, _| w.page_scroll()).unwrap();
    let long = node(&h, cx, "long");
    let long = h.update(cx, |w, _| w.text_area(long)).expect("its field");
    let down = |cx: &mut TestAppContext| long.read_with(cx, |f, _| f.scroll_offset().y);
    let at_top = page(&h, cx);
    wheel(&h, cx, tab, Some("long"), 40.);
    assert_eq!(down(cx), px(-40.));
    // Also before the next frame shows where it is.
    let position = place(&h, cx, tab, "long").center();
    h.frame(cx, |w, cx| {
        for _ in 0..3 {
            let turned = ScrollEvent {
                position,
                delta: ScrollDelta::Pixels(point(px(1.), px(-10.))),
                ..Default::default()
            };
            w.dispatch_event(turned.to_platform_input(), cx);
        }
    });
    drawn(&h, cx);
    assert_eq!(down(cx), px(-70.));
    wheel(&h, cx, tab, Some("long"), 9000.);
    let end = down(cx);
    assert!(end < px(-300.), "{end:?}");
    wheel(&h, cx, tab, Some("long"), 40.);
    assert_eq!((down(cx), page(&h, cx)), (end, at_top));
    wheel(&h, cx, tab, Some("long"), -9000.);
    assert_eq!(down(cx), px(0.));
    // From where it is, also when something else had it go back there.
    wheel(&h, cx, tab, Some("long"), 40.);
    long.update(cx, |f, cx| f.set_scroll_offset(point(px(0.), px(0.)), cx));
    drawn(&h, cx);
    wheel(&h, cx, tab, Some("long"), 10.);
    assert_eq!(down(cx), px(-10.));
    wheel(&h, cx, tab, Some("long"), -90.);
    assert_eq!(down(cx), px(0.));

    let wide = node(&h, cx, "wide");
    let wide = h.update(cx, |w, _| w.text_line(wide)).expect("its field");
    turn_wheel(&h, cx, tab, Some("wide"), point(px(50.), px(2.)));
    assert_eq!(wide.read_with(cx, |f, _| f.scroll_offset().x), px(-50.));
    assert_eq!(page(&h, cx), at_top);
    // Up and down is the page's there, and where all of a text shows.
    for id in ["wide", "off-too"] {
        let was = page(&h, cx);
        wheel(&h, cx, tab, Some(id), 11.);
        assert_ne!(page(&h, cx), was, "{id}");
    }
}

/// Tab goes past the fields that are off, both ways, from a field of one line and from one of several.
#[gpui_kit::test]
async fn tab_goes_past_the_fields_that_are_off(cx: &mut TestAppContext) {
    let (h, _, tab) = open_page(cx, &with_fields_off()).await;
    click(&h, cx, tab, "one");
    assert!(focused(&h, cx, tab, "one"));
    for (key, id) in [
        ("tab", "two"),
        ("tab", "three"),
        ("shift-tab", "two"),
        ("shift-tab", "one"),
    ] {
        h.press(cx, key, 1);
        assert!(focused(&h, cx, tab, id), "{key} to {id}");
    }
}

/// A press on a field that is off is one on the page: a popover it is not in closes, a square gets active, and
/// the right button has the menu of the page.
#[gpui_kit::test]
async fn a_press_on_a_field_that_is_off_is_heard_by_the_window(cx: &mut TestAppContext) {
    use super::menus::{is_open, right};
    let (h, server, tab) = open_page(cx, &with_fields_off()).await;
    for id in ["off", "off-too"] {
        click(&h, cx, tab, "opens");
        assert!(draws(&h, cx, tab, "over"));
        click(&h, cx, tab, "in-it");
        assert!(draws(&h, cx, tab, "over"), "it is in it");
        click(&h, cx, tab, id);
        assert!(!draws(&h, cx, tab, "over"), "{id}");

        let at = place(&h, cx, tab, id).center();
        right(&h, cx, at);
        assert!(is_open(&h, cx), "{id}");
        h.press(cx, "escape", 1);
    }
    fixture::serve_module(&server);
    fixture::serve_page(&server, "/draft", "/draft", CapabilityMask::EMPTY);
    let other = beside(&h, cx, "/draft").await;
    assert_eq!(active(&h, cx), other);
    click(&h, cx, tab, "off");
    assert_eq!(active(&h, cx), tab);
}

/// A field of several lines that nobody is writing in shows the same of its text.
#[gpui_kit::test]
async fn a_field_of_several_lines_is_as_far_down_at_every_size(cx: &mut TestAppContext) {
    let (h, _, tab) = open_page(cx, &everything(false)).await;
    resize(&h, cx, 1000., 1900.);
    click(&h, cx, tab, "note");
    for n in 0..9 {
        h.types(cx, &format!("line {n}"));
        h.press(cx, "enter", 1);
    }
    h.frame(cx, |w, cx| w.blur(cx));
    drawn(&h, cx);
    let note = node(&h, cx, "note");
    let field = h.update(cx, |w, _| w.text_area(note)).expect("its field");
    // Each line has seven letters, with the end of it.
    let line = |cx: &mut TestAppContext, n: usize| {
        let at = field.read_with(cx, |f, _| f.range_to_bounds(&(7 * n..7 * n + 1)));
        at.map(|at| at.top())
    };
    let down = field.read_with(cx, |f, _| f.scroll_offset().y);
    assert!(down < px(-50.), "{down:?}");
    let shown = |h: &Harness, cx: &mut TestAppContext| {
        let at = place(h, cx, tab, "note");
        let first = (0..9).find(|n| line(cx, *n).is_some_and(|y| y >= at.top()));
        let first = first.expect("a line in view");
        (first, line(cx, first).unwrap() - at.top())
    };
    let was = shown(&h, cx);
    for percent in [200, 125, 150, 100] {
        set(&h, cx, tab, percent);
        let is = shown(&h, cx);
        assert_eq!(is.0, was.0, "{percent}");
        let expected = was.1 * (f32::from(percent) / 100.);
        assert!(
            (is.1 - expected).abs() <= px(2.),
            "{percent}: {is:?} {was:?}"
        );
    }
}

/// So does one that comes back from behind a closed disclosure, whatever sizes the page had meanwhile.
#[gpui_kit::test]
async fn a_field_that_was_hidden_is_as_far_down_as_it_was(cx: &mut TestAppContext) {
    let mut p = Page::default();
    let root = p.add(0, "box", "key=\"root\" flow=column gap=7px");
    let opens = "key=\"opens\" checked=true toggles=\"more\"";
    let opens = p.add(root, "disclosure", opens);
    p.text(opens, "text", "", "More");
    let more = p.add(root, "box", "key=\"more\"");
    p.add(more, "text_area", "key=\"note\" label=\"Note\"");
    let (h, _, tab) = open_page(cx, &p).await;
    click(&h, cx, tab, "note");
    for n in 0..30 {
        h.types(cx, &format!("line {n}"));
        h.press(cx, "enter", 1);
    }
    h.frame(cx, |w, cx| w.blur(cx));
    drawn(&h, cx);
    let note = node(&h, cx, "note");
    let field = h.update(cx, |w, _| w.text_area(note)).expect("its field");
    let down = |cx: &mut TestAppContext| field.read_with(cx, |f, _| f.scroll_offset().y);
    let was = down(cx);
    assert!(was < px(-300.), "{was:?}");
    for sizes in [&[110, 125, 150][..], &[200, 100]] {
        click(&h, cx, tab, "opens");
        assert!(!draws(&h, cx, tab, "note"));
        for percent in sizes {
            set(&h, cx, tab, *percent);
        }
        click(&h, cx, tab, "opens");
        drawn(&h, cx);
        let by = f32::from(*sizes.last().unwrap()) / 100.;
        let is = down(cx);
        assert!((is - was * by).abs() <= px(2.), "{by}: {is:?} and {was:?}");
    }
}

/// A page can say that a text is larger than any number holds that its lines are counted with. It is drawn, as
/// far as there is anything of that to see.
#[gpui_kit::test]
async fn no_length_of_a_page_is_too_long_for_a_larger_size(cx: &mut TestAppContext) {
    for zeros in [14, 37] {
        let length = format!("3{}px", "0".repeat(zeros));
        let mut p = Page::default();
        let lengths = format!("key=\"root\" text_size={length} padding_left={length} gap={length}");
        let root = p.add(0, "box", &lengths);
        for _ in 0..3 {
            add_words(&mut p, root, &mut 0, 3);
            p.text(root, "text", "", "A text by itself");
        }
        let (h, _, tab) = open_page(cx, &p).await;
        for percent in [100, 200, 50] {
            set(&h, cx, tab, percent);
            assert!(draws(&h, cx, tab, "root"), "{length} at {percent}");
        }
    }
}
