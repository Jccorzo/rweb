//! Interactive pages the browser's tests run as a guest module (`docs/GUEST.md`): a counter,
//! a page with every style, a page whose labels follow its state, a counter that outgrows a
//! text bound, a page nested too deep, a page that writes a text input's value, a page of
//! links and images, a page of nodes with keys, and pages that use a capability (`Navigator`,
//! `ClipboardRead`).
//!
//! ```text
//! cargo run -p rweb-guest-build -- rweb-fixture-guest
//! ```
//!
//! A test serves the module and announces it in a scripted page stream. Its one server
//! function is never called: its body holds text only the server build has, which no guest
//! module may contain.

#![forbid(unsafe_code)]
#![deny(missing_docs)]

use std::rc::Rc;

use rweb::prelude::*;

/// The counter's state.
pub struct Count {
    /// The number shown.
    pub n: u32,
    /// A note shown under it.
    pub note: String,
}

/// A counter: its number, a note, and a button that adds one.
#[page("/counter")]
pub fn counter(window: &mut Window, cx: &mut App) -> Div {
    let state = window.use_keyed_state("count", cx, |_, _| Count {
        n: 0,
        note: "idle".to_string(),
    });
    let s = state.read(cx);
    let inc = state.clone();
    v_flex()
        .id("root")
        .gap_2()
        .child(div().id("n").child(format!("{}", s.n)))
        .child(div().id("note").child(s.note.clone()))
        .child(
            div()
                .id("inc")
                .aria_label("Add one")
                .cursor_pointer()
                .child("+1")
                .on_click(move |_, _, cx| {
                    inc.update(cx, |v, cx| {
                        v.n += 1;
                        cx.notify();
                    });
                }),
        )
}

/// Every style, alone and together. (Color styles are not part of the native mapping
/// (`rweb::view`), so they are left out.)
#[page("/styled")]
pub fn styled() -> Div {
    v_flex()
        .id("root")
        .size_full()
        .p_4()
        .gap_4()
        .child(
            h_flex()
                .id("bar")
                .gap_1()
                .px_2()
                .py_1()
                .justify_between()
                .border_1()
                .rounded_md()
                .child(div().font_bold().text_lg().child("Title"))
                .child(div().text_sm().child("sub")),
        )
        .child(
            div()
                .flex()
                .flex_col()
                .gap_2()
                .flex_1()
                .w_full()
                .items_center()
                .justify_center()
                .child(div().p_1().text_xl().child("big"))
                .child(div().h_full().flex_row().p_2().child("row"))
                .child(div().flex_col().flex().child("col")),
        )
        .child(div().cursor_pointer().child("no id").on_click(|_, _, _| {}))
        .child(div().id("empty"))
        .child(
            h_flex()
                .gap_2()
                .p_4()
                .px_2()
                .flex()
                .flex_col()
                .text_xl()
                .font_bold()
                .rounded_md()
                .justify_between()
                .size_full(),
        )
}

/// What a page that uses a capability shows: the outcome of its last use.
pub struct Status {
    /// The text shown.
    pub text: String,
}

/// A status whose label follows it, and a button whose text looks like markup: it asks the
/// browser to go to `/x`.
#[page("/labels")]
pub fn labels(c: Navigator, window: &mut Window, cx: &mut App) -> Div {
    let state = window.use_keyed_state("status", cx, |_, _| Status {
        text: "idle".to_string(),
    });
    let text = state.read(cx).text.clone();
    let c = Rc::new(c);
    div()
        .id("root")
        .child(div().id("status").aria_label(text.clone()).child(text))
        .child(div().id("go").child("<b>go</b>").on_click(move |_, _, cx| {
            let c = c.clone();
            cx.spawn(async move |_| {
                let _ = c.go("/x").await;
            })
            .detach();
        }))
}

/// The growing counter's state.
pub struct Big {
    /// The number shown.
    pub n: u32,
}

/// A counter whose number grows by a thousand a click: past a text bound of three bytes after
/// the first.
#[page("/grow")]
pub fn growing(window: &mut Window, cx: &mut App) -> Div {
    let state = window.use_keyed_state("count", cx, |_, _| Big { n: 1 });
    let n = state.read(cx).n;
    let inc = state.clone();
    div()
        .id("root")
        .child(div().id("n").child(format!("{n}")))
        .child(div().id("inc").child("+").on_click(move |_, _, cx| {
            inc.update(cx, |v, cx| {
                v.n += 1000;
                cx.notify();
            });
        }))
}

/// A page nested deeper than the view format allows, from its first render.
#[page("/deep")]
pub fn too_deep() -> Div {
    let mut inner = div().child("bottom");
    for _ in 0..300 {
        inner = div().child(inner);
    }
    inner
}

/// A text input whose value the page holds and writes: every edit is reported to it, and a
/// button makes what it holds upper case. The input is off while the page holds `OFF`. A
/// select has no handler.
#[page("/draft")]
pub fn draft(window: &mut Window, cx: &mut App) -> Div {
    let state = window.use_keyed_state("draft", cx, |_, _| Status {
        text: "first".to_string(),
    });
    let text = state.read(cx).text.clone();
    let (edit, upper) = (state.clone(), state.clone());
    v_flex()
        .id("root")
        .child(div().id("held").child(text.clone()))
        .child(
            text_input(text.clone())
                .id("draft")
                .aria_label("Draft")
                .disabled(text == "OFF")
                .report(Report::Edit)
                .on_input(move |e, _, cx| {
                    let value = e.value.clone();
                    edit.update(cx, |v, cx| {
                        v.text = value;
                        cx.notify();
                    });
                }),
        )
        .child(
            button()
                .id("upper")
                .child("Upper case")
                .on_click(move |_, _, cx| {
                    upper.update(cx, |v, cx| {
                        v.text = v.text.to_uppercase();
                        cx.notify();
                    });
                }),
        )
        .child(
            select(Some("s"))
                .id("size")
                .option("s", "Small")
                .option("l", "Large"),
        )
}

/// Where the pictures of [`links`] are: one its server has, one it answers with something else,
/// and one on another origin.
pub const PICTURES: [&str; 3] = ["/dot.png", "/broken.png", "https://elsewhere.test/dot.png"];

/// Text with links inside a box that counts its clicks, a card that is a link, pictures, and a
/// link far below them. Clicking the box takes the first picture away, and adds a link that leads
/// nowhere a browser goes.
#[page("/links")]
pub fn links(window: &mut Window, cx: &mut App) -> Div {
    let state = window.use_keyed_state("count", cx, |_, _| Big { n: 0 });
    let n = state.read(cx).n;
    let inc = state.clone();
    let [dot, broken, elsewhere] = PICTURES;
    let mut text = paragraph()
        .id("text")
        .child("Go to the ")
        .child(link("/b", "next page").id("next"))
        .child(", or to ")
        .child(link("https://elsewhere.test/", "another site").id("away"));
    if n > 0 {
        text = text
            .child(", or ")
            .child(link("mailto:help@elsewhere.test", "write").id("write"));
    }
    let mut page = v_flex()
        .id("root")
        .child(div().id("n").child(format!("{n}")))
        .child(
            div()
                .id("box")
                .p_2()
                .on_click(move |_, _, cx| {
                    inc.update(cx, |v, cx| {
                        v.n += 1;
                        cx.notify();
                    });
                })
                .child(text.child(".")),
        )
        .child(
            link_box("/c")
                .id("card")
                .child(heading(2).child("A card"))
                .child(paragraph().child("All of it leads there.")),
        )
        .child(image(broken, 60, 40, "Broken").id("broken"))
        .child(image(elsewhere, 60, 40, "Elsewhere").id("elsewhere"));
    if n == 0 {
        page = page.child(image(dot, 60, 40, "A dot").id("dot"));
    }
    page.child(image(elsewhere, 60, 4000, "").id("space"))
        .child(link_box("/far").id("far").child("Far below"))
}

/// A node of each kind a key can click, each with a key of its own, in a form with a text input;
/// and what the page was told of, in order.
#[page("/keys")]
pub fn keys(window: &mut Window, cx: &mut App) -> Div {
    let state = window.use_keyed_state("told", cx, |_, _| Status {
        text: String::new(),
    });
    let told = state.read(cx).text.clone();
    let marked = told.matches("mark ").count() % 2 == 1;
    let tell = |what: &'static str| {
        let state = state.clone();
        move |cx: &mut App| {
            state.update(cx, |v, cx| {
                v.text.push_str(what);
                cx.notify();
            });
        }
    };
    let (submit, send, tap, mark) = (tell("submit "), tell("send "), tell("box "), tell("mark "));
    form()
        .id("form")
        .gap_2()
        .on_submit(move |_, _, cx| submit(cx))
        .child(div().id("told").child(told))
        .child(text_input("").id("words").name("words"))
        .child(
            button()
                .id("send")
                .shortcut("secondary-enter")
                .on_click(move |_, _, cx| send(cx))
                .child("Send"),
        )
        .child(button().id("go").submit().child("Go"))
        .child(
            div()
                .id("box")
                .shortcut("b")
                .on_click(move |_, _, cx| tap(cx))
                .child("Box"),
        )
        .child(
            checkbox(marked)
                .id("mark")
                .shortcut("x")
                .on_change(move |_, _, cx| mark(cx))
                .child("Mark"),
        )
        .child(
            disclosure("more", false)
                .id("open")
                .shortcut("?")
                .child("More"),
        )
        .child(div().id("more").child("What more there is."))
        .child(link_box("/b").id("card").shortcut("g").child("Go on"))
}

/// Where [`navigate`] asks to go: `place` on another origin.
pub const ELSEWHERE: &str = "http://localhost:4000";

/// A status, and a button that asks the browser to go to `place` on [`ELSEWHERE`].
#[page("/nav/{place}")]
pub fn navigate(place: String, c: Navigator, window: &mut Window, cx: &mut App) -> Div {
    let state = window.use_keyed_state("status", cx, |_, _| Status {
        text: "idle".to_string(),
    });
    let st = state.clone();
    let c = Rc::new(c);
    let target = format!("{ELSEWHERE}/{place}");
    div()
        .id("root")
        .child(
            div()
                .id("status")
                .aria_label(state.read(cx).text.clone())
                .child(state.read(cx).text.clone()),
        )
        .child(div().id("go").child("go").on_click(move |_, _, cx| {
            let (st, c, target) = (st.clone(), c.clone(), target.clone());
            cx.spawn(async move |cx| {
                let text = match c.go(&target).await {
                    Ok(()) => "asked".to_string(),
                    Err(e) => e,
                };
                st.update(cx, |v, cx| {
                    v.text = text;
                    cx.notify();
                });
            })
            .detach();
        }))
}

/// A status, and a button that reads the clipboard into it.
#[page("/clipboard")]
pub fn clipboard(c: ClipboardRead, window: &mut Window, cx: &mut App) -> Div {
    let state = window.use_keyed_state("status", cx, |_, _| Status {
        text: "idle".to_string(),
    });
    let st = state.clone();
    let c = Rc::new(c);
    div()
        .id("root")
        .child(
            div()
                .id("status")
                .aria_label(state.read(cx).text.clone())
                .child(state.read(cx).text.clone()),
        )
        .child(div().id("read").child("read").on_click(move |_, _, cx| {
            let (st, c) = (st.clone(), c.clone());
            cx.spawn(async move |cx| {
                let text = match c.read().await {
                    Ok(t) => t,
                    Err(e) => format!("err: {e}"),
                };
                st.update(cx, |v, cx| {
                    v.text = text;
                    cx.notify();
                });
            })
            .detach();
        }))
}

/// Text only the server build has: a server function's body reaches it, so the guest module
/// never holds it.
#[cfg_attr(not(feature = "ssr"), allow(dead_code))]
const SERVER_ONLY: &str = "fixture-server-only-W4n8";

/// A server function whose body only the server build compiles.
#[server(idempotent)]
pub async fn server_word() -> Result<String, RpcError> {
    Ok(SERVER_ONLY.to_owned())
}

rweb::guest_pages!(
    counter, styled, labels, growing, too_deep, navigate, clipboard, draft, links, keys
);
