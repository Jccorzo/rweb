//! The menu of something the user pressed with the right button, or that has the keyboard when they ask for
//! its menu with a key: a tab in the bar, a page, a link in it.
//!
//! What it is about, which rows it has and what each does with that is [`crate::about`]'s to say. The menu is
//! an overlay of the browser's like the others ([`super::overlays`]). It stands where the pointer was, or
//! below what has the focus, and says nothing that the page says.
//!
//! A document tells of the right button by itself. In an interactive page an element over all of it hears of
//! every press ([`asks`]), so that no page can keep one to itself, and what has a menu of its own there or is
//! a link says so when it hears of the press after that. An HTML page keeps its web view's menu, and a 3D
//! scene moves with that button.

use gpui_kit::prelude::*;
use gpui_kit::{
    AnyElement, App, ClipboardItem, Context, DispatchPhase, Focusable as _, HitboxBehavior,
    MouseButton, MouseDownEvent, Pixels, Point, Window, anchored, canvas, point, px,
};

use super::overlays::{Line, MARGIN_PX, Panel, grouped};
use super::stage::window_rect;
use super::theme::HEADER_PX;
use super::{BrowserWindow, TabUi};
use crate::about::{About, Act, leads_to};
use crate::address::Address;
use crate::around::Part;
use crate::desks::{DockEdge, StageMove};
use crate::layers::Overlay;
use crate::tab::{BrowserTab, Slot};
use crate::web::TabKey;

/// How wide such a menu is, in pixels.
const WIDE_PX: f32 = 200.0;

/// Lies over all of the page area of tab `id`, as its last child, takes nothing of the pointer from what is
/// under it, and has the window ask for the page's menu where the right button is pressed. That comes once
/// the press was heard by what it is on: that may be a link, or a text field.
pub(super) fn asks(id: TabKey, cx: &Context<BrowserWindow>) -> impl IntoElement + use<> {
    let view = cx.weak_entity();
    canvas(
        |bounds, window, _| window.insert_hitbox(bounds, HitboxBehavior::Normal),
        move |_, over, window, _| {
            window.on_mouse_event(move |event: &MouseDownEvent, phase, window, cx| {
                if phase == DispatchPhase::Capture
                    && event.button == MouseButton::Right
                    && over.is_hovered(window)
                {
                    let at = event.position;
                    let _ = view.update(cx, |w, cx| {
                        w.pointer.asks = Some(About::Page(id));
                        cx.defer_in(window, move |w, _, cx| {
                            if let Some(about) = w.pointer.asks.take() {
                                w.show_about(about, at, cx);
                            }
                        });
                    });
                }
            });
        },
    )
    .absolute()
    .top_0()
    .left_0()
    .size_full()
}

impl BrowserWindow {
    /// Whether [`asks`] is to hear for the page of tab `id`: neither a document nor a web view shows there,
    /// nor a 3D scene.
    pub(super) fn asks_for(&self, id: TabKey) -> bool {
        let ui = self.ui.get(&id);
        !self.shows_web(id) && ui.is_some_and(|ui| !ui.shows_document() && ui.scene.is_none())
    }

    fn shows_web(&self, id: TabKey) -> bool {
        let slot = self.tabs.tab(id).map(BrowserTab::slot);
        matches!(slot, Some(Slot::Web(_)))
    }

    /// The right button is pressed on a link to `href` in the page of tab `id`, or, `None`, on a text field
    /// there, whose menu is its own.
    pub(super) fn right_pressed_on(&mut self, id: TabKey, link: Option<&str>) {
        self.pointer.asks = link.map(|href| self.about_link(id, href));
    }

    /// The link to `href` in the page of tab `id`, as that is now: where it leads is read from there, and
    /// the page may go while the menu is open.
    fn about_link(&self, tab: TabKey, href: &str) -> About {
        let page = self.tabs.tab(tab);
        let site = page.and_then(BrowserTab::page_context);
        let leads = page.and_then(|page| page.link_address(href).ok());
        // One to another site has all of it in it.
        let leads = leads.filter(|to| site.is_some_and(|site| site.origin == to.origin));
        let href = match leads {
            // This would be read as another host.
            Some(to) if to.path.starts_with("//") => to.url(),
            Some(to) => to.path,
            None => href.to_owned(),
        };
        About::Link { tab, href }
    }

    /// Another page shows in tab `id` than before: the menu of the one before, or of a link in it, closes once
    /// the frame that shows it is made.
    pub(super) fn page_gone(&self, id: TabKey, window: &mut Window, cx: &mut Context<Self>) {
        if matches!(self.about(), Some(About::Page(tab) | About::Link { tab, .. }) if *tab == id) {
            let open = self.overlay.clone();
            cx.defer_in(window, move |this, _, cx| {
                if this.overlay == open {
                    this.set_overlay(None, cx);
                }
            });
        }
    }

    /// Opens the menu of `about`, which was pressed `at` a point of the window.
    pub(super) fn show_about(&mut self, about: About, at: Point<Pixels>, cx: &mut Context<Self>) {
        let whole = |at: Pixels| f32::from(at).round() as i32;
        let at = (whole(at.x), whole(at.y));
        self.set_overlay(Some(Overlay::Context { about, at }), cx);
    }

    /// The user asked with a key for the menu of what has the keyboard: a tab in the bar, else the page of
    /// the active square, or the link in it that has the focus. Nothing else in the bar has one, and there is
    /// none while an overlay is open.
    pub(super) fn ask_about_focus(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.overlay.is_some() {
            return;
        }
        if let Some(tab) = self.pill_with_focus(window) {
            let about = About::Tab(tab);
            let pill = self.bar_places().pills.get(&tab).copied();
            let pill = pill.unwrap_or_default();
            // Beside the pill, and not over it where the bar is below the stage.
            let y = match self.tabs.desks().bar_edge() {
                DockEdge::Bottom => pill.y,
                _ => pill.y + pill.h,
            };
            return self.show_about(about, point(px(pill.x), px(y)), cx);
        }
        if self.part_with_focus(window, cx) == Part::Bar {
            return;
        }
        let Some(id) = self.front() else { return };
        if self.shows_web(id) {
            // The key is its own.
            return cx.propagate();
        }
        let (Some(tab), Some(ui), Some(square)) = (
            self.tabs.tab(id),
            self.ui.get(&id),
            self.square_rect(id, window),
        ) else {
            return;
        };
        if ui.shows_document() {
            // It knows where its selection is, and asks as for the right button.
            let document = ui.document.focus_handle(cx);
            return document.dispatch_action(&rweb_flow::gpui::AskMenu, window, cx);
        }
        let link = ui.focus.node(window, cx).and_then(|node| tab.link_at(node));
        let below = link.is_some().then(|| ui.scrolls.as_ref()?.below_focused());
        let page = (square.x + MARGIN_PX, square.y + HEADER_PX + MARGIN_PX);
        let at = below.flatten().unwrap_or(point(px(page.0), px(page.1)));
        let about = match link {
            Some(href) => self.about_link(id, &href),
            None => About::Page(id),
        };
        self.show_about(about, at, cx);
    }

    /// The menu of `about`, with a corner `at` a point of the window. It stays inside of that.
    pub(super) fn render_about(
        &mut self,
        about: &About,
        at: (i32, i32),
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let selected = self.has_selection(about.tab(), cx);
        let groups = about.acts(self.tabs.desks(), selected).into_iter();
        let lines = grouped(groups.map(|acts| acts.into_iter().map(Line::Act).collect()));
        let panel = Panel {
            id: "about",
            label: about.label(),
            wide: WIDE_PX,
            high: (window_rect(window).h - 2.0 * MARGIN_PX).max(0.0),
        };
        // Where it would go over an edge it stands on the other side of the point.
        anchored()
            .position(point(px(at.0 as f32), px(at.1 as f32)))
            .child(self.render_lines(panel, &[lines], window, cx))
            .into_any_element()
    }

    /// Whether something is selected in the document of tab `id`, if that shows one.
    fn has_selection(&self, id: TabKey, cx: &App) -> bool {
        let ui = self.ui.get(&id).filter(|ui| ui.shows_document());
        let selected = |ui: &TabUi| ui.document.read(cx).flow().selection().non_empty();
        ui.and_then(selected).is_some()
    }

    /// What the menu that is open is about, if it is such a one.
    fn about(&self) -> Option<&About> {
        match self.overlay.as_ref()? {
            Overlay::Context { about, .. } => Some(about),
            _ => None,
        }
    }

    /// Whether `act` would do now what it is called, for what the open menu is about.
    pub(super) fn offers(&self, act: Act) -> bool {
        let about = self.about();
        about.is_some_and(|about| act.is_offered(about, &self.tabs))
    }

    /// Does `act` with what the open menu is about, whichever tab is active by now, and closes the menu first,
    /// as a command closes the overlay it came from. If the keyboard was on a tab in the bar it stays there,
    /// unless `act` shows a tab.
    pub(super) fn act(&mut self, act: Act, window: &mut Window, cx: &mut Context<Self>) {
        let Some(about) = self.about().cloned() else {
            return;
        };
        self.uncover(|w| {
            w.leave_overlay(window, cx);
            let shows = matches!(act, Act::ShowBeside | Act::ShowOnly);
            match (&about, w.pill_with_focus(window)) {
                (About::Tab(_), Some(pill)) if !shows => {
                    w.stay_in_bar(pill, window, cx, |w, cx| w.do_act(act, &about, cx));
                }
                _ => w.do_act(act, &about, cx),
            }
        });
    }

    fn do_act(&mut self, act: Act, about: &About, cx: &mut Context<Self>) {
        let id = about.tab();
        match act {
            Act::Back => self.navigate_with(id, cx, BrowserTab::back),
            Act::Forward => self.navigate_with(id, cx, BrowserTab::forward),
            Act::Reload => self.reload_in(id, cx),
            Act::Copy => {
                if let Some(document) = self.document_of(id).cloned() {
                    document.update(cx, |d, cx| d.copy(cx));
                }
            }
            Act::CopyAddress => self.copy_url(id, cx, |tab| tab.address().cloned()),
            Act::CopyLink => self.copy_url(id, cx, |tab| leads_to(about, tab)),
            Act::OpenBeside | Act::OpenInBar => {
                if let About::Link { tab, href } = about {
                    self.open_link(*tab, href, act == Act::OpenInBar, cx);
                }
            }
            _ => {
                if let Some(mv) = act.to_move(id, self.tabs.desks()) {
                    let _ = self.apply_stage(mv, cx);
                }
            }
        }
    }

    /// Copies the address that `of` says of tab `id`, whole.
    fn copy_url(
        &self,
        id: TabKey,
        cx: &mut Context<Self>,
        of: impl FnOnce(&BrowserTab) -> Option<Address>,
    ) {
        if let Some(address) = self.tabs.tab(id).and_then(of) {
            cx.write_to_clipboard(ClipboardItem::new_string(address.url()));
        }
    }

    /// Opens link `href` of the page of tab `id` in a tab of its own ([`StageMove::OpenLink`]): beside that
    /// square, or `docked`, in the bar. One that is refused, or goes out of the browser, opens none, as when
    /// it is followed.
    fn open_link(&mut self, id: TabKey, href: &str, docked: bool, cx: &mut Context<Self>) {
        let from = id;
        if let Some(Ok(link)) = self.tabs.tab_mut(id).map(|tab| tab.read_link(href)) {
            let _ = self.apply_stage(StageMove::OpenLink { from, link, docked }, cx);
        }
        cx.notify();
    }
}
