//! A tab's page and the browser's rows above it: the header with the address, the permission prompt,
//! the granted permissions and the notice.

use std::rc::Rc;

use gpui_kit::component::Sizable as _;
use gpui_kit::component::input::Input;
use gpui_kit::prelude::*;
use gpui_kit::{
    AnyElement, ClickEvent, Context, Div, FontWeight, Point, Role, SharedString,
    TestSupportExt as _, Window, canvas, div, px, relative, rgba,
};
use rweb_3d::gpui::{ModelSource, Scene3dView};
use rweb_runtime::TabId;
use rweb_runtime::caps::Answer;
use rweb_runtime::tab::TabError;
use rweb_webview::surface::SurfaceBounds;

use super::gestures::{Handle, grabs};
use super::theme::{
    Colors, HEADER_PX, Icon, chrome_button, does, goes_on, icon, of_chrome, on_paper, sign_button,
};
use super::{BrowserWindow, TabModels, images, page, scroll};
use crate::address::{Address, Security};
use crate::desks::{DockEdge, StageMove};
use crate::header::{HANDLE_PX, HeaderPart, HeaderRoom};
use crate::scroll::{AreaId, Axis};
use crate::tab::{BrowserTab, LoadState, PageOutput, PageView, said_in_a_row};
use crate::urlbar::{Progress, Typing, UrlBar, sentence};
use crate::web::{TabKey, WebSurfaces};

/// How much paper there is around an interactive page, in pixels.
pub(super) const PAGE_PAD_PX: f32 = 8.0;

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
        let size = self.page_size(id);
        // The document page drawn before, and how much of it.
        let drawn = self.ui.get(&id).and_then(|ui| {
            let (tab, page) = ui.shown?;
            Some((tab, page, ui.document.read(cx).flow().block_count()))
        });
        let Some(tab) = self.tabs.tab_mut(id) else {
            return div().into_any_element();
        };
        let view = tab.render_after(drawn);
        // Drawing may have changed it.
        let revision = tab.revision();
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
        ui.drawn = Some(revision);
        ui.ground = match &view {
            PageView::Page { output, .. } => output.ground(),
            _ => None,
        };
        let (page, output, banner) = match view {
            PageView::Blank => {
                ui.scene = None;
                ui.shown = None;
                ui.page_left();
                let loading = matches!(tab.load_state(), LoadState::Loading { .. });
                return blank_page(loading).into_any_element();
            }
            PageView::Error(e) => {
                ui.no_page();
                let (title, retry) = crate::tab::error_heading(&e);
                let retry = retry.then_some(id);
                return error_page(title, &sentence(&e.to_string()), retry, cx).into_any_element();
            }
            PageView::Crashed(reason) => {
                ui.no_page();
                return error_page("The page crashed", &sentence(&reason), Some(id), cx)
                    .into_any_element();
            }
            PageView::Blocked { url, reason } => {
                ui.no_page();
                let title = format!("{url} was not shown");
                return error_page(&title, &sentence(&reason.to_string()), None, cx)
                    .into_any_element();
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
            // Any of its nodes may be another one now, whatever its number.
            ui.find.go_to(None);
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
                ui.show_document(text, new_page.then_some(restore), growing, size, cx);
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
                // Without these it would count as a document, and that be given the focus.
                let scrolls = ui
                    .scrolls
                    .get_or_insert_with(|| scroll::PageScrolls::new(restore))
                    .clone();
                // What of it is gone has no handle any more, and what the page wants the focus for
                // goes before what had it.
                self.focus_asked(id, window, cx);
                self.sync_focus(id, &frame, window, cx);
                // What is found in it is marked as its texts are drawn.
                self.search_page(id, &frame, cx);
                let finding = self.find_is_open();
                let (Some(tab), Some(ui)) = (self.tabs.tab(id), self.ui.get_mut(&id)) else {
                    return div().into_any_element();
                };
                let sources = page::image_sources(frame.tree());
                // Its tree holds no more than may load.
                ui.images.sync(&sources, 0, id, tab, window, cx);
                scrolls.sync(&frame);
                scrolls.finding(finding);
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
                    scrolls: &scrolls,
                    focus: &ui.focus,
                    focused,
                    focus_shows,
                    overs: &ui.overs,
                    tips: &ui.tips,
                    tip,
                    found: finding.then_some(&ui.find),
                };
                let around = scroll::Around {
                    scrolls: scrolls.clone(),
                    window: cx.weak_entity(),
                    tab: id,
                };
                let page::Elements { page, layers } = page::element(&frame, drawn, id, cx);
                let content = div().flex_none().w_full().p(px(PAGE_PAD_PX)).child(page);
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
            self.page_gone(id, window, cx);
        }
        div()
            .size_full()
            .flex()
            .flex_col()
            .children(banner.map(|b| {
                div()
                    .id("page-banner")
                    .test_support()
                    .role(Role::Status)
                    .aria_label(sentence(&b.to_string()))
                    .px(px(8.))
                    .py(px(4.))
                    .bg(rgba(0xfff3_cdff))
                    .text_size(px(12.))
                    .child(match &b {
                        // It is this page, as far as it came.
                        TabError::Cut(_) => sentence(&b.to_string()),
                        _ => {
                            let why = sentence(&b.to_string());
                            format!("Showing the last good version. {why}")
                        }
                    })
            }))
            .child(div().flex_1().min_h_0().child(body))
            .into_any_element()
    }

    /// The header of the square of tab `id`, `width` pixels wide: whose page it is, and what is done with
    /// the page and with the square. It is [`HEADER_PX`] high whatever it shows, and has the parts there
    /// is room for ([`HeaderRoom`]).
    pub(super) fn render_header(
        &self,
        id: TabKey,
        width: f32,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let colors = self.colors();
        let tab = self.tabs.tab(id)?;
        let room = HeaderRoom::of(width);
        let bar = tab.url_bar();
        let loading = matches!(bar, UrlBar::Loading { .. })
            || matches!(tab.load_state(), LoadState::Loading { .. });
        let beside_active = id != self.active_id() && self.tabs.desks().on_screen().len() > 1;
        let stop = loading.then(|| {
            sign_button("stop", "✕", "Stop", colors)
                .on_click(cx.listener(move |this, click: &ClickEvent, _, cx| {
                    // The first click of a double click may have started this load.
                    if !goes_on(click) {
                        this.stop_in(id, cx);
                    }
                }))
                .tab_index(self.stop_in_header(id))
                .into_any_element()
        });
        // What stops a load stands where a reload does, and in a header without room for that behind
        // the address, so that it moves nothing as it comes and goes.
        let (reload_or_stop, stop) = match room.has(HeaderPart::History) {
            true => (stop.or_else(|| Some(self.reload_button(id, cx))), None),
            false => (None, stop),
        };
        let progress = match &bar {
            UrlBar::Loading { progress } => Some(progress_line(*progress, colors)),
            _ => None,
        };
        // Nothing is on it: this is where a header is taken hold of.
        let handle = div()
            .id("handle")
            .test_support()
            .flex_1()
            .h_full()
            .when(room.has(HeaderPart::Handle), |d| d.min_w(px(HANDLE_PX)));
        let address = self.address_parts(id, tab, &bar, room, cx).into_iter();
        let address = address
            .chain(stop.filter(|_| room.has(HeaderPart::Stop)))
            .chain([handle.into_any_element()]);
        let header = div()
            .id("header")
            .test_support()
            // Each square has these buttons: which one they are of is said with them.
            .role(Role::Toolbar)
            .aria_label("Header")
            .aria_description(tab.title())
            .group(HEADER);
        let header = grabs(header, Handle::Header(id), cx)
            .relative()
            .flex_none()
            .w_full()
            .h(px(HEADER_PX))
            .flex()
            .flex_row()
            .items_center()
            .gap(px(4.))
            .px(px(6.))
            .bg(colors.chrome)
            .border_b_1()
            .border_color(colors.line)
            .text_size(px(12.))
            // Of several squares the active one is the one whose header is easy to read.
            .text_color(match beside_active {
                true => colors.faint,
                false => colors.text,
            })
            .children(self.history_arrows(id, tab, room, cx))
            .children(reload_or_stop)
            .children(self.engine_badge_button(id, tab, cx))
            .child(self.hits_beside(id, tab, &bar, room, address))
            .children(self.square_buttons(id, room, cx))
            .children(progress);
        Some(header.into_any_element())
    }

    /// Which index of Tab the buttons in the header of tab `id` have: that of all that is the browser's, which
    /// comes after the pages, or that of its address while this is typed, for they stand beside it.
    fn stop_in_header(&self, id: TabKey) -> isize {
        let typing = self.tabs.tab(id).is_some_and(|tab| tab.typing().is_text());
        if typing { 0 } else { 1 }
    }

    /// Back and forward, in a header with room for them. They are always there for the keyboard and for
    /// who cannot see them, and show while the pointer is on the header.
    fn history_arrows(
        &self,
        id: TabKey,
        tab: &BrowserTab,
        room: HeaderRoom,
        cx: &Context<Self>,
    ) -> Vec<AnyElement> {
        if !room.has(HeaderPart::History) {
            return Vec::new();
        }
        let colors = self.colors();
        let history = tab.history();
        let back = sign_button("back", "‹", "Back", colors).on_click(
            cx.listener(move |this, _, _, cx| this.navigate_with(id, cx, BrowserTab::back)),
        );
        let forward = sign_button("forward", "›", "Forward", colors).on_click(
            cx.listener(move |this, _, _, cx| this.navigate_with(id, cx, BrowserTab::forward)),
        );
        let stop = self.stop_in_header(id);
        let back = on_hover(back, history.can_go_back(), colors).tab_index(stop);
        let forward = on_hover(forward, history.can_go_forward(), colors).tab_index(stop);
        vec![back.into_any_element(), forward.into_any_element()]
    }

    fn reload_button(&self, id: TabKey, cx: &Context<Self>) -> AnyElement {
        let colors = self.colors();
        let reload = sign_button("reload", "↻", "Reload", colors).on_click(cx.listener(
            move |this, click: &ClickEvent, _, cx| {
                // The first click of a double click may have stopped a load here.
                if !goes_on(click) {
                    this.navigate_with(id, cx, BrowserTab::reload);
                }
            },
        ));
        let reload = on_hover(reload, true, colors);
        reload.tab_index(self.stop_in_header(id)).into_any_element()
    }

    /// Which engine shows the page, or, fainter, which one is asked for it: what is known of it opens
    /// with it.
    fn engine_badge_button(
        &self,
        id: TabKey,
        tab: &BrowserTab,
        cx: &Context<Self>,
    ) -> Option<AnyElement> {
        let colors = self.colors();
        let (badge, is_reached) = (tab.engine_badge()?, tab.is_reached());
        let about = format!("About This Page: {}", badge.meaning(is_reached));
        Some(
            chrome_button("engine-badge", badge.label(), about, colors)
                .tab_index(self.stop_in_header(id))
                .px(px(5.))
                .py_0()
                .text_size(px(11.))
                .map(|d| match is_reached {
                    true => d.border_color(colors.line_strong),
                    false => d.border_color(colors.line).text_color(colors.faint),
                })
                .on_any_mouse_down(cx.listener(|this, _, _, _| this.opener_pressed()))
                .on_click(cx.listener(move |this, _, _, cx| this.toggle_engine_info_of(id, cx)))
                .into_any_element(),
        )
    }

    /// The address of tab `id`: the field while the user types in it, else whether the connection is
    /// protected, the host, and the path or what went wrong.
    fn address_parts(
        &self,
        id: TabKey,
        tab: &BrowserTab,
        bar: &UrlBar,
        room: HeaderRoom,
        cx: &Context<Self>,
    ) -> Vec<AnyElement> {
        let colors = self.colors();
        if let UrlBar::Editing { .. } = bar {
            let field = div()
                .id("url-editing")
                .test_support()
                // All there is of the row, and no more than a long address needs.
                .flex_basis(px(0.))
                .flex_grow(1000.)
                .min_w_0()
                .max_w(px(640.))
                .ml(px(4.))
                .text_color(on_paper().text)
                .on_any_mouse_down(cx.listener(move |this, _, _, cx| {
                    this.address_pressed(id);
                    cx.stop_propagation();
                }))
                .children(self.ui.get(&id).map(|ui| Input::new(&ui.url).small()));
            return vec![field.into_any_element()];
        }
        let address = tab.address();
        let security = address.map(Address::security);
        let security = security.filter(|_| room.has(HeaderPart::Security));
        let security = security.map(|security| {
            div()
                .id("security")
                .test_support()
                .role(Role::Label)
                // What a label is called is its value.
                .aria_value(security.label())
                .aria_label(security.label())
                .flex_none()
                .pl(px(4.))
                .text_size(px(11.))
                .text_color(match security {
                    // Of a site nobody heard from it is only how the connection would be protected.
                    Security::Https if tab.is_reached() => colors.secure,
                    Security::Https | Security::LoopbackHttp => colors.faint,
                })
                .child(security.label())
                .into_any_element()
        });
        // It stands in the place of the path, in a header with room for one, or in that of an address there
        // is not. The host gives way to neither: whose page it is matters more.
        let has_path = room.has(HeaderPart::Path);
        // That an address was refused is of what the user typed: no site can have it said.
        let refused = matches!(tab.typing(), Typing::Refused { .. });
        let error = tab.trouble();
        let error = error.filter(|_| has_path || refused || address.is_none());
        let error = error.map(SharedString::from);
        let words = |id: &'static str, text: SharedString| {
            let line = div().id(id).test_support();
            line.min_w_0().truncate().child(text)
        };
        let host = match address {
            Some(address) => Some(
                words("url-host", address.host().to_owned().into())
                    // The end of a host says whose it is, and anyone can choose how theirs begins.
                    .text_ellipsis_start()
                    .font_weight(FontWeight::BOLD),
            ),
            None if error.is_some() => None,
            None => Some(words("url-hint", ADDRESS_HINT.into()).text_color(colors.faint)),
        };
        // The host is the last to give way.
        let path = address.filter(|_| error.is_none() && has_path);
        let path = path.map(|address| {
            words("url-path", address.path.clone().into())
                .flex_shrink(1000.)
                .text_color(colors.faint)
        });
        let error_line = error.map(|error| {
            div()
                .id("url-error")
                .test_support()
                .role(Role::Status)
                .aria_label(error.clone())
                .flex_shrink(1000.)
                // Of what the user typed something is to be seen in any case.
                .min_w(px(if refused { 48. } else { 0. }))
                .overflow_hidden()
                .text_color(colors.error)
                // The gap before it is within it, and gives way with it.
                .child(div().pl(px(6.)).truncate().child(error))
        });
        let full = address.map_or_else(|| ADDRESS_HINT.to_owned(), |a| a.url());
        let chip = div()
            .id("url")
            .test_support()
            .role(Role::Button)
            .aria_label(SharedString::from(full));
        let focus = self.ui.get(&id).map(|ui| ui.address_focus.clone());
        let chip = grabs(of_chrome(chip, colors), Handle::Address(id), cx)
            .when_some(focus, |d, focus| d.track_focus(&focus))
            .flex_initial()
            .min_w_0()
            .overflow_hidden()
            .flex()
            .flex_row()
            .items_center()
            .h(px(24.))
            .px(px(5.))
            .rounded(px(5.))
            .cursor_text()
            .hover(move |s| s.bg(colors.line))
            .on_click(cx.listener(move |this, _, window, cx| this.focus_url_of(id, window, cx)))
            .children(host)
            .children(path)
            .children(error_line)
            .into_any_element();
        // Where there is little room what went wrong has it, and the page area a button like this.
        let retry = bar.offers_retry(tab.typing()) && room.has(HeaderPart::Tools);
        let retry =
            retry.then(|| {
                chrome_button("retry", "Try again", "Try again", colors)
                    .border_color(colors.line_strong)
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.navigate_with(id, cx, BrowserTab::reload)
                    }))
                    .into_any_element()
            });
        security.into_iter().chain([chip]).chain(retry).collect()
    }

    /// What is done with square `id`, at the end of its header.
    fn square_buttons(&self, id: TabKey, room: HeaderRoom, cx: &Context<Self>) -> Vec<AnyElement> {
        let colors = self.colors();
        let desks = self.tabs.desks();
        let stop = self.stop_in_header(id);
        let mut buttons = Vec::new();
        let locked = desks.is_locked(id);
        let says = match locked {
            true => "Unlock Square",
            false => "Lock Square",
        };
        let lock = sign_button("lock", icon(Icon::Shield { on: locked }), says, colors)
            // That it is locked is to be seen in every square.
            .when(locked, |d| d.text_color(colors.text))
            .on_click(cx.listener(move |this, _, _, cx| {
                // The stage may have changed under a press: then there is nothing to do.
                let _ = this.apply_stage(StageMove::ToggleLock(id), cx);
            }));
        buttons.push(lock.tab_index(stop).into_any_element());
        if let Some(mv) = desks
            .solo_or_spread(id)
            .filter(|_| room.has(HeaderPart::Solo))
        {
            let (sign, says) = match mv {
                StageMove::Spread => (Icon::Spread, self.spread_says()),
                _ => (Icon::Alone, "Show Only This Square".into()),
            };
            let solo = sign_button("solo", icon(sign), says, colors).on_click(cx.listener(
                move |this, _, _, cx| {
                    if let Some(mv) = this.tabs.desks().solo_or_spread(id) {
                        let _ = this.apply_stage(mv, cx);
                    }
                },
            ));
            buttons.push(solo.tab_index(stop).into_any_element());
        }
        if room.has(HeaderPart::Dock) {
            let to_the_bar = match desks.bar_edge() {
                DockEdge::Top => "↑",
                DockEdge::Left => "←",
                DockEdge::Right => "→",
                DockEdge::Bottom => "↓",
            };
            let dock = sign_button("dock", to_the_bar, "Put Square in Bar", colors);
            let dock = dock.on_click(cx.listener(move |this, _, _, cx| {
                let _ = this.apply_stage(StageMove::DockToBar(id), cx);
            }));
            buttons.push(dock.tab_index(stop).into_any_element());
        }
        buttons
    }

    /// What the page of tab `id` asks for, with the answers. It can be read and answered however little
    /// room there is: it scrolls in what the page and the other rows leave it, which is all of it once
    /// they gave way, and an answer the keyboard goes to is scrolled into sight.
    pub(super) fn render_prompt(
        &mut self,
        id: TabKey,
        width: f32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let colors = self.colors();
        let prompt = self.tabs.tab(id)?.prompt();
        let ui = self.ui.get_mut(&id)?;
        let Some(prompt) = prompt else {
            ui.prompt_seen = None;
            return None;
        };
        let mut button = ui.prompt_focus.iter().position(|f| f.is_focused(window));
        if ui.prompt_seen.is_none_or(|(id, _)| id != prompt.id) {
            ui.prompt_scroll.set_offset(Point::default());
            // Nobody has read this one yet: a key meant for the one before allows nothing.
            if button.is_some() {
                window.focus(&ui.prompt_focus[0], cx);
                button = Some(0);
            }
        }
        if button.is_some() {
            ui.prompt_reached = Some(prompt.id);
        }
        let seen = Some((prompt.id, button));
        if ui.prompt_seen != seen {
            ui.prompt_seen = seen;
            if let Some(button) = button {
                // Once, so that who scrolls on after that can. Where the prompt is drawn is known of the
                // last frame, which may not have had it: so it is done again after this one.
                ui.prompt_scroll.scroll_to_item(FIRST_ANSWER + button);
                cx.on_next_frame(window, move |this, _, cx| {
                    if let Some(ui) = this.ui.get(&id) {
                        ui.prompt_scroll.scroll_to_item(FIRST_ANSWER + button);
                        cx.notify();
                    }
                });
            }
        }
        let asked = prompt.id;
        let [deny, page, session] = ui.prompt_focus.clone();
        let answers = [
            ("prompt-deny", "Deny", Answer::Deny, deny),
            (
                "prompt-allow-page",
                "Allow on this page",
                Answer::AllowPage,
                page,
            ),
            (
                "prompt-allow-session",
                "Allow until quit",
                Answer::AllowSession,
                session,
            ),
        ];
        let answers = answers.map(|(button, says, answer, focus)| {
            let button = chrome_button(button, says, says, colors)
                .track_focus(&focus)
                .border_color(colors.line_strong);
            does(
                button,
                cx.listener(move |this, click: &ClickEvent, window, cx| {
                    // The first click of a double click may have answered another request, or have been
                    // for the page, where this one is now.
                    if goes_on(click) {
                        return;
                    }
                    // Who answers with the keyboard goes on where they were in the page.
                    let has_keyboard = focus.is_focused(window);
                    this.refocus |= this.answer(asked, answer, cx) && has_keyboard;
                }),
            )
        });
        let text = SharedString::from(prompt.to_string());
        // The answers are beside the text where that has room for all of them, and else below it.
        let beside = width >= ANSWERS_PX + PROMPT_LETTER_PX * text.chars().count() as f32;
        let row = div()
            .id("prompt")
            .test_support()
            .role(Role::AlertDialog)
            .aria_label(text.clone())
            .on_any_mouse_down(cx.listener(|w, _, window, cx| w.chrome_pressed(window, cx)))
            .min_h_0()
            .overflow_y_scroll()
            .track_scroll(&ui.prompt_scroll)
            .flex()
            .flex_row()
            .flex_wrap()
            .content_start()
            .items_center()
            .gap(px(6.))
            .px(px(10.))
            .py(px(6.))
            .bg(colors.raised)
            .border_b_1()
            .border_color(colors.line_strong)
            .text_size(px(13.))
            // [`FIRST_ANSWER`] is behind it.
            .child(
                div()
                    .id("prompt-text")
                    .test_support()
                    .map(|d| match beside {
                        true => d.mr(px(8.)),
                        false => d.w_full(),
                    })
                    .child(text),
            )
            .children(answers);
        Some(
            // GPUI knows a button by its id and by those of what it is in. So the buttons of another
            // request are others, and a press that began on one of these does not end on them.
            div()
                .id(("asked", asked.0))
                .min_h_0()
                .flex()
                .flex_col()
                .child(row)
                .into_any_element(),
        )
    }

    /// Gives the focus to the first answer of what the page of the active square asks for: "Deny". Tab goes
    /// on to the others. Does nothing while it asks for nothing.
    pub fn focus_prompt(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(id) = self.front() else { return };
        let asks = self.tabs.tab(id).and_then(BrowserTab::prompt).is_some();
        if let Some(ui) = self.ui.get(&id).filter(|_| asks) {
            let deny = ui.prompt_focus[0].clone();
            self.call_down(id);
            self.release_native_focus();
            self.focus_is_placed();
            self.take_focus(&deny, window, cx);
            cx.notify();
        }
    }

    /// The permissions the page of tab `id` has, if there are any: each goes with a click.
    pub(super) fn render_grants(&self, id: TabKey, cx: &mut Context<Self>) -> Option<AnyElement> {
        let colors = self.colors();
        let tab = self.tabs.tab(id)?;
        let grants = tab.grants();
        if grants.is_empty() {
            return None;
        }
        let origin = SharedString::from(tab.page_context()?.origin.clone());
        let pills = grants.into_iter().enumerate().map(|(i, (ask, scope))| {
            let label = format!("Can {ask} ({scope:?}) — revoke");
            // What it is about, wherever it stands: another one that takes its place was not pressed.
            let about = SharedString::from(format!("{origin} can {ask}"));
            let origin = origin.clone();
            let pill = SharedString::from(format!("pill-{i}"));
            let pill = chrome_button(pill, label.clone(), label, colors)
                .rounded(px(11.))
                .bg(colors.raised)
                .border_color(colors.line)
                .text_size(px(11.));
            let pill = does(
                pill,
                cx.listener(move |this, click: &ClickEvent, _, cx| {
                    if !goes_on(click) {
                        this.revoke(&origin, &ask, cx);
                    }
                }),
            );
            div().id(about).flex_initial().max_w_full().child(pill)
        });
        Some(gives_way(
            div()
                .on_any_mouse_down(cx.listener(|w, _, window, cx| w.chrome_pressed(window, cx)))
                .flex()
                .flex_row()
                .flex_wrap()
                .gap(px(6.))
                .px(px(8.))
                .py(px(5.))
                .bg(colors.chrome)
                .border_b_1()
                .border_color(colors.line)
                .children(pills),
        ))
    }

    /// What the browser has to say to the user of tab `id`, if anything: a few lines at most, however
    /// much a page or its server had a say in it, and from their beginning, which is the browser's.
    pub(super) fn render_notice(&self, id: TabKey, cx: &mut Context<Self>) -> Option<AnyElement> {
        let colors = self.colors();
        let notice = SharedString::from(said_in_a_row(self.tabs.tab(id)?.notice()?));
        Some(gives_way(
            div()
                .id("notice")
                .test_support()
                .role(Role::Status)
                .aria_label(notice.clone())
                .flex()
                .flex_row()
                .items_start()
                .gap(px(6.))
                .pl(px(10.))
                .pr(px(6.))
                .py(px(4.))
                .bg(colors.chrome)
                .border_b_1()
                .border_color(colors.line)
                .on_any_mouse_down(cx.listener(|w, _, window, cx| w.chrome_pressed(window, cx)))
                .text_size(px(12.))
                .child(
                    div()
                        .id("notice-text")
                        .test_support()
                        .flex_1()
                        .min_w_0()
                        // As high as the button beside it while it is one line.
                        .py(px(2.))
                        .line_clamp(NOTICE_LINES)
                        .text_ellipsis()
                        .child(notice),
                )
                .child(does(
                    sign_button("notice-dismiss", "×", "Dismiss", colors),
                    cx.listener(move |this, _, _, cx| {
                        if let Some(tab) = this.tabs.tab_mut(id) {
                            tab.dismiss_notice();
                        }
                        cx.notify();
                    }),
                )),
        ))
    }
}

/// The group of a header: what is on it can show while the pointer is anywhere on it.
const HEADER: &str = "header";

/// What an empty address says.
pub(super) const ADDRESS_HINT: &str = "Search or type an address";

/// Which child of a prompt its first answer is: the text is before it.
const FIRST_ANSWER: usize = 1;

/// How many lines of a notice show.
const NOTICE_LINES: usize = 3;

/// How wide the answers of a prompt are beside each other, with the room around them, and a letter of its
/// text, in pixels: about, and no less.
const ANSWERS_PX: f32 = 360.0;
const PROMPT_LETTER_PX: f32 = 7.5;

/// A button of a header that shows while the pointer is on the header, or the keyboard has the button:
/// fainter when it leads nowhere.
fn on_hover<E: InteractiveElement + Styled>(button: E, leads: bool, colors: Colors) -> E {
    let shown = if leads { 1.0 } else { 0.35 };
    button
        .opacity(0.)
        .group_hover(HEADER, move |s| s.opacity(shown))
        .focus_visible(move |s| s.opacity(shown).border_color(colors.text))
}

/// How far a load has come, along the lower edge of the header.
fn progress_line(progress: Progress, colors: Colors) -> impl IntoElement {
    div()
        .id("url-progress")
        .test_support()
        .role(Role::ProgressIndicator)
        .aria_label(progress.label())
        .aria_min_numeric_value(0.)
        .aria_max_numeric_value(100.)
        .aria_numeric_value(progress.percent().into())
        .absolute()
        .left_0()
        .right_0()
        .bottom_0()
        .h(px(2.))
        .child(
            div()
                .h_full()
                .w(relative(f32::from(progress.percent()) / 100.))
                .bg(colors.text),
        )
}

/// A row above a page that is cut off, to nothing if need be, before the prompt gives way at all.
fn gives_way(row: impl Styled + IntoElement) -> AnyElement {
    row.flex_shrink(1000.)
        .min_h_0()
        .overflow_hidden()
        .into_any_element()
}

/// A tab without a page, which may be `loading` its first.
fn blank_page(loading: bool) -> impl IntoElement {
    div()
        .id("page-blank")
        .size_full()
        .flex()
        .items_center()
        .justify_center()
        .p(px(24.))
        .text_color(on_paper().faint)
        .when(!loading, |d| d.child("Type an address above."))
}

/// Where a web surface shows an HTML page: the page area names the address while the web
/// view (a backend's, placed over this area) draws it.
fn web_placeholder(url: &str, title: Option<&str>, loading: bool) -> impl IntoElement {
    let state = if loading { "loading" } else { "shown" };
    let label = format!("HTML page ({state}): {url}");
    let title = title.unwrap_or("HTML page").to_owned();
    said_on_paper()
        .id("page-web")
        .test_support()
        .role(Role::Group)
        .aria_label(SharedString::from(label))
        .child(heading(title))
        .child(
            div()
                .text_color(on_paper().faint)
                .child(SharedString::from(format!(
                    "This page is HTML, shown by the web view: {url}"
                ))),
        )
}

/// What the browser itself says in the place of a page, from its top.
fn said_on_paper() -> Div {
    div()
        .size_full()
        .flex()
        .flex_col()
        .items_start()
        .gap(px(10.))
        .p(px(24.))
        .overflow_hidden()
}

fn heading(text: impl Into<SharedString>) -> impl IntoElement {
    div()
        .text_size(px(18.))
        .font_weight(FontWeight::BOLD)
        .child(text.into())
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
    let colors = on_paper();
    said_on_paper()
        .id("page-error")
        .test_support()
        .role(Role::Alert)
        .aria_label(SharedString::from(format!("{title}: {detail}")))
        .child(heading(title.to_owned()))
        .child(SharedString::from(detail.to_owned()))
        .when_some(retry, |d, id| {
            d.child(
                chrome_button("page-retry", "Try again", "Try again", colors)
                    .border_color(colors.line_strong)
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
