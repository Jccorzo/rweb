//! How large the texts of a tab are, in the window: the commands and their keys, what they do to the web view
//! of an HTML page, when they are offered, and the button in the header that undoes them.

use gpui_kit::accesskit::Role;
use gpui_kit::{Action, Keystroke, SharedString};
use rweb_browser::gpui::{ToggleMenu, ToggleShortcuts};
use rweb_browser::text_size::TextSize;
use rweb_webview::scripted::{Call, ScriptedFactory, ScriptedSurface};

use super::bar::{at, border, double_click_at, label, resize, tab_to};
use super::commands::{act, called, offered};
use super::find::said;
use super::gestures::typing;
use super::web_views::{generation, html_squares, html_tabs, html_tabs_by, native};
use super::*;

/// The commands, in their order.
const TITLES: [&str; 3] = ["Larger Text", "Smaller Text", "Normal Size"];

/// Which of these can be done now.
fn can(h: &Harness, cx: &mut TestAppContext) -> [bool; 3] {
    let offered = offered(h, cx);
    TITLES.map(|title| offered.iter().any(|command| command.title == title))
}

/// How large the texts of `tab` are, in percent.
fn percent(h: &Harness, cx: &mut TestAppContext, tab: TabKey) -> u16 {
    h.update(cx, |w, _| w.text_size(tab).percent())
}

fn set(h: &Harness, cx: &mut TestAppContext, tab: TabKey, percent: u16) {
    let size = TextSize::of_percent(percent).expect("a step");
    h.update(cx, |w, cx| w.set_text_size(tab, size, cx));
    drawn(h, cx);
}

/// The zooms `view` was told since it was asked last.
fn zooms(view: &ScriptedSurface) -> Vec<f64> {
    let told = view.take_calls().into_iter().filter_map(|call| match call {
        Call::SetZoom(factor) => Some(factor),
        _ => None,
    });
    told.collect()
}

#[gpui_kit::test]
async fn the_keys_make_the_text_of_the_active_square_larger_and_smaller(cx: &mut TestAppContext) {
    let (h, views) = html_squares(cx).await;
    let [(one, first), (two, second)] = &views;
    let sizes = |cx: &mut TestAppContext| [one, two].map(|tab| percent(&h, cx, *tab));
    assert_eq!(can(&h, cx), [true, true, false]);
    for (keys, is) in [
        ("secondary-=", 110),
        ("secondary-+", 125),
        ("secondary-=", 150),
        ("secondary--", 125),
        ("secondary-0", 100),
        ("secondary-0", 100),
        ("secondary--", 90),
    ] {
        h.press(cx, keys, 1);
        assert_eq!(sizes(cx), [100, is], "{keys}");
    }
    // Its web view is told of each change, and that of the other square of none.
    assert_eq!(zooms(second), [1.1, 1.25, 1.5, 1.25, 1.0, 0.9]);
    assert!(zooms(first).is_empty());
    assert_eq!(can(&h, cx), [true, true, true]);

    // A size for each square, up to the last step and down to the first.
    stage(&h, cx, StageMove::Focus(*one));
    assert_eq!(can(&h, cx), [true, true, false]);
    h.press(cx, "secondary-=", 5);
    assert_eq!(sizes(cx), [200, 90]);
    assert_eq!(can(&h, cx), [false, true, true]);
    h.press(cx, "secondary-=", 1);
    h.press(cx, "secondary--", 9);
    assert_eq!(sizes(cx), [50, 90]);
    assert_eq!(can(&h, cx), [true, false, true]);
    zooms(first);
    h.press(cx, "secondary--", 1);
    assert_eq!((sizes(cx), zooms(first)), ([50, 90], vec![]));
    // The items of the application's menus, and the rows of the sheet, are the same commands.
    for (title, is) in TITLES.into_iter().zip([67, 50, 100]) {
        act(&h, cx, (called(title).action)());
        assert_eq!(sizes(cx), [is, 90], "{title}");
    }
}

/// The window is drawn anew for another size, and for none that is the same.
#[gpui_kit::test]
async fn another_size_has_the_window_drawn_anew(cx: &mut TestAppContext) {
    let (h, [_, (tab, _)]) = html_squares(cx).await;
    let told = Rc::new(Cell::new(0));
    let counts = told.clone();
    let view = h.view.clone();
    cx.update(|cx| {
        cx.observe(&view, move |_, _| counts.set(counts.get() + 1))
            .detach()
    });
    let size = |percent| TextSize::of_percent(percent).unwrap();
    for (percents, times) in [(&[100][..], 0), (&[125], 1), (&[125], 0), (&[150, 80], 1)] {
        told.set(0);
        h.update(cx, |w, cx| {
            for percent in percents {
                w.set_text_size(tab, size(*percent), cx);
            }
        });
        assert_eq!(told.get(), times, "{percents:?}");
    }
}

/// Presses the key that is called `key` with the secondary one, which types `types` by itself.
fn press_typing(h: &Harness, cx: &mut TestAppContext, key: &str, types: &str) {
    h.frame(cx, |w, cx| {
        let os = cx.platform_info().os;
        let held = Keystroke::parse_with_os("secondary-x", os).unwrap();
        let pressed = Keystroke {
            key: key.to_owned(),
            key_char: Some(types.to_owned()),
            ..held
        };
        w.dispatch_keystroke(pressed, cx);
    });
}

/// Plus is a key of its own on some keyboards, on many it needs Shift, which GPUI leaves out where a sign comes
/// of it, and the pad with the digits has one that is called otherwise and says what it types.
#[gpui_kit::test]
async fn plus_and_minus_are_those_of_the_pad_with_the_digits_too(cx: &mut TestAppContext) {
    let (h, [_, (tab, _)]) = html_squares(cx).await;
    for (key, types, is) in [
        ("add", "+", 110),
        ("add", "+", 125),
        ("subtract", "-", 110),
        ("0", "0", 100),
    ] {
        press_typing(&h, cx, key, types);
        assert_eq!(percent(&h, cx, tab), is, "{key}");
    }
}

/// The keys mean the same wherever the focus is, and are never typed.
#[gpui_kit::test]
async fn the_keys_are_the_browser_s_from_a_web_view_and_from_a_field(cx: &mut TestAppContext) {
    let (h, views) = html_squares(cx).await;
    let [(one, _), (two, _)] = views;
    let native = native(&h, cx);
    let first = generation(&h, cx, one);
    for types in [false, true] {
        stage(&h, cx, StageMove::Focus(two));
        if types {
            h.press(cx, "secondary-l", 1);
            h.types(cx, "x");
        }
        // The user clicked in the first, which the window is not told of. It keeps the keyboard.
        for (keys, is) in [("secondary-+", 110), ("secondary--", 100)] {
            native.generation.set(first);
            h.press(cx, keys, 1);
            assert_eq!(percent(&h, cx, one), is, "{keys}");
            assert_eq!(active(&h, cx), one);
            assert_eq!(native.generation.get(), first);
        }
        h.press(cx, "secondary-=", 1);
        native.generation.set(first);
        h.press(cx, "secondary-0", 1);
        assert_eq!([one, two].map(|tab| percent(&h, cx, tab)), [100, 100]);
        native.generation.set(None);
    }
    // While an address is typed they are for its page.
    stage(&h, cx, StageMove::Focus(two));
    let field = field_with_focus(&h, cx);
    let was = in_field(&h, cx, &field);
    assert_eq!(was.0, "x");
    for (keys, is) in [
        ("secondary-=", 110),
        ("secondary-0", 100),
        ("secondary--", 90),
    ] {
        h.press(cx, keys, 1);
        assert_eq!(percent(&h, cx, two), is, "{keys}");
    }
    assert_eq!(in_field(&h, cx, &field), was);
}

/// A web view without a zoom has the commands all the same, as those that cannot be done now, and no
/// button. The tab keeps its size for the next page.
#[gpui_kit::test]
async fn a_page_that_does_not_follow_the_size_is_offered_none(cx: &mut TestAppContext) {
    let server = scripted::Server::default();
    let factory = ScriptedFactory::new().without_zoom();
    let (h, [(plain, view)]) = html_tabs_by(cx, &server, factory).await;
    stage(&h, cx, StageMove::Focus(plain));
    for size in [100, 150] {
        set(&h, cx, plain, size);
        assert_eq!(can(&h, cx), [false; 3]);
        for keys in ["secondary-=", "secondary--", "secondary-0"] {
            h.press(cx, keys, 1);
        }
        assert_eq!(percent(&h, cx, plain), size);
        assert!(at(&h, cx, plain, "text-size").is_none());
    }
    assert_eq!(view.zoom(), 1.0);
    server.answer("/doc", scripted::Answer::frames(&doc_bytes("/doc", "Doc")));
    go(&h, cx, "/doc");
    h.until(cx, "the document", |w, _| {
        matches!(w.active().load_state(), LoadState::Ready { .. })
    })
    .await;
    drawn(&h, cx);
    assert_eq!(can(&h, cx), [true; 3]);
    assert_eq!(
        label(&h, cx, plain, "text-size"),
        "Text 150%, back to normal"
    );
}

/// All that the window draws itself follows the size: a document, an interactive page, a scene, of which the
/// words over it do, and what the browser says where there is no page.
#[gpui_kit::test]
async fn whatever_the_window_draws_is_offered_them(cx: &mut TestAppContext) {
    use rweb::data::PageData;
    use rweb::scene::{Camera3d, OrbitControls, Scene3dDesc};
    let server = scripted::Server::default();
    let (h, tabs) = squares(cx, &server, &["/draft"]).await;
    resize(&h, cx, 1600., 700.);
    server.answer("/doc", scripted::Answer::frames(&doc_bytes("/doc", "Doc")));
    let scene = Scene3dDesc::new(Camera3d::perspective(45.0).orbit(OrbitControls::default()));
    let scene = scripted::data_page("/scene", &PageData::Scene(Box::new(scene)));
    server.answer("/scene", scripted::Answer::frames(&scene));
    let mut all = tabs;
    for path in ["/doc", "/scene"] {
        all.push(beside(&h, cx, path).await);
    }
    // An empty one.
    stage(&h, cx, StageMove::Open { beside: None });
    all.push(active(&h, cx));
    for (n, tab) in all.iter().enumerate() {
        stage(&h, cx, StageMove::Solo(*tab));
        assert_eq!(can(&h, cx), [true, true, false], "{n}");
        assert!(at(&h, cx, *tab, "text-size").is_none());
        for (keys, is) in [("secondary-=", 110), ("secondary-+", 125)] {
            h.press(cx, keys, 1);
            assert_eq!(percent(&h, cx, *tab), is, "{n}");
        }
        assert_eq!(can(&h, cx), [true; 3], "{n}");
        assert_eq!(
            label(&h, cx, *tab, "text-size"),
            "Text 125%, back to normal"
        );
        h.press(cx, "secondary-0", 1);
        assert_eq!(percent(&h, cx, *tab), 100, "{n}");
        h.press(cx, "secondary--", 1);
        assert_eq!(percent(&h, cx, *tab), 90, "{n}");
    }
}

#[gpui_kit::test]
async fn a_button_in_the_header_says_the_size_and_undoes_it(cx: &mut TestAppContext) {
    let (h, views) = html_squares(cx).await;
    let [(one, first), (two, _)] = &views;
    let (one, two) = (*one, *two);
    resize(&h, cx, 1400., 700.);
    assert!(at(&h, cx, one, "text-size").is_none() && at(&h, cx, two, "text-size").is_none());
    set(&h, cx, one, 125);
    set(&h, cx, two, 80);
    assert_eq!(label(&h, cx, one, "text-size"), "Text 125%, back to normal");
    assert_eq!(label(&h, cx, two, "text-size"), "Text 80%, back to normal");
    let role = in_square(&h, cx, one, |s, _| s.find("text-size").role());
    assert_eq!(role, Some(Role::Button));
    // It is behind the address and before what is done with the square, and what find found is behind it.
    h.update(cx, |w, cx| w.find_text("page", cx));
    let order = ["url", "text-size", "hits", "lock"].map(|id| at(&h, cx, one, id).unwrap());
    assert!(
        order.is_sorted_by(|a, b| a.right() <= b.left()),
        "{order:?}"
    );
    assert!(said(&h, cx, one).is_some());
    h.update(cx, |w, cx| w.close_find(cx));

    // It is for its own square, whichever is the active one by then.
    zooms(first);
    let there = at(&h, cx, one, "text-size").unwrap().center();
    click_while_active_goes_to(&h, cx, there, two);
    assert_eq!([one, two].map(|tab| percent(&h, cx, tab)), [100, 80]);
    assert_eq!(zooms(first), [1.0]);
    // Nothing of a double click on it is for the header.
    set(&h, cx, one, 125);
    zooms(first);
    double_click_at(&h, cx, there);
    rest(&h, cx);
    assert_eq!([one, two].map(|tab| percent(&h, cx, tab)), [100, 80]);
    assert_eq!(zooms(first), [1.0]);
    assert!(at(&h, cx, one, "text-size").is_none());
    let on_screen = h.update(cx, |w, _| w.tabs().desks().on_screen());
    assert_eq!(on_screen, [one, two]);

    // The keyboard comes to it, and has a place when it is gone.
    stage(&h, cx, StageMove::Focus(two));
    tab_to(&h, cx, two, "text-size");
    h.press(cx, "enter", 1);
    drawn(&h, cx);
    assert_eq!(percent(&h, cx, two), 100);
    assert!(at(&h, cx, two, "text-size").is_none());
    assert_eq!(active(&h, cx), two);
    h.press(cx, "secondary-=", 1);
    assert_eq!(percent(&h, cx, two), 110);
}

/// The button goes with the press of it, and with the command that does the same. Who has the keyboard on it goes
/// on where they were in the page.
#[gpui_kit::test]
async fn the_page_has_the_keyboard_again_after_the_button(cx: &mut TestAppContext) {
    let server = scripted::Server::default();
    let (h, tabs) = squares(cx, &server, &["/draft"]).await;
    let tab = tabs[0];
    click(&h, cx, tab, "draft");
    let field = field_with_focus(&h, cx);
    for (from, key) in [(125, "enter"), (125, "secondary-0"), (90, "secondary-=")] {
        set(&h, cx, tab, from);
        // Not through the page.
        h.press(cx, "f6", 1);
        tab_to(&h, cx, tab, "text-size");
        h.press(cx, key, 1);
        assert_eq!(percent(&h, cx, tab), 100, "{key}");
        assert_eq!(field_with_focus(&h, cx), field, "{key}");
    }
    // So it is with the row that does the same, wherever that is.
    set(&h, cx, tab, 125);
    h.press(cx, "f6", 1);
    tab_to(&h, cx, tab, "text-size");
    h.press(cx, "secondary-?", 1);
    h.frame(cx, |w, cx| {
        w.within("shortcuts").click("command-normal-size", cx)
    });
    assert_eq!(percent(&h, cx, tab), 100);
    assert_eq!(field_with_focus(&h, cx), field);
    // At another size the button is still there, and has it.
    set(&h, cx, tab, 125);
    h.press(cx, "f6", 1);
    tab_to(&h, cx, tab, "text-size");
    h.press(cx, "secondary-=", 1);
    drawn(&h, cx);
    assert!(border(&h, cx, tab, "text-size") > 0.99);

    // A web view has the keyboard again too.
    let (h, views) = html_squares(cx).await;
    resize(&h, cx, 1400., 700.);
    let (two, second) = &views[1];
    for key in ["enter", "secondary-0"] {
        set(&h, cx, *two, 125);
        tab_to(&h, cx, *two, "text-size");
        second.take_calls();
        h.press(cx, key, 1);
        cx.run_until_parked();
        assert_eq!(percent(&h, cx, *two), 100, "{key}");
        assert!(second.take_calls().contains(&Call::Focus), "{key}");
    }
}

/// The host says whose page it is: the button has the room the path had, or it is not there, neither in sight
/// nor for the keyboard.
#[gpui_kit::test]
async fn the_button_takes_nothing_from_the_host(cx: &mut TestAppContext) {
    let server = scripted::Server::default();
    let (h, [(one, _), (two, _)]) = html_tabs(cx, &server).await;
    let address = "https://orders.of-this-week.shop.test/orders/of/this/week";
    let page = scripted::Answer::full(200, "text/html", b"<p>a page</p>");
    server.answer_url(address, page);
    stage(&h, cx, StageMove::Focus(one));
    h.update(cx, |w, cx| w.submit(address, cx));
    h.until(cx, "the web view", |w, _| w.active().follows_text_size())
        .await;
    let mut narrowest = Vec::new();
    for tab in [one, two] {
        let mut shown = Vec::new();
        for width in [
            950., 1000., 1050., 1100., 1150., 1200., 1300., 1400., 1500., 1800.,
        ] {
            resize(&h, cx, width, 700.);
            let all = |h: &Harness, cx: &mut TestAppContext| {
                ["url-host", "handle", "lock"].map(|id| at(h, cx, tab, id).unwrap())
            };
            set(&h, cx, tab, 100);
            let before = all(&h, cx);
            set(&h, cx, tab, 125);
            let after = all(&h, cx);
            for (was, is) in before.iter().zip(&after).step_by(2) {
                assert!((is.left() - was.left()).abs() < px(1.), "{width}");
                let wider = is.size.width - was.size.width;
                assert!(wider.abs() < px(1.), "{width}: {was:?} {is:?}");
            }
            let [was, is] = [&before, &after].map(|all| all[1].size.width);
            let enough = px(rweb_browser::header::LEAST_HANDLE_PX);
            assert!(is >= was.min(enough) - px(1.), "{width}: {was:?} {is:?}");
            let button = at(&h, cx, tab, "text-size");
            if let Some(button) = button {
                assert!(after[0].right() <= button.left(), "{width}");
                assert!(button.right() <= after[2].left(), "{width}");
                let header = at(&h, cx, tab, "header").unwrap();
                assert!(button.top() >= header.top() && button.bottom() <= header.bottom());
            }
            shown.push(button.is_some());
        }
        assert_eq!((shown[0], shown.last()), (false, Some(&true)), "{shown:?}");
        assert!(shown.is_sorted(), "{shown:?}");
        narrowest.push(shown.iter().position(|shown| *shown));
    }
    assert!(narrowest[0] > narrowest[1], "{narrowest:?}");
    // In a header without room for a path there is none either, however short the host is, and the command is
    // there all the same.
    let page = scripted::Answer::full(200, "text/html", b"<p>a page</p>");
    server.answer_url("https://a.b/c", page);
    stage(&h, cx, StageMove::Focus(two));
    h.update(cx, |w, cx| w.submit("https://a.b/c", cx));
    h.until(cx, "the web view", |w, _| {
        w.active().follows_text_size() && w.active().address().is_some_and(|a| a.host() == "a.b")
    })
    .await;
    let path = Vec::new();
    stage(&h, cx, StageMove::Resize { path, ratio: 0.75 });
    let mut has_path = Vec::new();
    for width in (1300..1600).step_by(10) {
        resize(&h, cx, width as f32, 700.);
        let there = ["url-path", "text-size"].map(|id| at(&h, cx, two, id).is_some());
        assert_eq!(there[0], there[1], "{width}");
        assert_eq!(can(&h, cx), [true; 3]);
        has_path.push(there[0]);
    }
    assert!(has_path.contains(&true) && has_path.contains(&false));
}

/// Reloading makes another web view: it is as large from its first page on. So is that of a tab that was closed
/// and is had again, and that of a tab for a link of a page whose text the user made larger.
#[gpui_kit::test]
async fn a_web_view_that_is_made_anew_is_as_large_as_its_tab_says(cx: &mut TestAppContext) {
    let server = scripted::Server::default();
    let factory = ScriptedFactory::new();
    let (h, [(tab, _)]) = html_tabs_by(cx, &server, factory.clone()).await;
    h.press(cx, "secondary-+", 2);
    let again = || scripted::Answer::full(200, "text/html", b"<p>a page</p>");
    let made = async |cx: &mut TestAppContext, tab: TabKey| {
        let count = factory.surfaces().len();
        let (h, factory) = (&h, &factory);
        h.until(cx, "another web view", |_, _| {
            factory.surfaces().len() > count
        })
        .await;
        assert_eq!(percent(h, cx, tab), 125);
        let view = factory.last().unwrap();
        assert!(view.current_url().is_none());
        assert_eq!(zooms(&view), [1.25]);
        view.run_pending();
        cx.run_until_parked();
    };
    server.answer_url("http://localhost:4000/1", again());
    h.press(cx, "secondary-r", 1);
    made(cx, tab).await;
    stage(&h, cx, StageMove::Close(tab));
    server.answer_url("http://localhost:4000/1", again());
    h.press(cx, "secondary-shift-t", 1);
    let back = active(&h, cx);
    assert_ne!(back, tab);
    made(cx, back).await;
    // The page the link is in is a document.
    server.answer("/doc", scripted::Answer::frames(&doc_bytes("/doc", "Doc")));
    let document = beside(&h, cx, "/doc").await;
    assert_eq!(percent(&h, cx, document), 100);
    set(&h, cx, document, 125);
    server.answer_url("http://localhost:4000/next", again());
    let opened = h.update(cx, |w, cx| {
        let link = w.active_mut().read_link("http://localhost:4000/next");
        let link = StageMove::OpenLink {
            from: document,
            link: link.unwrap(),
            docked: false,
        };
        w.apply_stage(link, cx).unwrap();
        w.tabs().desks().current().active().unwrap()
    });
    assert_ne!(opened, document);
    made(cx, opened).await;
}

/// The sheet and the menu have them with their keys, also while they cannot be done.
#[gpui_kit::test]
async fn the_sheet_and_the_menu_have_the_commands_with_their_keys(cx: &mut TestAppContext) {
    let (h, _) = html_squares(cx).await;
    let keys = match cfg!(target_os = "macos") {
        true => ["⌘= or ⌘+", "⌘-", "⌘0"],
        false => ["Ctrl+= or Ctrl++", "Ctrl+-", "Ctrl+0"],
    };
    let rows = ["larger-text", "smaller-text", "normal-size"];
    for opens in [
        Box::new(ToggleMenu) as Box<dyn Action>,
        Box::new(ToggleShortcuts),
    ] {
        act(&h, cx, opens);
        let labels = rows.map(|row| {
            let row = SharedString::from(format!("command-{row}"));
            h.frame(cx, |w, _| w.find(row).label().map(str::to_owned))
        });
        let [larger, smaller, normal] = labels.map(Option::unwrap);
        assert_eq!(larger, format!("Larger Text ({})", keys[0]));
        assert_eq!(smaller, format!("Smaller Text ({})", keys[1]));
        let not_now = format!("Normal Size ({}), not available now", keys[2]);
        assert_eq!(normal, not_now);
        h.press(cx, "escape", 1);
    }
}

/// Whether a page shows or none came, and the one from before does: what is there is as large as the header says.
#[gpui_kit::test]
async fn the_header_says_the_size_of_what_is_there_without_a_page(cx: &mut TestAppContext) {
    let server = scripted::Server::default();
    let h = open(cx, Rc::new(server.clone()));
    resize(&h, cx, 1200., 700.);
    let tab = active(&h, cx);
    let refused = scripted::GuestSpec::page("/x").without_module();
    let refused = refused.error(500, "out of paper").encode().all();
    for of_before in [false, true] {
        set(&h, cx, tab, 150);
        server.answer("/x", scripted::Answer::frames(&refused));
        go(&h, cx, "/x");
        h.until(cx, "the failure", |w, _| match w.active().load_state() {
            LoadState::Failed { last_good, .. } => last_good == of_before,
            _ => false,
        })
        .await;
        assert_eq!((percent(&h, cx, tab), can(&h, cx)), (150, [true; 3]));
        assert_eq!(
            label(&h, cx, tab, "text-size"),
            "Text 150%, back to normal",
            "{of_before}"
        );
        server.answer("/doc", scripted::Answer::frames(&doc_bytes("/doc", "Doc")));
        go(&h, cx, "/doc");
        h.ready(cx).await;
    }
}

/// The path is where the button was after the first click of two: the second one opens no address.
#[gpui_kit::test]
async fn a_double_click_on_the_size_opens_no_address(cx: &mut TestAppContext) {
    let server = scripted::Server::default();
    let path = "/orders/of/this/week/and/of/all/the/weeks/before/it";
    server.answer(path, scripted::Answer::frames(&long_document(path)));
    let (h, _) = squares(cx, &server, &["/draft"]).await;
    let tab = beside(&h, cx, path).await;
    // In a header that has room to be taken hold of, and in narrower ones, which keep none for that.
    for width in [1400., 870., 850., 830.] {
        resize(&h, cx, width, 700.);
        set(&h, cx, tab, 125);
        let there = at(&h, cx, tab, "text-size").expect("the button").center();
        double_click_at(&h, cx, there);
        rest(&h, cx);
        assert_eq!(percent(&h, cx, tab), 100);
        assert!(!typing(&h, cx, tab), "{width}");
        let on_path = at(&h, cx, tab, "url").unwrap().contains(&there);
        assert_eq!(on_path, width < 1000., "{width}");
        // One click there does.
        let path = at(&h, cx, tab, "url").unwrap().center();
        press_at(&h, cx, path);
        assert!(typing(&h, cx, tab), "{width}");
        h.press(cx, "escape", 1);
    }
}

/// The button has the room of the path wherever that is enough for it, however wide the header is and however long
/// the host.
#[gpui_kit::test]
async fn the_button_is_there_where_the_path_has_room_for_it(cx: &mut TestAppContext) {
    let server = scripted::Server::default();
    let h = open(cx, Rc::new(server.clone()));
    let path = "/orders/of/this/week/and/of/all/the/weeks/before/it";
    let mut tabs = Vec::new();
    // Not every length has a width of the header with just so much room.
    for site in [
        "https://app.test",
        "https://my.app.test",
        "https://orders.shop.test",
    ] {
        let address = format!("{site}{path}");
        server.answer_url(&address, scripted::Answer::frames(&long_document(path)));
        if !tabs.is_empty() {
            stage(&h, cx, StageMove::Open { beside: None });
        }
        h.update(cx, |w, cx| w.submit(&address, cx));
        h.ready(cx).await;
        tabs.push(active(&h, cx));
    }
    let (mut seen, mut left_out) = ([0, 0], Vec::new());
    for tab in tabs {
        // A narrow window shows the active one alone.
        resize(&h, cx, 1400., 700.);
        stage(&h, cx, StageMove::Focus(tab));
        for width in (640..1100).step_by(10) {
            resize(&h, cx, width as f32, 700.);
            set(&h, cx, tab, 100);
            let path = at(&h, cx, tab, "url-path").map(|path| path.size.width);
            set(&h, cx, tab, 125);
            let button = at(&h, cx, tab, "text-size").is_some();
            seen[usize::from(button)] += 1;
            // A little more than it is wide, with the gap before it.
            let needs = px(41. + rweb_browser::header::GAP_PX);
            if !button && path.is_some_and(|path| path >= needs) {
                left_out.push((width, path));
            }
        }
    }
    assert!(left_out.is_empty(), "{left_out:?}");
    assert!(seen.iter().all(|n| *n > 3), "{seen:?}");
}

/// The keys of commands do what they do while something is dragged, and the plus of the pad with the digits is one.
#[gpui_kit::test]
async fn the_pad_with_the_digits_is_heard_while_something_is_dragged(cx: &mut TestAppContext) {
    let server = scripted::Server::default();
    let (h, tabs) = squares(cx, &server, &["/draft", "/tall"]).await;
    resize(&h, cx, 1200., 700.);
    let tab = tabs[1];
    let from = at(&h, cx, tab, "handle").unwrap().center();
    mouse(&h, cx, from, MouseButton::Left, true);
    for dx in [4., 20., 60.] {
        h.frame(cx, |w, cx| {
            let event = MouseMoveEvent {
                position: from + gpui_kit::point(px(-dx), px(40.)),
                pressed_button: Some(MouseButton::Left),
                ..Default::default()
            };
            w.dispatch_event(event.to_platform_input(), cx);
        });
    }
    for (key, types, is) in [("+", "+", 110), ("add", "+", 125), ("subtract", "-", 110)] {
        assert!(h.frame(cx, |w, _| w.try_find("drag").is_some()));
        press_typing(&h, cx, key, types);
        assert_eq!(percent(&h, cx, tab), is, "{key}");
    }
}

/// Tab goes from an address that is typed over the buttons beside it.
#[gpui_kit::test]
async fn tab_comes_to_the_size_right_after_the_address(cx: &mut TestAppContext) {
    let server = scripted::Server::default();
    let (h, tabs) = squares(cx, &server, &["/draft", "/tall"]).await;
    resize(&h, cx, 1600., 700.);
    let tab = tabs[0];
    stage(&h, cx, StageMove::Focus(tab));
    set(&h, cx, tab, 125);
    h.press(cx, "secondary-l", 1);
    h.types(cx, "abc");
    h.press(cx, "tab", 1);
    assert!(border(&h, cx, tab, "text-size") > 0.99);
    assert!(typing(&h, cx, tab));
}

/// With nothing on the stage the active tab is one in the bar, which nobody sees: its size changes in sight.
#[gpui_kit::test]
async fn a_tab_in_the_bar_comes_on_the_empty_stage_for_its_size(cx: &mut TestAppContext) {
    let server = scripted::Server::default();
    let (h, tabs) = squares(cx, &server, &["/draft"]).await;
    empty_stage(&h, cx, tabs[0]);
    h.press(cx, "secondary-=", 1);
    rest(&h, cx);
    let on_screen = h.update(cx, |w, _| w.tabs().desks().on_screen());
    assert_eq!((percent(&h, cx, tabs[0]), on_screen), (110, tabs));
}
