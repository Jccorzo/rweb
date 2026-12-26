//! Interactive pages the browser's tests run as a guest module (`docs/GUEST.md`): a counter,
//! a page with every style, a page whose labels follow its state, a counter that outgrows a
//! text bound, a page nested too deep, a page that writes a text input's value, a page of
//! links and images, a page of nodes with keys, a page taller than a window, a page of scroll
//! containers, long lists, a page of what is hidden among them, pages of what shows over them, a
//! page that gets most of its text late, and pages that use a capability (`Navigator`,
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

/// Text with links inside a box that counts its clicks, a card that is a link and has a key, pictures,
/// and a link far below them. Clicking the box takes the first picture away, and adds a link that leads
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
                .shortcut("secondary-k")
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
    let looked = told.contains("look ");
    let look = tell("look ");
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
        // A key that the browser has a use for where no page does, and it clicks once.
        .child(
            button()
                .id("look")
                .shortcut("secondary-k")
                .disabled(looked)
                .on_click(move |_, _, cx| look(cx))
                .child("Look"),
        )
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

/// What shows over a page, declared where a box is cut or far away: words in a scroll container, with
/// what opens them, in a page taller than a window; and at its top a dialog that must be answered
/// and holds more than a window, with a text input, and what opens it. What the page was told is
/// counted.
#[page("/over")]
pub fn over(window: &mut Window, cx: &mut App) -> Div {
    let state = window.use_keyed_state("count", cx, |_, _| Big { n: 0 });
    let n = state.read(cx).n;
    let picture = |height| image("/none.png", 60, height, "");
    v_flex()
        .id("root")
        .gap_2()
        .child(div().id("n").child(format!("{n}")))
        .child(disclosure("must", false).id("ask").child("Ask"))
        .child(
            scroll()
                .id("box")
                .max_height(120)
                .child(disclosure("words", false).id("open").child("What is it?"))
                .child(
                    popover()
                        .id("words")
                        .child("A picture.")
                        .child(picture(300)),
                )
                .child(picture(500)),
        )
        .child(
            dialog()
                .id("must")
                .aria_label("Yes?")
                .must_answer()
                .child(text_input("").id("name").aria_label("Name"))
                .child(picture(2000))
                .child(
                    button()
                        .id("yes")
                        .closes()
                        .child("Yes")
                        .on_click(move |_, _, cx| {
                            state.update(cx, |v, cx| {
                                v.n += 1;
                                cx.notify();
                            });
                        }),
                ),
        )
        .child(picture(2000))
}

/// A dialog with a menu in it that a button opens, and beside it what opens the dialog and a button
/// that counts its presses.
#[page("/layers")]
pub fn layers(window: &mut Window, cx: &mut App) -> Div {
    let state = window.use_keyed_state("count", cx, |_, _| Big { n: 0 });
    let n = state.read(cx).n;
    v_flex()
        .id("root")
        .gap_2()
        .child(div().id("n").child(format!("{n}")))
        .child(
            button()
                .id("inc")
                .child("One more")
                .on_click(move |_, _, cx| {
                    state.update(cx, |v, cx| {
                        v.n += 1;
                        cx.notify();
                    });
                }),
        )
        .child(disclosure("sheet", false).id("ask").child("Ask"))
        .child(
            dialog()
                .id("sheet")
                .aria_label("A sheet")
                .child(text_input("").id("name").aria_label("Name"))
                .child(disclosure("choices", false).id("more").child("More"))
                .child(
                    menu()
                        .id("choices")
                        .aria_label("Choices")
                        .child(button().id("one").child("One"))
                        .child(button().id("two").child("Two")),
                )
                .child(heading(2).id("title").child("A sheet of its own")),
        )
}

/// A menu with a link in it that leads to no other page, and what opens it.
#[page("/menu")]
pub fn menu_of_links() -> Div {
    v_flex()
        .id("root")
        .child(disclosure("choices", false).id("more").child("More"))
        .child(
            menu().id("choices").aria_label("Choices").child(
                link_box("mailto:help@app.test")
                    .id("on")
                    .child("Write to us"),
            ),
        )
}

/// A menu whose button is in the middle of the page, from side to side, and more below it than a window
/// shows.
#[page("/middle")]
pub fn middle() -> Div {
    let opens = disclosure("choices", false).id("more").child("More");
    v_flex()
        .id("root")
        .child(h_flex().justify_center().child(opens))
        .child(
            menu()
                .id("choices")
                .aria_label("Choices")
                .child(button().id("one").child("One")),
        )
        .child(image("/none.png", 60, 3000, "").id("below"))
}

/// A page of several views' height: a button that counts its presses and a text input at the
/// top, a link in a text in the middle, and a button at the bottom.
#[page("/tall")]
pub fn tall(window: &mut Window, cx: &mut App) -> Div {
    let state = window.use_keyed_state("count", cx, |_, _| Big { n: 0 });
    let n = state.read(cx).n;
    let press = move |state: &Entity<Big>| {
        let state = state.clone();
        move |_: &ClickEvent, _: &mut Window, cx: &mut App| {
            state.update(cx, |v, cx| {
                v.n += 1;
                cx.notify();
            });
        }
    };
    let space = |id: &str| image("/none.png", 60, 2000, "").id(id.to_owned());
    v_flex()
        .id("root")
        .child(div().id("n").child(format!("{n}")))
        .child(button().id("first").child("First").on_click(press(&state)))
        .child(text_input("").id("field").aria_label("Field"))
        .child(space("above"))
        .child(
            paragraph()
                .id("text")
                .child("In the middle, ")
                .child(link("/b", "a link").id("middle")),
        )
        .child(space("below"))
        .child(button().id("last").child("Last").on_click(press(&state)))
}

/// Scroll containers, and room below them: one of pictures alone, one with another in it and
/// buttons in both, and one that scrolls from side to side with a link at its end.
#[page("/panels")]
pub fn panels(window: &mut Window, cx: &mut App) -> Div {
    let state = window.use_keyed_state("count", cx, |_, _| Big { n: 0 });
    let n = state.read(cx).n;
    let press = move |state: &Entity<Big>| {
        let state = state.clone();
        move |_: &ClickEvent, _: &mut Window, cx: &mut App| {
            state.update(cx, |v, cx| {
                v.n += 1;
                cx.notify();
            });
        }
    };
    let picture = |width, height| image("/none.png", width, height, "");
    v_flex()
        .id("root")
        .gap_2()
        .child(div().id("n").child(format!("{n}")))
        .child(
            scroll()
                .id("plain")
                .aria_label("Pictures")
                .max_height(100)
                .child(picture(60, 500).id("picture")),
        )
        .child(
            scroll()
                .id("outer")
                .max_height(200)
                .child(button().id("a").child("A").on_click(press(&state)))
                .child(
                    scroll()
                        .id("inner")
                        .max_height(100)
                        .child(picture(60, 300).id("top"))
                        .child(button().id("deep").child("Deep").on_click(press(&state))),
                )
                .child(picture(60, 300))
                .child(button().id("b").child("B").on_click(press(&state))),
        )
        .child(
            scroll()
                .horizontal()
                .id("wide")
                .child(picture(3000, 40).id("strip"))
                .child(link_box("/b").id("side").child("At the end")),
        )
        .child(
            scroll()
                .id("small")
                .max_height(100)
                .child(paragraph().id("words").child(
                    "In a window of the usual width this is a line or two, no more than the \
                     container shows, and nothing scrolls. In a narrow one the same words need \
                     many lines, more than there is room for, and the container does scroll.",
                )),
        )
        .child(picture(60, 2000).id("below"))
}

/// What a page with a long list holds.
struct Listing {
    rows: ViewportEvent,
    told: u32,
    open: bool,
    broken: bool,
}

/// How many rows the long lists have.
pub const ROWS: u32 = 1_000;

/// A long list of rows higher than they are said to be, and not all as high, between a text that
/// says which rows it was asked for and how often, and a button; `inside` puts the list in what
/// is around it. The first button makes every row higher; the second draws a row outside a list,
/// so the page stops.
fn listing(window: &mut Window, cx: &mut App, inside: impl FnOnce(Div) -> Div) -> Div {
    let state = window.use_keyed_state("listing", cx, |_, _| Listing {
        rows: ViewportEvent::start(10),
        told: 0,
        open: false,
        broken: false,
    });
    let s = state.read(cx);
    let (rows, open, broken) = (s.rows, s.open, s.broken);
    let told = format!("{} times, {} to {}", s.told, rows.first, rows.last);
    let (asked, opened, breaks) = (state.clone(), state.clone(), state.clone());
    let all =
        list(ROWS, 40)
            .id("list")
            .aria_label("Rows")
            .on_viewport(move |e, _, cx| {
                let e = *e;
                asked.update(cx, |v, cx| {
                    v.rows = e;
                    v.told += 1;
                    cx.notify();
                });
            })
            .children(rows.rows(ROWS).map(|i| {
                let height = 20 + 20 * (i % 3) + if open { 30 } else { 0 };
                row(i)
                    .id(format!("row-{i}"))
                    .child(image("/none.png", 60, height, ""))
                    .child(paragraph().child(
                        link(format!("/row/{i}"), format!("Row {i}")).id(format!("link-{i}")),
                    ))
            }))
            .child(
                list_rest()
                    .id("more")
                    .child(paragraph().child(link("/all", "Every row"))),
            );
    v_flex()
        .id("root")
        .child(div().id("told").child(told))
        .child(button().id("open").child("Open").on_click(move |_, _, cx| {
            opened.update(cx, |v, cx| {
                v.open = !v.open;
                cx.notify();
            });
        }))
        .child(
            button()
                .id("break")
                .child("Break")
                .on_click(move |_, _, cx| {
                    breaks.update(cx, |v, cx| {
                        v.broken = true;
                        cx.notify();
                    });
                }),
        )
        .children(broken.then(|| row(0)))
        .child(inside(all))
        .child(button().id("last").child("Last"))
}

/// A long list that scrolls with its page.
#[page("/rows")]
pub fn rows(window: &mut Window, cx: &mut App) -> Div {
    listing(window, cx, |list| list)
}

/// The list of [`rows`], which a disclosure with the key `o` opens, above something tall.
#[page("/closed")]
pub fn closed(window: &mut Window, cx: &mut App) -> Div {
    listing(window, cx, |list| {
        let show = disclosure("list", false).id("show").shortcut("o");
        let tall = image("/none.png", 60, 2000, "").id("tall");
        v_flex().child(show.child("Rows")).child(list).child(tall)
    })
}

/// A long list in a scroll container.
#[page("/boxed")]
pub fn boxed(window: &mut Window, cx: &mut App) -> Div {
    listing(window, cx, |list| {
        scroll().id("around").max_height(300).child(list)
    })
}

/// What the user opens and closes among what scrolls. In a container: a disclosure, with the key
/// `o`, of a long list whose rows each have more to open; and out of sight a button with the key
/// `g`, which counts. Then a container of a picture and of a box with a button, which a disclosure
/// after it opens. The rows and the second container have styles of states.
#[page("/folds")]
pub fn folds(window: &mut Window, cx: &mut App) -> Div {
    let state = window.use_keyed_state("listing", cx, |_, _| Listing {
        rows: ViewportEvent::start(10),
        told: 0,
        open: false,
        broken: false,
    });
    let count = window.use_keyed_state("count", cx, |_, _| Big { n: 0 });
    let (rows, told) = (state.read(cx).rows, state.read(cx).told);
    let told = format!("{told} times, {} to {}", rows.first, rows.last);
    let n = count.read(cx).n;
    let picture = |height| image("/none.png", 60, height, "");
    let rows = list(ROWS, 40)
        .id("rows")
        .on_viewport(move |e, _, cx| {
            let e = *e;
            state.update(cx, |v, cx| {
                v.rows = e;
                v.told += 1;
                cx.notify();
            });
        })
        .children(rows.rows(ROWS).map(|i| {
            let more = format!("more-{i}");
            row(i)
                .id(format!("row-{i}"))
                .hover(|s| s.bg(rgb(0xddeeff)))
                .child(
                    disclosure(more.clone(), false)
                        .id(format!("open-{i}"))
                        .child("More"),
                )
                .child(div().id(more).child(picture(100)))
        }))
        .child(list_rest().child("There are more."));
    v_flex()
        .id("root")
        .gap_2()
        .child(div().id("told").child(told))
        .child(div().id("n").child(format!("{n}")))
        .child(
            scroll()
                .id("around")
                .max_height(300)
                .child(
                    disclosure("rows", false)
                        .id("open")
                        .shortcut("o")
                        .child("Rows"),
                )
                .child(rows)
                .child(picture(1000).id("between"))
                .child(button().id("far").shortcut("g").child("Count").on_click(
                    move |_, _, cx| {
                        count.update(cx, |v, cx| {
                            v.n += 1;
                            cx.notify();
                        });
                    },
                )),
        )
        .child(
            scroll()
                .id("plain")
                .max_height(100)
                .hover(|s| s.bg(rgb(0xffeedd)))
                .focus(|s| s.bg(rgb(0xeeffdd)))
                .child(picture(500).id("picture"))
                .child(
                    div()
                        .id("extra")
                        .child(button().id("inside").child("Inside")),
                ),
        )
        .child(disclosure("extra", false).id("show").child("Extra"))
        .child(picture(2000).id("below"))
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

/// How long [`late`] waits. Not a time that passes while a test waits for something else: its clock goes on by
/// some seconds then.
pub const LATE: std::time::Duration = std::time::Duration::from_secs(90);

/// How many texts a page shows, and whether it waits for the others.
struct Late {
    texts: usize,
    waits: bool,
}

/// Long texts of many short links, each with its number. The first of them are there at once, and the rest
/// comes [`LATE`].
#[page("/late")]
pub fn late(window: &mut Window, cx: &mut App) -> Div {
    let state = window.use_keyed_state("late", cx, |_, _| Late {
        texts: 8,
        waits: false,
    });
    if !state.read(cx).waits {
        state.update(cx, |late, _| late.waits = true);
        let state = state.clone();
        cx.spawn(async move |cx| {
            if rweb::timer::after(LATE).await.is_ok() {
                state.update(cx, |late, cx| {
                    late.texts = 24;
                    cx.notify();
                });
            }
        })
        .detach();
    }
    let text = |text: usize| {
        let words = (text * 50..text * 50 + 50).map(|n| {
            let says = ["a", "word", "beside", "another"][n % 4];
            link("/b", says).id(format!("w-{n}"))
        });
        words.fold(paragraph().id(format!("p-{text}")), |p, word| {
            p.child(word).child(" ")
        })
    };
    v_flex()
        .id("root")
        .children((0..state.read(cx).texts).map(text))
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
    counter,
    styled,
    labels,
    growing,
    too_deep,
    navigate,
    clipboard,
    draft,
    links,
    keys,
    over,
    layers,
    middle,
    menu_of_links,
    tall,
    panels,
    rows,
    closed,
    boxed,
    folds,
    late
);
