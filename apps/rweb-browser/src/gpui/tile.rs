//! A tab's page and the browser's rows above it: the toolbar with the address, the permission prompt
//! and the granted permissions.

use std::rc::Rc;

use gpui_kit::component::input::Input;
use gpui_kit::prelude::*;
use gpui_kit::{
    AnyElement, Context, FontWeight, SharedString, TestSupportExt as _, Window, canvas, div, px,
    rgba,
};
use rweb_3d::gpui::{ModelSource, Scene3dView};
use rweb_runtime::TabId;
use rweb_runtime::caps::Answer;
use rweb_runtime::tab::TabError;
use rweb_webview::surface::SurfaceBounds;

use super::theme::{Look, chrome_button};
use super::{BrowserWindow, TabModels, images, page, scroll};
use crate::address::{Address, Security};
use crate::scroll::{AreaId, Axis};
use crate::tab::{BrowserTab, LoadState, PageOutput, PageView};
use crate::urlbar::UrlBar;
use crate::web::{TabKey, WebSurfaces};

impl BrowserWindow {
    /// What the page area of tab `id` shows. The active one takes the focus, if it is to be given.
    pub(super) fn render_page(
        &mut self,
        id: TabKey,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let page = self.page_of(id, window, cx);
        self.focus_asked(id, window, cx);
        page
    }

    fn page_of(&mut self, id: TabKey, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        // The document page drawn before, and how much of it.
        let drawn = self.ui.get(&id).and_then(|ui| {
            let (tab, page) = ui.shown?;
            Some((tab, page, ui.document.read(cx).flow().block_count()))
        });
        let Some(tab) = self.tabs.tab_mut(id) else {
            return div().into_any_element();
        };
        let view = tab.render_after(drawn);
        // The page's context: a running guest's, or the runtime tab's.
        let runtime_ctx = tab.page_context();
        if tab.has_tasks() {
            let tasks = tab.tasks();
            self.run_tasks(id, tasks, cx);
        }
        let shows_page = matches!(view, PageView::Page { .. });
        if let Some(work) = self.work.get_mut(&id).filter(|_| !shows_page) {
            work.page_left();
        }
        let (Some(tab), Some(ui)) = (self.tabs.tab(id), self.ui.get_mut(&id)) else {
            return div().into_any_element();
        };
        if let (PageView::Conversation, Some(conversation)) = (&view, tab.conversation()) {
            ui.show_conversation(conversation, tab.revision().talk, cx);
            return ui.document.clone().into_any_element();
        }
        ui.leave_conversation(cx);
        let (page, output, banner) = match view {
            PageView::Blank | PageView::Conversation => {
                ui.scene = None;
                ui.shown = None;
                ui.page_left();
                return blank_page().into_any_element();
            }
            PageView::Error(e) => {
                ui.no_page();
                let (title, retry) = crate::tab::error_heading(&e);
                let retry = retry.then_some(id);
                return error_page(title, &e.to_string(), retry, cx).into_any_element();
            }
            PageView::Crashed(reason) => {
                ui.no_page();
                return error_page("The page crashed", &reason, Some(id), cx).into_any_element();
            }
            PageView::Blocked { url, reason } => {
                ui.no_page();
                let title = format!("{url} was not shown");
                return error_page(&title, &reason.to_string(), None, cx).into_any_element();
            }
            PageView::Web {
                url,
                title,
                loading,
                ..
            } => {
                ui.no_page();
                return web_placeholder(&url, title.as_deref(), loading).into_any_element();
            }
            PageView::Page {
                page,
                output,
                banner,
            } => (page, output, banner),
        };
        let runtime_tab = runtime_ctx.as_ref().map(|c| c.tab);
        let shown = tab.loads_in().map(|t| (t, page));
        // The load's page that continues data fetched ahead, or the page before that was started
        // again, is the same page to the reader.
        let continued = match (ui.shown, shown) {
            (Some((t0, from)), Some((t1, to))) if t0 == t1 => tab.page_moved(from, to),
            _ => None,
        };
        let new_page = ui.shown != shown && continued.is_none();
        if let Some(moved) = &continued {
            ui.inputs.follow(moved);
            if let Some(scrolls) = &ui.scrolls {
                scrolls.restarted();
            }
        }
        ui.shown = shown;
        // Where the history entry gone back to was left. The page before it may show while it
        // loads: that one keeps its own place.
        let mut restore = None;
        if new_page {
            ui.page_left();
            if let Some(work) = self.work.get_mut(&id) {
                work.page_left();
            }
            let tab = self.tabs.tab_mut(id);
            restore = tab.and_then(|t| t.take_scroll_restore(page));
        }
        let Some(tab) = self.tabs.tab(id) else {
            return div().into_any_element();
        };
        if !matches!(output, PageOutput::Scene(_)) {
            // Its models and frames go with the view.
            ui.scene = None;
        }
        if !matches!(output, PageOutput::Element(_)) {
            ui.scrolls = None;
        }
        match output {
            PageOutput::Document(_) | PageOutput::More(_) => ui.links.document(),
            // An element's frame notes its own; a scene has none.
            PageOutput::Scene(_) | PageOutput::Element(_) => ui.links.none(),
        }
        let body = match output {
            text @ (PageOutput::Document(_) | PageOutput::More(_)) => {
                let growing = tab.is_growing();
                ui.show_document(text, new_page.then_some(restore), growing, cx);
                let document = ui.document.clone();
                let all = document.read(cx).image_sources();
                let over = all.len().saturating_sub(images::MAX_IMAGES);
                let sources = all[..all.len() - over].to_vec();
                let sources: Vec<&str> = sources.iter().map(String::as_str).collect();
                ui.images.sync(&sources, over, id, tab, window, cx);
                document.update(cx, |d, cx| d.set_images(ui.images.shown(), cx));
                document.into_any_element()
            }
            PageOutput::Scene(desc) => {
                let tab_id = runtime_tab.unwrap_or(TabId(0));
                let scene = match &ui.scene {
                    Some((t, s)) if *t == tab_id => s.clone(),
                    _ => {
                        let Some(ctx) = runtime_ctx.clone() else {
                            return div().into_any_element();
                        };
                        let mut options = self.scene_options;
                        options.limits = options
                            .limits
                            .with_max_file_bytes(ctx.shared.limits.max_model_bytes);
                        let account = ctx.gpu.clone();
                        let source: Rc<dyn ModelSource> = Rc::new(TabModels(ctx));
                        let view = cx.new(|_| Scene3dView::new(account, source, options));
                        ui.scene = Some((tab_id, view.clone()));
                        view
                    }
                };
                scene.update(cx, |s, cx| s.set_scene(&desc, cx));
                scene.into_any_element()
            }
            PageOutput::Element(frame) => {
                ui.inputs.sync(&frame, id, window, cx);
                ui.focus.sync(frame.tree(), cx);
                // What of it is gone has no handle any more, and what the page wants the focus for
                // goes before what had it.
                self.focus_asked(id, window, cx);
                self.sync_focus(id, &frame, window, cx);
                let (Some(tab), Some(ui)) = (self.tabs.tab(id), self.ui.get_mut(&id)) else {
                    return div().into_any_element();
                };
                let sources = page::image_sources(frame.tree());
                // Its tree holds no more than may load.
                ui.images.sync(&sources, 0, id, tab, window, cx);
                let scrolls = ui
                    .scrolls
                    .get_or_insert_with(|| scroll::PageScrolls::new(restore));
                scrolls.sync(&frame);
                let focused = ui.inputs.focused(window, cx);
                let focused = focused.or_else(|| ui.focus.node(window, cx));
                let focus_shows = window.last_input_was_keyboard();
                let tip = {
                    let mut tips = ui.tips.borrow_mut();
                    tips.keep(|node| page::tooltip_of(&frame, node).is_some());
                    tips.focus(focused.filter(|_| focus_shows));
                    tips.shown(cx.background_executor().now())
                };
                let drawn = page::Drawn {
                    inputs: &ui.inputs,
                    images: &ui.images,
                    texts: &ui.texts,
                    links: &ui.links,
                    scrolls,
                    focus: &ui.focus,
                    focused,
                    focus_shows,
                    overs: &ui.overs,
                    tips: &ui.tips,
                    tip,
                };
                let around = scroll::Around {
                    scrolls: scrolls.clone(),
                    window: cx.weak_entity(),
                    tab: id,
                };
                let page::Elements { page, layers } = page::element(&frame, drawn, id, cx);
                let content = div().flex_none().w_full().p(px(8.)).child(page);
                div()
                    .size_full()
                    .relative()
                    .child(scroll::Area::new(
                        AreaId::Page,
                        Axis::Vertical,
                        around,
                        content,
                    ))
                    .children(layers)
                    .into_any_element()
            }
        };
        if new_page {
            // It may have loaded while its tab was not on screen.
            self.await_due(id, cx);
        }
        div()
            .size_full()
            .flex()
            .flex_col()
            .children(banner.map(|b| {
                div()
                    .id("page-banner")
                    .test_support()
                    .aria_label(SharedString::from(b.to_string()))
                    .px(px(8.))
                    .py(px(4.))
                    .bg(rgba(0xfff3_cdff))
                    .text_size(px(12.))
                    .child(match &b {
                        // It is this page, as far as it came.
                        TabError::Cut(_) => format!("{b}."),
                        _ => format!("Showing the last good version. {b}"),
                    })
            }))
            .child(div().flex_1().min_h_0().child(body))
            .into_any_element()
    }

    /// The toolbar of tab `id`.
    pub(super) fn render_toolbar(&self, id: TabKey, cx: &mut Context<Self>) -> Option<AnyElement> {
        let colors = self.colors();
        let tab = self.tabs.tab(id)?;
        let bar = tab.url_bar();
        let conversation = tab.conversation();
        let loading = matches!(bar, UrlBar::Loading { .. })
            || matches!(tab.load_state(), LoadState::Loading { .. })
            || tab.answering();
        let mut row = div()
            .on_any_mouse_down(cx.listener(|w, _, window, cx| w.chrome_pressed(window, cx)))
            .flex()
            .flex_row()
            .items_center()
            .gap(px(6.))
            .px(px(8.))
            .py(px(6.));
        // A conversation is no entry of a history.
        if conversation.is_none() {
            row = row
                .child(
                    chrome_button("back", "‹", "Back", colors)
                        .when(!tab.history().can_go_back(), |d| d.opacity(0.4))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.navigate_with(id, cx, BrowserTab::back)
                        })),
                )
                .child(
                    chrome_button("forward", "›", "Forward", colors)
                        .when(!tab.history().can_go_forward(), |d| d.opacity(0.4))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.navigate_with(id, cx, BrowserTab::forward)
                        })),
                );
        }
        row = if loading {
            row.child(
                chrome_button("stop", "✕", "Stop", colors)
                    .on_click(cx.listener(move |this, _, _, cx| this.stop_in(id, cx))),
            )
        } else if let Some(conversation) = conversation {
            row.children(conversation.can_retry().then(|| {
                chrome_button("reload", "↻", "Ask again", colors)
                    .on_click(cx.listener(move |this, _, _, cx| this.ask_again(id, cx)))
            }))
        } else {
            row.child(chrome_button("reload", "↻", "Reload", colors).on_click(
                cx.listener(move |this, _, _, cx| this.navigate_with(id, cx, BrowserTab::reload)),
            ))
        };
        let row = row
            .child(self.render_url_bar(id, tab, &bar, cx))
            .child(
                chrome_button("find", "Find", "Find in page", colors)
                    .on_click(cx.listener(|this, _, window, cx| this.open_find(window, cx))),
            )
            .child(
                chrome_button("devtools-toggle", "Devtools", "Devtools", colors)
                    .on_click(cx.listener(|this, _, window, cx| this.toggle_devtools(window, cx))),
            );
        Some(row.into_any_element())
    }

    fn render_url_bar(
        &self,
        id: TabKey,
        tab: &BrowserTab,
        bar: &UrlBar,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let colors = self.colors();
        let typing = tab.typing().clone();
        if let UrlBar::Editing { .. } = bar {
            return div()
                .id("url-editing")
                .flex_1()
                .on_any_mouse_down(|_, _, cx| cx.stop_propagation())
                .children(self.ui.get(&id).map(|ui| Input::new(&ui.url)))
                .into_any_element();
        }
        // What a conversation is about, in quotation marks and not as a host is written: whatever the
        // question was, it is no address.
        let query = tab.conversation().and_then(|c| c.query());
        let about = query.map(|_| format!("“{}”", tab.title()));
        let (security, host, path, full) = match tab.address() {
            Some(a) => (
                a.security().label(),
                a.host().to_owned(),
                a.path.clone(),
                a.url(),
            ),
            None => (
                "",
                String::new(),
                String::new(),
                about.clone().unwrap_or_default(),
            ),
        };
        let status: Option<AnyElement> = match bar {
            UrlBar::Loading { progress } => Some(
                div()
                    .id("url-progress")
                    .test_support()
                    .aria_label(SharedString::from(progress.label()))
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(4.))
                    .text_size(px(11.))
                    .child(
                        div().w(px(40.)).h(px(4.)).bg(colors.line).child(
                            div()
                                .h_full()
                                .w(px(f32::from(progress.percent()) * 0.4))
                                .bg(colors.text),
                        ),
                    )
                    .child(progress.label())
                    .into_any_element(),
            ),
            UrlBar::Failed { error } => {
                let retry = bar.offers_retry(&typing);
                Some(
                    div()
                        .id("url-error")
                        .test_support()
                        .aria_label(SharedString::from(error.clone()))
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap(px(6.))
                        .text_size(px(11.))
                        .text_color(colors.error)
                        .child(
                            div()
                                .max_w(px(360.))
                                .overflow_hidden()
                                .child(SharedString::from(error.clone())),
                        )
                        .when(retry, |d| {
                            d.child(chrome_button("retry", "Retry", "Retry", colors).on_click(
                                cx.listener(move |this, _, _, cx| {
                                    this.navigate_with(id, cx, BrowserTab::reload)
                                }),
                            ))
                        })
                        .into_any_element(),
                )
            }
            UrlBar::Idle | UrlBar::Editing { .. } => None,
        };
        div()
            .id("url")
            .test_support()
            .aria_label(SharedString::from(full))
            .flex_1()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(6.))
            .px(px(10.))
            .py(px(4.))
            .rounded(px(6.))
            .bg(colors.raised)
            .cursor_text()
            .on_click(cx.listener(move |this, _, window, cx| this.focus_url_of(id, window, cx)))
            .children(tab.badge().map(|badge| {
                div()
                    .id("engine-badge")
                    .test_support()
                    .aria_label(SharedString::from(badge.description()))
                    .text_size(px(11.))
                    .px(px(4.))
                    .rounded(px(4.))
                    .cursor_pointer()
                    .border_1()
                    .border_color(colors.line_strong)
                    .on_click(cx.listener(move |this, _, _, cx| {
                        cx.stop_propagation();
                        this.toggle_engine_info_of(id, cx);
                    }))
                    .child(badge.label())
            }))
            .when(!security.is_empty(), |d| {
                d.child(
                    div()
                        .id("security")
                        .test_support()
                        .aria_label(security)
                        .text_size(px(11.))
                        .px(px(4.))
                        .rounded(px(4.))
                        .text_color(match tab.address().map(Address::security) {
                            Some(Security::Https) => colors.secure,
                            _ => colors.faint,
                        })
                        .child(security),
                )
            })
            .child(
                div()
                    .font_weight(FontWeight::BOLD)
                    .child(SharedString::from(host)),
            )
            .child(
                div()
                    .text_color(colors.faint)
                    .overflow_hidden()
                    .child(SharedString::from(path)),
            )
            // It takes the room there is, and none from the buttons beside the address.
            .children(about.map(|about| {
                div()
                    .w(px(0.))
                    .flex_grow(1.)
                    .truncate()
                    .italic()
                    .child(SharedString::from(about))
            }))
            .children(status)
            .into_any_element()
    }

    /// The permission prompt of tab `id` and the permissions its page has, if there are any.
    pub(super) fn render_permissions(
        &self,
        id: TabKey,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let colors = self.colors();
        let tab = self.tabs.tab(id)?;
        let prompt = tab.prompt();
        let grants = tab.grants();
        if prompt.is_none() && grants.is_empty() {
            return None;
        }
        let mut col = div()
            .on_any_mouse_down(cx.listener(|w, _, window, cx| w.chrome_pressed(window, cx)))
            .flex()
            .flex_col()
            .gap(px(4.))
            .px(px(8.))
            .pb(px(6.));
        if let Some(p) = prompt {
            let text = p.to_string();
            col = col.child(
                div()
                    .id("prompt")
                    .test_support()
                    .aria_label(SharedString::from(text.clone()))
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(8.))
                    .p(px(8.))
                    .rounded(px(6.))
                    .border_1()
                    .border_color(colors.line_strong)
                    .bg(colors.raised)
                    .child(div().flex_1().child(SharedString::from(text)))
                    .child(
                        chrome_button(
                            "prompt-allow-page",
                            "Allow on this page",
                            "Allow on this page",
                            colors,
                        )
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.answer_prompt_of(id, Answer::AllowPage, cx)
                        })),
                    )
                    .child(
                        chrome_button(
                            "prompt-allow-session",
                            "Allow until quit",
                            "Allow until quit",
                            colors,
                        )
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.answer_prompt_of(id, Answer::AllowSession, cx)
                        })),
                    )
                    .child(
                        chrome_button("prompt-deny", "Deny", "Deny", colors).on_click(cx.listener(
                            move |this, _, _, cx| this.answer_prompt_of(id, Answer::Deny, cx),
                        )),
                    ),
            );
        }
        if !grants.is_empty() {
            let pills: Vec<AnyElement> = grants
                .iter()
                .enumerate()
                .map(|(i, (ask, scope))| {
                    let label = format!("Can {ask} ({scope:?}) — revoke");
                    div()
                        .id(SharedString::from(format!("pill-{i}")))
                        .test_support()
                        .aria_label(SharedString::from(label.clone()))
                        .px(px(8.))
                        .py(px(2.))
                        .rounded(px(10.))
                        .bg(colors.raised)
                        .text_size(px(11.))
                        .cursor_pointer()
                        .on_click(cx.listener(move |this, _, _, cx| this.revoke_pill_of(id, i, cx)))
                        .child(SharedString::from(label))
                        .into_any_element()
                })
                .collect();
            col = col.child(div().flex().flex_row().gap(px(6.)).children(pills));
        }
        Some(col.into_any_element())
    }

    /// What the browser has to say to the user of tab `id`, if anything.
    pub(super) fn render_notice(&self, id: TabKey, cx: &mut Context<Self>) -> Option<AnyElement> {
        let colors = self.colors();
        let notice = self.tabs.tab(id)?.notice()?;
        Some(
            div()
                .id("notice")
                .test_support()
                .aria_label(SharedString::from(notice.to_owned()))
                .flex()
                .flex_row()
                .gap(px(8.))
                .px(px(8.))
                .py(px(4.))
                .bg(colors.raised)
                .on_any_mouse_down(cx.listener(|w, _, window, cx| w.chrome_pressed(window, cx)))
                .text_size(px(12.))
                .child(div().flex_1().child(SharedString::from(notice.to_owned())))
                .child(
                    chrome_button("notice-dismiss", "×", "Dismiss", colors).on_click(cx.listener(
                        move |this, _, _, cx| {
                            if let Some(tab) = this.tabs.tab_mut(id) {
                                tab.dismiss_notice();
                            }
                            cx.notify();
                        },
                    )),
                )
                .into_any_element(),
        )
    }
}

fn blank_page() -> impl IntoElement {
    div()
        .id("page-blank")
        .size_full()
        .flex()
        .items_center()
        .justify_center()
        .text_color(rgba(0x7171_7aff))
        .child("Type an address above.")
}

/// Where a web surface shows an HTML page: the page area names the address while the web
/// view (a backend's, placed over this area) draws it.
fn web_placeholder(url: &str, title: Option<&str>, loading: bool) -> impl IntoElement {
    let state = if loading { "loading" } else { "shown" };
    let label = format!("HTML page ({state}): {url}");
    div()
        .id("page-web")
        .test_support()
        .aria_label(SharedString::from(label))
        .size_full()
        .flex()
        .flex_col()
        .gap(px(8.))
        .p(px(24.))
        .text_color(rgba(0x5252_5bff))
        .child(
            div()
                .font_weight(FontWeight::BOLD)
                .child(SharedString::from(title.unwrap_or("HTML page").to_owned())),
        )
        .child(SharedString::from(format!(
            "This page is HTML, shown by the web view: {url}"
        )))
}

/// Reports where the page area of the tab the surfaces know as `key` is to the window's web surfaces
/// on every frame (they move only when it, or the display's scale, changed). What is clipped of it
/// does not count: a web view lies over all that the window draws. That of the `active` tab is the
/// window's.
pub(super) fn page_area_reporter(
    web: Rc<WebSurfaces>,
    key: TabKey,
    active: bool,
) -> impl IntoElement {
    canvas(
        move |bounds, window, _| {
            let bounds = bounds.intersect(&window.content_mask().bounds);
            let area = SurfaceBounds {
                x: f64::from(bounds.origin.x),
                y: f64::from(bounds.origin.y),
                width: f64::from(bounds.size.width),
                height: f64::from(bounds.size.height),
            };
            let scale = f64::from(window.scale_factor());
            web.place_many(&[(key, area)], scale);
            if active {
                web.place(area, scale);
            }
        },
        |_, _, _, _| {},
    )
    .absolute()
    .top_0()
    .left_0()
    .size_full()
}

/// Why there is no page, with a button that has the tab `retry` try again.
fn error_page(
    title: &str,
    detail: &str,
    retry: Option<TabKey>,
    cx: &mut Context<BrowserWindow>,
) -> impl IntoElement {
    div()
        .id("page-error")
        .test_support()
        .aria_label(SharedString::from(format!("{title}: {detail}")))
        .size_full()
        .flex()
        .flex_col()
        .gap(px(8.))
        .p(px(24.))
        .child(
            div()
                .text_size(px(18.))
                .font_weight(FontWeight::BOLD)
                .child(SharedString::from(title.to_owned())),
        )
        .child(SharedString::from(detail.to_owned()))
        .when_some(retry, |d, id| {
            d.child(
                chrome_button("page-retry", "Try again", "Try again", Look::Light.colors())
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.navigate_with(id, cx, BrowserTab::reload)
                    })),
            )
        })
}

#[cfg(all(test, feature = "gpui-test"))]
mod tests {
    use gpui_kit::{Bounds, Point, TestAppContext, WindowBounds, WindowOptions, size};
    use rweb_webview::scripted::ScriptedFactory;

    use super::*;
    use crate::embedder::BrowserEmbedder;
    use crate::web::WebProfile;

    /// Draws a page area that is larger than what it is in.
    struct Clipped(Rc<WebSurfaces>);

    impl Render for Clipped {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            let page = page_area_reporter(self.0.clone(), 1, true);
            let page = div().relative().flex_none().size(px(200.)).child(page);
            div().w(px(120.)).h(px(80.)).overflow_hidden().child(page)
        }
    }

    #[gpui_kit::test]
    fn a_web_view_is_told_the_part_of_its_page_area_that_is_seen(cx: &mut TestAppContext) {
        let embedder = Rc::new(BrowserEmbedder::new());
        let web = WebSurfaces::new(Rc::new(WebProfile::default()), embedder);
        let web = Rc::new(web.with_backend(ScriptedFactory::new()));
        let options = WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(Bounds {
                origin: Point::default(),
                size: size(px(500.), px(500.)),
            })),
            ..Default::default()
        };
        let drawn = web.clone();
        cx.update(|cx| {
            super::super::init(cx);
            gpui_kit::open_window(options, cx, |_, cx| cx.new(|_| Clipped(drawn)))
        })
        .expect("the window opens");
        cx.run_until_parked();
        let area = web.bounds().expect("a frame was drawn");
        assert_eq!((area.width, area.height), (120.0, 80.0));
    }
}
