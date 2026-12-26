//! A tab's page and the browser's rows above it: the header with the address, the permission prompt,
//! the granted permissions and the notice.

use std::collections::BTreeMap;
use std::mem::{discriminant, replace};
use std::rc::Rc;
use std::time::Duration;

use gpui_kit::component::Sizable as _;
use gpui_kit::component::input::Input;
use gpui_kit::prelude::*;
use gpui_kit::{
    AnyElement, App, ClickEvent, Context, Div, FocusHandle, FontWeight, HighlightStyle, Point,
    Rgba, Role, SharedString, StyledText, TestSupportExt as _, Window, canvas, div, px,
};
use rweb_3d::gpui::{ModelSource, Scene3dView};
use rweb_runtime::TabId;
use rweb_runtime::caps::{Answer, GrantScope, PromptId};
use rweb_webview::surface::SurfaceBounds;

use super::gestures::{Handle, grabs};
use super::no_page::{heading, said_on_paper};
use super::text_size::{Larger, said_size, with_text};
use super::theme::{
    Colors, HEADER_PX, Icon, PAGE_TEXT_PX, ROW_INSET_PX, ROW_TEXT_PX, WORD_BUTTON_PX,
    chrome_button, does, goes_on, has_the_keyboard_go_to, icon, of_chrome, on_paper, plain_sign,
    sign_button, word_button,
};
use super::tips::LockSays;
use super::{BrowserWindow, TabModels, images, page, scroll};
use crate::address::{Address, Security};
use crate::ai::Act;
use crate::bsp::TileRect;
use crate::desks::{DockEdge, StageMove};
use crate::header::{
    BUTTON_PX, GAP_PX, HANDLE_PX, HeaderPart, HeaderRoom, INSET_PX, LEAST_HANDLE_PX,
};
use crate::scroll::{AreaId, Axis};
use crate::tab::{BrowserTab, LoadState, PageOutput, PageView, said_in_a_row};
use crate::text_size::TextSize;
use crate::tips::Tip;
use crate::urlbar::{Badge, Label, UrlBar};
use crate::web::{TabKey, WebSurfaces};

/// How much paper there is around an interactive page, in pixels.
pub(super) const PAGE_PAD_PX: f32 = 8.0;

/// What has the focus while a button of the browser's in a square does, which goes with its press: `key` says
/// which one it is.
pub(super) fn kept_focus(
    key: (TabKey, SharedString),
    window: &mut Window,
    cx: &mut App,
) -> FocusHandle {
    let key = SharedString::from(format!("focus-{}-{}", key.0, key.1));
    let kept = window.use_keyed_state(key, cx, |_, cx| {
        cx.focus_handle().tab_index(1).tab_stop(true)
    });
    kept.read(cx).clone()
}

impl BrowserWindow {
    /// What the page area of tab `id` shows. The active one takes the focus, if it is to be given.
    pub(super) fn render_page(
        &mut self,
        id: TabKey,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let page = Larger {
            by: self.text_size(id).factor(),
            element: self.page_of(id, window, cx),
        };
        self.focus_asked(id, window, cx);
        page.into_any_element()
    }

    fn page_of(&mut self, id: TabKey, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let size = self.page_size(id);
        let text_size = self.text_size(id);
        if let Some(ui) = self.ui.get_mut(&id) {
            ui.size_document(text_size, cx);
        }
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
        let (revision, generation) = (tab.revision(), tab.generation());
        let state = tab.load_state();
        let loads = matches!(state, LoadState::Loading { .. });
        // One of another address is there still, for that of the tab failed.
        let last_good = matches!(state, LoadState::Failed { last_good, .. } if last_good)
            && !tab.shows_its_page();
        let lives_in = tab.loads_in();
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
        // What stands there instead of a page is another thing once it is of another kind, or of another
        // navigation. While nothing came of a load that is what was there before it. The last good page is
        // one of these, unless it is the one of this address: whose rest did not come, or whose program
        // stopped. Whether one page is the same as another is told below.
        let instead = (!shows_page || last_good).then(|| (discriminant(&view), generation));
        let nothing_yet = loads && matches!(view, PageView::Blank);
        let is_other = self.ui.get_mut(&id).is_some_and(|ui| {
            // Of one from another site nothing is left, whether something came of it or not.
            let has_moved = replace(&mut ui.lives_in, lives_in) != lives_in;
            has_moved || !nothing_yet && replace(&mut ui.instead, instead) != instead
        });
        if is_other {
            self.page_gone(id, window, cx);
        }
        let (Some(tab), Some(ui)) = (self.tabs.tab(id), self.ui.get_mut(&id)) else {
            return div().into_any_element();
        };
        ui.drawn = Some(revision);
        ui.fit(self.width.unwrap_or_default(), size.0, tab.is_growing(), cx);
        (ui.ground, ui.banner) = match &view {
            PageView::Page { output, banner, .. } => (output.ground(), banner.clone()),
            _ => (None, None),
        };
        if let (PageView::Conversation, Some(conversation)) = (&view, tab.conversation()) {
            ui.show_conversation(conversation, revision.talk, cx);
            // It waits with what came while the user selects in it.
            ui.drawn = ui.shows_talk(revision.talk).then_some(revision);
            return self.render_talk(id, cx);
        }
        ui.leave_conversation(cx);
        let (page, output) = match view {
            PageView::Blank
            | PageView::Conversation
            | PageView::Stopped { .. }
            | PageView::Error(_)
            | PageView::Crashed(_)
            | PageView::Blocked { .. } => {
                ui.no_page();
                return self.no_page(id, view, window, cx);
            }
            PageView::Web {
                url,
                title,
                loading,
                ..
            } => {
                ui.no_page();
                let title = title.as_deref();
                return web_placeholder(&url, title, loading, text_size).into_any_element();
            }
            PageView::Page { page, output, .. } => (page, output),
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
            ui.is_earlier = tab.as_ref().is_some_and(|t| t.restores_earlier());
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
                self.with_offer(id, document, cx)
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
                ui.inputs.sync(&frame, id, text_size, window, cx);
                ui.focus.sync(frame.tree(), cx);
                // Without these it would count as a document, and that be given the focus.
                let scrolls = ui
                    .scrolls
                    .get_or_insert_with(|| scroll::PageScrolls::new(restore, &frame, text_size))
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
                scrolls.sync(&frame, text_size);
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
                    size: text_size,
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
                let pad = px(text_size.length(PAGE_PAD_PX));
                let content = div().flex_none().w_full().p(pad).child(page);
                with_text(div(), text_size.length(PAGE_TEXT_PX), text_size)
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
            .child(div().flex_1().min_h_0().child(body))
            .into_any_element()
    }

    /// The header of the square of tab `id`, `width` pixels wide: whose page it is, and what is done with
    /// the page and with the square. It is [`HEADER_PX`] high whatever it shows, and has the parts there
    /// is room for ([`HeaderRoom`]), always in the same order.
    pub(super) fn render_header(
        &self,
        id: TabKey,
        width: f32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let colors = self.colors();
        let tab = self.tabs.tab(id)?;
        let room = HeaderRoom::of(width);
        let bar = tab.url_bar();
        let loading = matches!(bar, UrlBar::Loading { .. }) || tab.is_busy();
        let several = self.tabs.desks().on_screen().len() > 1;
        // What stops a load stands where a reload does, and in a header without room for that behind
        // the address, so that it moves nothing as it comes and goes.
        let has_history = room.has(HeaderPart::History);
        let stop = loading && !has_history && room.has(HeaderPart::Stop);
        let progress = match &bar {
            UrlBar::Loading { progress } => Some(self.progress_line(id, *progress, cx)),
            _ => None,
        };
        let address_px = room.for_address(width, several);
        // A host that is a little too long for that takes some of the room that is kept to take hold of the
        // square, and so does what is said before it when that is longer than usual.
        let label = tab.label().filter(|_| room.has(HeaderPart::Security));
        let longer = label.map_or(0.0, |label| longer_px(label.says()));
        let missing = tab
            .asked()
            .map_or(0.0, |a| host_px(a.host()) + longer - address_px);
        let is_beside = self.tabs.searched(id).is_some() || said_size(tab).is_some();
        let least = match is_beside {
            true => LEAST_HANDLE_PX,
            false => (HANDLE_PX - missing.max(0.0)).max(LEAST_HANDLE_PX),
        };
        // Nothing is on it: this is where a header is taken hold of.
        let handle = div()
            .id("handle")
            .test_support()
            .flex_1()
            .h_full()
            .when(room.has(HeaderPart::Handle), |d| d.min_w(px(least)));
        let address = self.address_parts(id, tab, &bar, room, address_px, cx);
        let address = address
            .into_iter()
            .chain(stop.then(|| self.stop_button(id, cx)))
            .chain([handle.into_any_element()]);
        let header = div()
            .id("header")
            .test_support()
            // Each square has these buttons: which one they are of is said with them.
            .role(Role::Toolbar)
            .aria_label("Header")
            .aria_description(tab.title());
        let header = grabs(header, Handle::Header(id), cx)
            .relative()
            .flex_none()
            .w_full()
            .h(px(HEADER_PX))
            .flex()
            .flex_row()
            .items_center()
            .gap(px(GAP_PX))
            .px(px(INSET_PX))
            .bg(colors.header)
            .border_b_1()
            .border_color(colors.line_strong)
            .text_size(px(ROW_TEXT_PX))
            // Of several squares the active one is the one whose header is easy to read.
            .text_color(match id != self.active_id() && several {
                true => colors.faint,
                false => colors.text,
            })
            .when(has_history, |d| {
                d.children(self.history_buttons(id, tab, room, loading, cx))
            })
            .children(self.engine_badge_button(id, tab, cx))
            .child(self.beside_address(id, tab, room, address, window, cx))
            .children(self.square_buttons(id, room, several, cx))
            .children(progress);
        Some(header.into_any_element())
    }

    /// Which index of Tab the buttons in the header of tab `id` have: that of all that is the browser's, which
    /// comes after the pages, or that of its address while this is typed, for they stand beside it.
    pub(super) fn stop_in_header(&self, id: TabKey) -> isize {
        let typing = self.tabs.tab(id).is_some_and(|tab| tab.typing().is_text());
        if typing { 0 } else { 1 }
    }

    /// Back, forward and reload, or in its place what stops a load. They are always there, and fainter where
    /// they lead nowhere. A conversation is no entry of a history, and has only what asks its service again,
    /// where something can be.
    fn history_buttons(
        &self,
        id: TabKey,
        tab: &BrowserTab,
        room: HeaderRoom,
        loading: bool,
        cx: &Context<Self>,
    ) -> Vec<AnyElement> {
        let colors = self.colors();
        let history = tab.history();
        let back = plain_sign("back", "‹", "Back", colors).on_click(
            cx.listener(move |this, _, _, cx| this.navigate_with(id, cx, BrowserTab::back)),
        );
        let forward = plain_sign("forward", "›", "Forward", colors).on_click(
            cx.listener(move |this, _, _, cx| this.navigate_with(id, cx, BrowserTab::forward)),
        );
        let stop = self.stop_in_header(id);
        let mut buttons = Vec::new();
        let conversation = tab.conversation();
        if conversation.is_none() {
            let back = quiet(back.tab_index(stop), history.can_go_back(), colors);
            buttons.push(self.tipped(Tip::Back(id), back).into_any_element());
            if room.has(HeaderPart::Forward) {
                let forward = quiet(forward.tab_index(stop), history.can_go_forward(), colors);
                buttons.push(self.tipped(Tip::Forward(id), forward).into_any_element());
            }
        }
        if loading {
            buttons.push(self.stop_button(id, cx));
            return buttons;
        }
        let can_reload = self.tabs.can_reload(id);
        if let Some(conversation) = conversation {
            // Without its key nothing comes of asking a service again.
            let lacks_key = self.services.lacks(conversation.provider()).is_some();
            if can_reload && !lacks_key {
                let again =
                    plain_sign("reload", "↻", Act::TryAgain.label(), colors).on_click(cx.listener(
                        move |this, event, window, cx| this.again_pressed(id, event, window, cx),
                    ));
                let again = quiet(again.tab_index(stop), true, colors);
                buttons.push(self.tipped(Tip::Reload(id), again).into_any_element());
            }
            return buttons;
        }
        let reload = plain_sign("reload", "↻", "Reload", colors).on_click(cx.listener(
            move |this, click: &ClickEvent, _, cx| {
                // The first click of a double click may have stopped a load here.
                if !goes_on(click) {
                    this.navigate_with(id, cx, BrowserTab::reload);
                }
            },
        ));
        let reload = quiet(reload.tab_index(stop), can_reload, colors);
        buttons.push(self.tipped(Tip::Reload(id), reload).into_any_element());
        buttons
    }

    fn stop_button(&self, id: TabKey, cx: &Context<Self>) -> AnyElement {
        let stop = sign_button("stop", "✕", "Stop", self.colors());
        self.tipped(Tip::Stop(id), stop)
            .on_click(cx.listener(move |this, click: &ClickEvent, window, cx| {
                this.stop_pressed(id, click, window, cx);
            }))
            .tab_index(self.stop_in_header(id))
            .when_some(self.stop_focus(id), |stop, focus| stop.track_focus(&focus))
            .into_any_element()
    }

    /// The badge of tab `id`. That of a conversation has the number that tells its answers from those that the
    /// same service gave to the same question in another square.
    pub(super) fn badge_of(&self, id: TabKey) -> Option<Badge> {
        let of = self.tabs.name_of(id).map(Badge::Service);
        of.or_else(|| self.tabs.tab(id)?.badge())
    }

    /// Which engine shows the page, or, fainter, that one is asked for a page, or which service answers: what
    /// is known of it opens with it.
    fn engine_badge_button(
        &self,
        id: TabKey,
        tab: &BrowserTab,
        cx: &Context<Self>,
    ) -> Option<AnyElement> {
        let colors = self.colors();
        let badge = self.badge_of(id)?;
        let is_reached = tab.is_reached();
        let about = format!("About This Page: {}", badge.meaning(is_reached));
        let button = chrome_button("engine-badge", badge.shown(is_reached), about, colors);
        Some(
            self.tipped(Tip::Badge(id), button)
                .tab_index(self.stop_in_header(id))
                .px(px(5.))
                .py_0()
                .border_color(colors.line)
                .when(!is_reached, |d| d.text_color(colors.faint))
                .on_any_mouse_down(cx.listener(|this, _, _, _| this.opener_pressed()))
                .on_click(cx.listener(move |this, _, _, cx| this.toggle_engine_info_of(id, cx)))
                .into_any_element(),
        )
    }

    /// The address of tab `id`: the field while the user types in it, else how the connection is protected or
    /// that no page came ([`Label`]), the host and the path, in `width` pixels. What went wrong is told below
    /// the header. A conversation has its first question there.
    fn address_parts(
        &self,
        id: TabKey,
        tab: &BrowserTab,
        bar: &UrlBar,
        room: HeaderRoom,
        width: f32,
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
                .max_w(px(ADDRESS_PX))
                .ml(px(4.))
                .text_color(on_paper().text)
                .on_any_mouse_down(cx.listener(move |this, _, _, cx| {
                    this.address_pressed(id);
                    cx.stop_propagation();
                }))
                .when_some(self.ui.get(&id), |d, ui| {
                    d.on_any_mouse_down(has_the_keyboard_go_to(&ui.url))
                        .child(Input::new(&ui.url).small())
                });
            return vec![field.into_any_element()];
        }
        // Where a redirect led to another site it is that one: what comes from there is not the first one's.
        let address = tab.asked();
        let label = tab.label().filter(|_| room.has(HeaderPart::Security));
        let label = label.map(|label| {
            div()
                .id("security")
                .test_support()
                .role(Role::Label)
                // What a label is called is its value.
                .aria_value(label.says())
                .aria_label(label.says())
                .flex_none()
                .pl(px(4.))
                .text_color(match label {
                    Label::Connection {
                        security: Security::Https,
                        came: true,
                    } => colors.secure,
                    Label::Connection { .. } => colors.faint,
                    Label::Failed(_) => colors.error,
                })
                .child(label.says())
                .into_any_element()
        });
        let words = |id: &'static str, text: SharedString| {
            let line = div().id(id).test_support();
            line.min_w_0().truncate().child(text)
        };
        // In quotation marks and not as a host is written: whatever was asked, it is no address.
        let query = tab.conversation().and_then(|c| c.query());
        let about = query.map(|_| format!("“{}”", tab.title()));
        let host = match address {
            _ if about.is_some() => None,
            Some(address) => Some(
                words("url-host", address.host().to_owned().into())
                    // The end of a host says whose it is, and anyone can choose how theirs begins.
                    .text_ellipsis_start()
                    .font_weight(FontWeight::BOLD),
            ),
            None => Some(words("url-hint", ADDRESS_HINT.into()).text_color(colors.faint)),
        };
        // The host is the last to give way, and of the path more than a letter shows, or nothing.
        let has_room =
            |host: &str| room.has(HeaderPart::Path) && width - host_px(host) >= LEAST_PATH_PX;
        let path = address.filter(|address| has_room(address.host()));
        let path = path.map(|address| {
            words("url-path", address.path.clone().into())
                .flex_shrink(1000.)
                .text_color(colors.faint)
        });
        let full = about.clone().or_else(|| address.map(Address::url));
        let full = full.unwrap_or_else(|| ADDRESS_HINT.to_owned());
        let about = about.map(|about| words("url-about", about.into()).italic());
        let chip = div()
            .id("url")
            .test_support()
            .role(Role::Button)
            .aria_label(SharedString::from(full));
        let focus = self.ui.get(&id).map(|ui| ui.address_focus.clone());
        let chip = grabs(of_chrome(chip, colors), Handle::Address(id), cx)
            .when_some(focus, |d, focus| d.track_focus(&focus))
            // That of an empty tab is as wide as the field in its place, and to be pressed wherever that is.
            .map(|chip| match tab.is_blank() {
                true => chip
                    .flex_basis(px(0.))
                    .flex_grow(1000.)
                    .max_w(px(ADDRESS_PX))
                    .border_color(colors.line_strong),
                false => chip.flex_initial(),
            })
            .min_w_0()
            .overflow_hidden()
            .flex()
            .flex_row()
            .items_center()
            .h(px(BUTTON_PX))
            .px(px(CHIP_PAD_PX))
            .rounded(px(5.))
            .cursor_text()
            .hover(move |s| s.bg(colors.line))
            .on_click(cx.listener(move |this, click: &ClickEvent, window, cx| {
                // One opens it, so there is no second: the first one of a double click may have been on the size
                // of the text, in whose place the path is then.
                if !goes_on(click) {
                    this.focus_url_of(id, window, cx);
                }
            }))
            .children(about)
            .children(host)
            .children(path)
            .into_any_element();
        label.into_iter().chain([chip]).collect()
    }

    /// What is done with square `id`, at the end of its header: with the page it shows to nobody else, and,
    /// where there are `several`, with the square. One alone has the bar for that.
    fn square_buttons(
        &self,
        id: TabKey,
        room: HeaderRoom,
        several: bool,
        cx: &Context<Self>,
    ) -> Vec<AnyElement> {
        let colors = self.colors();
        let desks = self.tabs.desks();
        let stop = self.stop_in_header(id);
        let locked = desks.is_locked(id);
        // As its commands are called.
        let says = match locked {
            true => "Unlock Square",
            false => "Lock Square",
        };
        let lock = sign_button("lock", icon(Icon::Shield { on: locked }), says, colors)
            .aria_description(LockSays::of(self.tabs.tab(id)).told)
            // That it is locked is to be seen in every square.
            .when(locked, |d| d.text_color(colors.text))
            .on_any_mouse_down(cx.listener(move |this, event, _, _| this.lock_pressed(id, event)))
            .on_click(cx.listener(move |this, click: &ClickEvent, _, cx| {
                // The stage may have changed under a press: then there is nothing to do.
                if this.is_meant(click) {
                    let _ = this.apply_stage(StageMove::ToggleLock(id), cx);
                }
            }));
        let lock = self.tipped(Tip::Lock(id), lock);
        let mut buttons = vec![lock.tab_index(stop).into_any_element()];
        if several && room.has(HeaderPart::Solo) {
            let solo = sign_button("solo", icon(Icon::Alone), "Show Only This Square", colors);
            let solo = solo.on_click(cx.listener(move |this, _, _, cx| {
                let _ = this.apply_stage(StageMove::Solo(id), cx);
            }));
            let solo = self.tipped(Tip::Solo(id), solo);
            buttons.push(solo.tab_index(stop).into_any_element());
        }
        if several && room.has(HeaderPart::Dock) {
            let to_the_bar = match desks.bar_edge() {
                DockEdge::Top => "↑",
                DockEdge::Left => "←",
                DockEdge::Right => "→",
                DockEdge::Bottom => "↓",
            };
            let dock = sign_button("dock", to_the_bar, "Put Square in Bar", colors);
            let dock = dock.on_click(cx.listener(move |this, click: &ClickEvent, _, cx| {
                // The first click of a double click put the square in the bar that was here.
                if !goes_on(click) {
                    let _ = this.apply_stage(StageMove::DockToBar(id), cx);
                }
            }));
            let dock = self.tipped(Tip::Dock(id), dock);
            buttons.push(dock.tab_index(stop).into_any_element());
        }
        if several && room.has(HeaderPart::Close) {
            let close = sign_button("close", "×", CLOSE, colors);
            let close = close.on_any_mouse_down(
                cx.listener(move |this, event, _, _| this.close_pressed(id, event)),
            );
            let close = close.on_click(cx.listener(move |this, click: &ClickEvent, window, cx| {
                // The first click of a double click closed the square that was here.
                if !goes_on(click) {
                    this.close_tab_of(id, window, cx);
                }
            }));
            let close = self.tipped(Tip::CloseSquare(id), close);
            buttons.push(close.tab_index(stop).into_any_element());
        }
        buttons
    }

    /// What the page of tab `id` asks for, with the answers, in a square with `room` below its header. It can
    /// be read and answered however little that is: where there is not enough for all of it, what is asked
    /// scrolls, with what allows it behind it, and beside that "Deny" stays in sight. So one can refuse at
    /// once, and allow only what one went through. An answer the keyboard goes to is scrolled into sight.
    pub(super) fn render_prompt(
        &mut self,
        id: TabKey,
        room: (f32, f32),
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let colors = self.colors();
        let tab = self.tabs.tab(id)?;
        let (prompt, waiting) = (tab.prompt(), tab.prompts_waiting());
        let ui = self.ui.get_mut(&id)?;
        let Some(prompt) = prompt else {
            ui.prompt_seen = None;
            return None;
        };
        let host = prompt
            .origin
            .split_once("://")
            .map_or(&*prompt.origin, |(_, host)| host);
        let text = SharedString::from(format!("{host} wants to {}", prompt.ask));
        let bold = (0..host.len(), HighlightStyle::from(FontWeight::BOLD));
        // The answers are beside the text where that has room for all of them, and else below it.
        let (width, height) = room;
        let letters = PROMPT_LETTER_PX * text.chars().count() as f32;
        let beside = width >= ANSWERS_PX + letters;
        let is_low = height < prompt_px(width, letters, beside);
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
                // Once, so that who scrolls on after that can. What scrolls has the text first, and "Deny" only
                // where that is not low: there it is in sight anyway.
                let item = if is_low { button } else { button + 1 };
                if item > 0 {
                    ui.prompt_scroll.scroll_to_item(item);
                }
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
        let scroll = ui.prompt_scroll.clone();
        let [deny, page, session] = answers.map(|(button, says, answer, focus)| {
            let button = word_button(button, says, colors)
                .track_focus(&focus)
                .on_any_mouse_down(cx.listener(move |this, _, _, cx| {
                    let now = this.clock(cx);
                    if let Some(ui) = this.ui.get_mut(&id) {
                        ui.prompt_pressed = now;
                    }
                }));
            does(
                button,
                cx.listener(move |this, click: &ClickEvent, window, cx| {
                    if this.is_read(id, asked, click, cx) {
                        // Who answers with the keyboard goes on where they were in the page.
                        let has_keyboard = focus.is_focused(window);
                        this.refocus |= this.answer(asked, answer, cx) && has_keyboard;
                    }
                }),
            )
            .into_any_element()
        });
        let question = div()
            .id("prompt-text")
            .test_support()
            .map(|d| match beside {
                true => d.mr(px(8.)),
                false => d.w_full(),
            })
            .child(StyledText::new(text.clone()).with_highlights([bold]));
        let faint = |id: &'static str, text: String| {
            let text = SharedString::from(text);
            let faint = div().id(id).test_support().role(Role::Label);
            // What a label is called is its value.
            let faint = faint.aria_value(text.clone()).aria_label(text.clone());
            faint.flex_none().text_color(colors.faint).child(text)
        };
        let count = (waiting > 1).then(|| faint("prompt-count", format!("1 of {waiting}")));
        let what_scrolls = div()
            .id("prompt-scroll")
            .test_support()
            .flex_initial()
            .flex_grow(1.)
            .min_w_0()
            .min_h_0()
            .self_stretch()
            .overflow_y_scroll()
            .track_scroll(&scroll)
            .flex()
            .flex_row()
            .flex_wrap()
            .content_start()
            .items_center()
            .gap(px(6.))
            .child(question);
        let (what_scrolls, deny) = match is_low {
            true => (
                what_scrolls.child(page).child(session).children(count),
                Some(deny),
            ),
            false => {
                let key = faint("prompt-key", PROMPT_KEY.into());
                let all = what_scrolls.child(deny).child(page).child(session);
                (all.children(count).child(key), None)
            }
        };
        let row = div()
            .id("prompt")
            .test_support()
            .role(Role::AlertDialog)
            .aria_label(text)
            .on_any_mouse_down(cx.listener(|w, _, window, cx| w.chrome_pressed(window, cx)))
            .min_h_0()
            .flex()
            // "Deny" is the first in the order of the keyboard, and stands at the end.
            .flex_row_reverse()
            .items_start()
            .gap(px(6.))
            .px(px(ROW_INSET_PX))
            .py(px(if is_low {
                LOW_PROMPT_PAD_PX
            } else {
                PROMPT_PAD_PX
            }))
            .bg(colors.raised)
            .border_b_1()
            .border_color(colors.line_strong)
            .text_size(px(ROW_TEXT_PX))
            .children(deny)
            .child(what_scrolls);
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

    /// Whether `click` on an answer to request `asked` counts in the square of tab `id`: the request it was
    /// drawn for is still the one that is asked there, and was in sight for [`READ_FOR`] when it was pressed.
    /// So a press meant for the page, or for the request before, answers nothing.
    fn is_read(&self, id: TabKey, asked: PromptId, click: &ClickEvent, cx: &App) -> bool {
        let Some(ui) = self.ui.get(&id) else {
            return false;
        };
        let pressed = match click {
            ClickEvent::Mouse(_) => ui.prompt_pressed,
            _ => self.clock(cx),
        };
        let since = ui.prompt_since.filter(|(prompt, ..)| *prompt == asked);
        since.is_some_and(|(.., since)| pressed >= since + READ_FOR)
    }

    /// Notes from when on what each page asks for is in sight, once per frame at `now`: from when its square
    /// `rests` on the stage with it, at the place that says. One that took the place of another, whose square
    /// is on its way, came to another place at once or is not on screen begins anew.
    pub(super) fn note_prompts(&mut self, now: Duration, rests: &BTreeMap<TabKey, TileRect>) {
        for (id, ui) in &mut self.ui {
            let prompt = self.tabs.tab(*id).and_then(BrowserTab::prompt);
            let prompt = prompt.and_then(|prompt| Some((prompt.id, *rests.get(id)?)));
            if ui.prompt_since.map(|(prompt, at, _)| (prompt, at)) != prompt {
                ui.prompt_since = prompt.map(|(prompt, at)| (prompt, at, now));
            }
        }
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

    /// The permissions the page of tab `id` has, if there are any, each with a button that takes it away.
    pub(super) fn render_grants(
        &self,
        id: TabKey,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let colors = self.colors();
        let tab = self.tabs.tab(id)?;
        let grants = tab.grants();
        if grants.is_empty() {
            return None;
        }
        let origin = SharedString::from(tab.page_context()?.origin.clone());
        let host = origin.split_once("://").map_or(&*origin, |(_, host)| host);
        let grants = grants.into_iter().enumerate().map(|(i, (ask, scope))| {
            let says = SharedString::from(match scope {
                GrantScope::Session => format!("{host} can {ask} until you quit"),
                _ => format!("This page can {ask}"),
            });
            // What it is about, wherever it stands: another one that takes its place was not pressed.
            let about = SharedString::from(format!("{origin} can {ask}"));
            let origin = origin.clone();
            let stop = SharedString::from(format!("pill-{i}"));
            let focus = kept_focus((id, about.clone()), window, cx);
            let stop = word_button(stop, "Stop allowing", colors)
                .track_focus(&focus)
                .aria_description(says.clone());
            let stop = does(
                stop,
                cx.listener(move |this, click: &ClickEvent, window, cx| {
                    if !goes_on(click) {
                        this.revoke(&origin, &ask, cx);
                        this.goes_with(&focus, window);
                    }
                }),
            );
            let text = div().id("granted").test_support().min_w_0().child(says);
            div()
                .id(about)
                .flex_initial()
                .max_w_full()
                .flex()
                .flex_row()
                .items_center()
                .gap(px(8.))
                .child(text)
                .child(stop)
        });
        let grants: Vec<_> = grants.collect();
        Some(gives_way(
            row_below(colors.chrome, colors.line)
                .on_any_mouse_down(cx.listener(|w, _, window, cx| w.chrome_pressed(window, cx)))
                .flex_wrap()
                .items_center()
                .gap_x(px(16.))
                .children(grants),
        ))
    }

    /// What the browser says below the header of tab `id`, if the address there did not bring what shows
    /// ([`crate::strip::Strip`]).
    pub(super) fn render_trouble(&self, id: TabKey, cx: &mut Context<Self>) -> Option<AnyElement> {
        let colors = self.colors();
        let banner = self.ui.get(&id).and_then(|ui| ui.banner.as_ref());
        let trouble = self.tabs.tab(id)?.strip(banner)?;
        let says = SharedString::from(trouble.says);
        let again = trouble.try_again.then(|| {
            does(
                word_button("strip-again", TRY_AGAIN, colors),
                cx.listener(move |this, click: &ClickEvent, _, cx| {
                    if !goes_on(click) {
                        this.navigate_with(id, cx, BrowserTab::reload);
                    }
                }),
            )
        });
        Some(gives_way(
            strip("strip", says, colors.error, colors)
                .on_any_mouse_down(cx.listener(|w, _, window, cx| w.chrome_pressed(window, cx)))
                .children(again),
        ))
    }

    /// The button that has this `focus` goes with a press of it. Who has the keyboard on it, however they
    /// pressed it, goes on where they were in the page, and else the focus stays where it is.
    pub(super) fn goes_with(&mut self, focus: &FocusHandle, window: &Window) {
        if focus.is_focused(window) {
            self.refocus = true;
            // An address that is half typed has it before the page.
            if !self.active().typing().is_text() {
                self.hand_to_web_view();
            }
        }
    }

    /// What the browser has to say to the user of tab `id`, if anything: a few lines at most, however
    /// much a page or its server had a say in it, and from their beginning, which is the browser's.
    pub(super) fn render_notice(
        &self,
        id: TabKey,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let colors = self.colors();
        let notice = SharedString::from(said_in_a_row(self.tabs.tab(id)?.notice()?));
        let focus = kept_focus((id, "dismiss".into()), window, cx);
        let dismiss = sign_button("notice-dismiss", "×", "Dismiss", colors).track_focus(&focus);
        Some(gives_way(
            row_below(colors.raised, colors.line)
                .id("notice")
                .test_support()
                .role(Role::Status)
                .aria_label(notice.clone())
                .items_start()
                .on_any_mouse_down(cx.listener(|w, _, window, cx| w.chrome_pressed(window, cx)))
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
                    self.tipped(Tip::Dismiss(id), dismiss),
                    cx.listener(move |this, _: &ClickEvent, window, cx| {
                        if let Some(tab) = this.tabs.tab_mut(id) {
                            tab.dismiss_notice();
                        }
                        this.goes_with(&focus, window);
                        cx.notify();
                    }),
                )),
        ))
    }
}

/// How wide the field of an address is at most, in pixels.
const ADDRESS_PX: f32 = 640.0;

/// What an empty address says.
pub(super) const ADDRESS_HINT: &str = "Search or type an address";

/// How far an address is from the sides of what it is pressed on, how wide a letter of a host and one of the
/// words before it is, about, and how much of a path is worth showing, in pixels.
const CHIP_PAD_PX: f32 = 5.0;
const HOST_LETTER_PX: f32 = 7.6;
const LABEL_LETTER_PX: f32 = 7.0;
const LEAST_PATH_PX: f32 = 24.0;

/// How wide `host` is with the room around it, in pixels: about, and no less.
fn host_px(host: &str) -> f32 {
    2.0 * CHIP_PAD_PX + HOST_LETTER_PX * host.chars().count() as f32
}

/// How much wider `label` is than the longest one of a page that came, in pixels: about, and no less.
fn longer_px(label: &str) -> f32 {
    let usual = Security::LoopbackHttp.label().chars().count();
    LABEL_LETTER_PX * label.chars().count().saturating_sub(usual) as f32
}

/// How many lines of a notice show.
const NOTICE_LINES: usize = 3;

/// How long what a page asks for is in sight before an answer to it counts.
const READ_FOR: Duration = Duration::from_millis(500);

/// The key that goes to "Deny".
const PROMPT_KEY: &str = "F6";

/// How wide the answers of a prompt are beside each other, with the room around them, and a letter of its
/// text, in pixels: about, and no less.
const ANSWERS_PX: f32 = 400.0;
const PROMPT_LETTER_PX: f32 = 7.5;

/// How high a line of its text is, how far its lines are apart, and how much room there is above and below
/// them, in pixels: less where the square is low, so that "Deny" shows whole in one that is 64 pixels high
/// with its frame and its header.
const PROMPT_LINE_PX: f32 = 20.0;
const PROMPT_GAP_PX: f32 = 6.0;
const PROMPT_PAD_PX: f32 = 6.0;
const LOW_PROMPT_PAD_PX: f32 = 1.0;

/// How high a prompt is in a square `width` pixels wide whose text is `letters` long, in pixels, with the
/// answers `beside` that or below it: about, and no less.
fn prompt_px(width: f32, letters: f32, beside: bool) -> f32 {
    let of = |rows: f32| rows * (WORD_BUTTON_PX + PROMPT_GAP_PX);
    let inside = (width - 2.0 * ROW_INSET_PX).max(1.0);
    let rows = match beside {
        true => of(1.0),
        false => {
            (letters / inside).ceil() * PROMPT_LINE_PX + of((ANSWERS_PX / inside).ceil().min(4.0))
        }
    };
    2.0 * PROMPT_PAD_PX + rows
}

/// What closes a square, with the key that does.
const CLOSE: &str = if cfg!(target_os = "macos") {
    "Close (⌘W)"
} else {
    "Close (Ctrl+W)"
};

/// What has the browser ask for an address once more, wherever that is offered.
const TRY_AGAIN: &str = "Try again";

/// A button of the history: it stands back behind the address until the pointer or the keyboard is on it, and
/// is fainter, and no stop of Tab, where it leads nowhere.
fn quiet<E: InteractiveElement + Styled>(button: E, leads: bool, colors: Colors) -> E {
    let button = button.text_color(colors.faint);
    match leads {
        true => button
            .hover(move |s| s.bg(colors.line).text_color(colors.text))
            .focus_visible(move |s| s.border_color(colors.text).text_color(colors.text)),
        false => button.opacity(0.35).tab_stop(false).cursor_default(),
    }
}

/// A row below a header, on `ground` and with a line below it.
fn row_below(ground: Rgba, line: Rgba) -> Div {
    div()
        .flex()
        .flex_row()
        .gap(px(6.))
        .px(px(ROW_INSET_PX))
        .py(px(4.))
        .bg(ground)
        .border_b_1()
        .border_color(line)
        .text_size(px(ROW_TEXT_PX))
}

/// The mark at the side of a row that says why there is not what was asked for: `colour` says how bad that is.
pub(super) fn side_mark(colour: Rgba) -> Div {
    let side = div().absolute().left_0().top_0().bottom_0();
    side.w(px(3.)).bg(colour)
}

/// The row `id` above a page that `says` why there is not what was asked for, with a mark of the colour `mark`
/// at its side. What can be done about that comes after the words.
fn strip(
    id: &'static str,
    says: SharedString,
    mark: Rgba,
    colors: Colors,
) -> impl StatefulInteractiveElement + Styled + ParentElement + IntoElement {
    row_below(colors.raised, colors.line_strong)
        .id(id)
        .test_support()
        .role(Role::Status)
        .aria_label(says.clone())
        .relative()
        .items_start()
        .child(side_mark(mark))
        .child(
            div()
                .flex_1()
                .min_w_0()
                // As high as the button beside it while it is one line.
                .py(px(3.))
                .child(says),
        )
}

/// A row above a page that is cut off, to nothing if need be, before the prompt gives way at all.
fn gives_way(row: impl Styled + IntoElement) -> AnyElement {
    row.flex_shrink(1000.)
        .min_h_0()
        .overflow_hidden()
        .into_any_element()
}

/// Where a web surface shows an HTML page: the page area names the address while the web
/// view (a backend's, placed over this area) draws it.
fn web_placeholder(
    url: &str,
    title: Option<&str>,
    loading: bool,
    size: TextSize,
) -> impl IntoElement {
    let state = if loading { "loading" } else { "shown" };
    let label = format!("HTML page ({state}): {url}");
    let title = title.unwrap_or("HTML page").to_owned();
    said_on_paper(size)
        .id("page-web")
        .test_support()
        .role(Role::Group)
        .aria_label(SharedString::from(label))
        .child(
            div()
                .id("page-web-title")
                .test_support()
                .child(heading(title, size)),
        )
        .child(
            div()
                .id("page-web-address")
                .test_support()
                .text_color(on_paper().faint)
                .child(SharedString::from(format!(
                    "This page is HTML, shown by the web view: {url}"
                ))),
        )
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
