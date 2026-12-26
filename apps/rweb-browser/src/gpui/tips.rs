//! The tips of the browser's own buttons in the window ([`crate::tips`] says which shows, and where).
//!
//! What has a tip is made by [`BrowserWindow::tipped`], which hangs an element in it that shows nothing and
//! notes where that is in each frame. The tip is drawn by one element after the bar, the squares and the
//! overlay that is open, from what this very frame noted: it goes where its button goes, and there is none
//! without its button. What that says is what its button is called to who cannot see it, and for them it is
//! not said again.

use std::cell::RefCell;
use std::rc::Rc;
use std::time::Duration;

use gpui_kit::prelude::*;
use gpui_kit::{
    AnyElement, App, AvailableSpace, Context, DispatchPhase, Div, Element, Hitbox, HitboxBehavior,
    MouseExitEvent, MouseMoveEvent, Role, ScrollEvent, SharedString, Task, TestSupportExt as _,
    WeakEntity, Window, accesskit, canvas, div, point, px, size,
};

use super::overlays::written;
use super::stage::window_rect;
use super::theme::Colors;
use super::topbar::tile;
use super::{
    Back, BrowserWindow, CloseTab, Command, Forward, OnStage, Reload, SearchOrAsk, SizeText, Stop,
    ToggleDevtools, has_focus,
};
use crate::address::{Address, PATH_CHARS};
use crate::bsp::TileRect;
use crate::commands::StageCommand;
use crate::desks::{DockEdge, StageMove};
use crate::tab::BrowserTab;
use crate::text_size::TextStep;
use crate::tips::{ButtonTips, HIGH_PX, Room, Tip};
use crate::web::TabKey;

/// How far apart what a tip says is, and how far that is from its sides, in pixels.
const BETWEEN_PX: f32 = 8.0;

/// What the window knows of its tips.
#[derive(Default)]
pub(super) struct Tips {
    /// Which one shows.
    which: ButtonTips,
    /// The wait until the pointer rested.
    wait: Option<Task<()>>,
    /// What the tip of the frame being made is of.
    shows: Option<Tip>,
    /// What that is called, once it was made for the frame.
    called: RefCell<Option<SharedString>>,
    /// All that has a tip and is drawn in the last frame, what is in something else after it.
    noted: Rc<RefCell<Vec<Noted>>>,
    drawn: Rc<RefCell<Option<TipDrawn>>>,
}

impl Tips {
    /// Has `button` have the tip `tip`, which says what it is called. What is in it and has one too is put
    /// in it after this.
    pub(super) fn on<E: Element + ParentElement>(&self, tip: Tip, button: E) -> E {
        if self.shows == Some(tip) {
            let mut node = accesskit::Node::new(Role::Button);
            button.write_a11y_info(&mut node);
            let called = node.label().map(|label| label.to_owned().into());
            *self.called.borrow_mut() = called;
        }
        let noted = self.noted.clone();
        let here = canvas(
            move |bounds, window, _| {
                let over = window.insert_hitbox(bounds, HitboxBehavior::Normal);
                noted.borrow_mut().push(Noted { tip, over });
            },
            |_, (), _, _| (),
        );
        // Its border too.
        button.child(here.absolute().inset(px(-1.)))
    }
}

/// Something with a tip as a frame drew it.
struct Noted {
    tip: Tip,
    over: Hitbox,
}

/// A tip as it was drawn.
#[derive(Clone, Debug, PartialEq)]
pub struct TipDrawn {
    /// What it is of.
    pub tip: Tip,
    /// What it says of that. Nothing of a tab whose page has no title of its own, but its address.
    pub says: SharedString,
    /// The address after that, of a tab that has one: the origin, and the path.
    pub address: Option<[SharedString; 2]>,
    /// The key that does the same.
    pub key: Option<SharedString>,
    /// Where it is in the window.
    pub place: TileRect,
}

impl BrowserWindow {
    /// The tip that shows, as last drawn.
    pub fn tip_drawn(&self) -> Option<TipDrawn> {
        self.tips.drawn.borrow().clone()
    }

    /// A frame is made for `now`.
    pub(super) fn begin_tips(&mut self, now: Duration) {
        self.tips.shows = self.tips.which.shown(now);
        self.tips.called.take();
        self.tips.drawn.take();
        self.tips.noted.borrow_mut().clear();
    }

    /// Has `button` have the tip `tip` ([`Tips::on`]).
    pub(super) fn tipped<E: Element + ParentElement>(&self, tip: Tip, button: E) -> E {
        self.tips.on(tip, button)
    }

    /// The pointer is on `on` now, or on nothing that has a tip. While a button of it is `held` it comes to
    /// nothing.
    fn tip_pointed(&mut self, on: Option<Tip>, held: bool, cx: &mut Context<Self>) {
        let now = self.clock(cx);
        let tips = &mut self.tips;
        let on = on.filter(|_| !held || tips.which.pointed() == on);
        if !tips.which.pointer(on, now) {
            return;
        }
        self.await_tip(now, cx);
    }

    /// The wheel was turned somewhere in the window ([`ButtonTips::turned`]).
    fn tip_turned(&mut self, cx: &mut Context<Self>) {
        let now = self.clock(cx);
        self.tips.which.turned(now);
        self.await_tip(now, cx);
    }

    /// Has a frame made when the next tip shows, and one now if another one shows than in the last.
    fn await_tip(&mut self, now: Duration, cx: &mut Context<Self>) {
        let tips = &mut self.tips;
        tips.wait = tips.which.due(now).map(|left| {
            cx.spawn(async move |this, cx| {
                cx.background_executor().timer(left).await;
                let _ = this.update(cx, |_, cx| cx.notify());
            })
        });
        if tips.which.shown(now) != tips.shows {
            cx.notify();
        }
    }

    /// The user does something else now: no tip is in the way.
    pub(super) fn button_tip_sent_away(&mut self, cx: &mut Context<Self>) {
        let now = self.clock(cx);
        self.tips.which.send_away(now);
        self.tips.wait = None;
        if self.tips.shows.is_some() {
            cx.notify();
        }
    }

    /// The tip that shows in the frame made for `now`, if one does, and what hears where the pointer is on
    /// all that has one. It comes after all of that, and takes nothing of the pointer.
    pub(super) fn render_tip(
        &self,
        now: Duration,
        window: &Window,
        cx: &Context<Self>,
    ) -> AnyElement {
        let on = self.tips.which.pointed();
        let shows = self.tips.shows.zip(self.tips.called.take());
        let mut shows = shows.map(|(tip, called)| {
            let says = self.said_of(tip, called, window, cx);
            (says, self.room_of_tip(tip, now, window))
        });
        let (view, colors) = (cx.weak_entity(), self.colors());
        let (noted, drawn) = (self.tips.noted.clone(), self.tips.drawn.clone());
        let heard = (view.clone(), noted.clone());
        let place = move |_, window: &mut Window, cx: &mut App| {
            let noted = noted.borrow();
            // What moved away under the pointer has it no more, nor when it comes back there. Nor has a pill on
            // which the button came there that closes it: what is on top is the last of them.
            let pointer = window.mouse_position();
            let mut under = noted.iter().rev().map(|n| {
                let (button, clip) = (n.over.bounds, n.over.content_mask.bounds);
                (n.tip, button, clip)
            });
            let under = under.find(|(_, button, clip)| button.intersect(clip).contains(&pointer));
            let at = under.filter(|(tip, ..)| Some(*tip) == on);
            if on.is_some() && at.is_none() {
                let _ = view.update(cx, |w, cx| w.tip_lost(cx));
            }
            let ((_, button, clip), (mut says, room)) = (at?, shows.take()?);
            let room = room.unwrap_or(Room::Row(tile(clip)));
            let whole = size(AvailableSpace::MaxContent, AvailableSpace::MaxContent);
            let mut alone = line(&says, colors).into_any_element();
            let wide = alone.layout_as_root(whole, window, cx).width;
            let place = room.place(tile(button.intersect(&clip)), f32::from(wide).ceil())?;
            says.place = place;
            let line = line(&says, colors).id("tip").test_support();
            let mut tip = line.w(px(place.w)).into_any_element();
            let at = point(px(place.x), px(place.y));
            tip.prepaint_as_root(at, whole, window, cx);
            *drawn.borrow_mut() = Some(says);
            Some(tip)
        };
        let paint = move |_, tip: Option<AnyElement>, window: &mut Window, cx: &mut App| {
            if let Some(mut tip) = tip {
                tip.paint(window, cx);
            }
            hears(heard, window);
        };
        canvas(place, paint).absolute().into_any_element()
    }

    /// What the pointer was on is not under it any more.
    fn tip_lost(&mut self, cx: &App) {
        let now = self.clock(cx);
        self.tips.which.lost(now);
        self.tips.wait = None;
    }

    /// Where the tip `tip` may be in the frame made for `now`: `None` for what is seen of the row or the overlay
    /// that its button is in.
    fn room_of_tip(&self, tip: Tip, now: Duration, window: &Window) -> Option<Room> {
        match tip {
            Tip::Desk(_) | Tip::Pill(_) | Tip::Close(_) | Tip::NewTab | Tip::Spread | Tip::Menu => {
                let (bar, _) = self.bar_and_room(window);
                let window = window_rect(window);
                Some(match self.tabs.desks().bar_edge() {
                    DockEdge::Top => Room::Below { bar, window },
                    DockEdge::Bottom => Room::Row(bar),
                    DockEdge::Left | DockEdge::Right => Room::Rail(bar),
                })
            }
            Tip::Back(tab)
            | Tip::Forward(tab)
            | Tip::Reload(tab)
            | Tip::Stop(tab)
            | Tip::Badge(tab)
            | Tip::TextSize(tab)
            | Tip::Lock(tab)
            | Tip::Solo(tab)
            | Tip::Dock(tab)
            | Tip::CloseSquare(tab) => self.header_rect(tab, now).map(Room::Row),
            // The drawer cuts nothing off, and a rail can be right beside its button.
            Tip::CloseDevtools => Some(Room::Row(self.bar_and_room(window).1)),
            Tip::Dismiss(_)
            | Tip::FindPrevious
            | Tip::FindNext
            | Tip::FindClose
            | Tip::CloseBadge
            | Tip::BarAt(_)
            | Tip::Service(_) => None,
        }
    }

    /// What `tip` says of something that is `called` this: that, and what its sign can not say.
    fn said_of(
        &self,
        tip: Tip,
        called: SharedString,
        window: &Window,
        cx: &Context<Self>,
    ) -> TipDrawn {
        let desks = self.tabs.desks();
        let mut key = self.key_of(tip, window, cx).map(SharedString::from);
        let mut address = None;
        let says = match tip {
            Tip::Desk(desk) => match desks.all().get(desk).map_or(0, |desk| desk.len()) {
                0 => format!("{called} · no tabs").into(),
                1 => format!("{called} · 1 tab").into(),
                tabs => format!("{called} · {tabs} tabs").into(),
            },
            // Another lock holds it back too: a press changes nothing of what goes.
            Tip::Lock(tab) if self.tabs.is_held_back(tab) => called,
            Tip::Lock(tab) => {
                let lock = LockSays::of(self.tabs.tab(tab));
                let does = match desks.is_locked(tab) {
                    true => lock.unlocks,
                    false => lock.locks,
                };
                format!("{called}: {does}").into()
            }
            Tip::Pill(tab) => {
                let tab = self.tabs.tab(tab);
                address = tab.and_then(BrowserTab::asked);
                // A page without a title of its own is called by its address, which is said once.
                match address.is_some() && !tab.is_some_and(BrowserTab::calls_itself) {
                    true => "".into(),
                    false => called,
                }
            }
            Tip::FindPrevious | Tip::FindNext | Tip::FindClose => {
                let (says, own) = by_its_key(called);
                // Those of the arrows are the field's: elsewhere they press a button, or send a question.
                let goes = has_focus(&self.find_input, window, cx)
                    && self.tabs.find_total().is_some_and(|all| all.hits > 0);
                key = own.filter(|_| tip == Tip::FindClose || goes);
                says
            }
            // Its key closes the active square, whichever it is on.
            Tip::CloseSquare(_) => by_its_key(called).0,
            _ => called,
        };
        TipDrawn {
            tip,
            says,
            address: address.map(in_two),
            key,
            place: TileRect::default(),
        }
    }

    /// The key that does now what a click on `tip` does, if one does.
    fn key_of(&self, tip: Tip, window: &Window, cx: &Context<Self>) -> Option<String> {
        use StageCommand as Does;
        let desks = self.tabs.desks();
        // A command is for the active square.
        let is_front = |tab: TabKey| self.front() == Some(tab);
        // One of the stage does the same where it is the same move.
        let on_stage = |does: Does, click: Option<StageMove>| {
            let is_same = click.is_some() && self.stage_move(does, window) == click;
            is_same.then(|| Command::of(&OnStage(does))).flatten()
        };
        let command = match tip {
            Tip::NewTab => Command::of(&SearchOrAsk),
            Tip::Close(tab) | Tip::CloseSquare(tab) => {
                Command::of(&CloseTab).filter(|_| is_front(tab))
            }
            Tip::Back(tab) => Command::of(&Back).filter(|_| is_front(tab)),
            Tip::Forward(tab) => Command::of(&Forward).filter(|_| is_front(tab)),
            Tip::Reload(tab) => Command::of(&Reload).filter(|_| is_front(tab)),
            Tip::Stop(tab) => Command::of(&Stop).filter(|_| is_front(tab)),
            Tip::TextSize(tab) => {
                Command::of(&SizeText(TextStep::Normal)).filter(|_| is_front(tab))
            }
            Tip::CloseDevtools => Command::of(&ToggleDevtools),
            Tip::Desk(desk) => on_stage(Does::ShowDesk(desk), Some(StageMove::SwitchDesk(desk))),
            Tip::Spread => on_stage(Does::AloneOrSpread, desks.spread_or_solo()),
            Tip::Solo(tab) => on_stage(Does::AloneOrSpread, Some(StageMove::Solo(tab))),
            Tip::Dock(tab) => on_stage(Does::DockOrPull, Some(StageMove::DockToBar(tab))),
            _ => None,
        };
        let command = command.filter(|command| (command.offered)(self, window, cx));
        let key = command?.keys.first()?;
        Some(written([*key], cx))
    }
}

/// What the lock of a square does: in one place, so that who sees its button and who does not are told the same.
/// It holds back what is new: a conversation that was told of the square before keeps that, and its service gets
/// it again with each question.
pub(super) struct LockSays {
    /// For who cannot see the button, whether the square is locked or not.
    pub(super) told: &'static str,
    /// What a tip has behind what the button is called while it locks the square, and while it unlocks it.
    locks: &'static str,
    unlocks: &'static str,
}

impl LockSays {
    /// That of the square of `tab`.
    pub(super) fn of(tab: Option<&BrowserTab>) -> Self {
        match tab.and_then(BrowserTab::conversation) {
            None => Self {
                told: "Nothing new of a locked square goes to a service",
                locks: "send nothing new to AI services",
                unlocks: "all of it may go to AI services",
            },
            // The service it is with gets it with each question, locked or not.
            Some(_) => Self {
                told: "Nothing new of a locked conversation goes to another conversation",
                locks: "send nothing new to other conversations",
                unlocks: "all of it may go to other conversations",
            },
        }
    }
}

/// What a button that is `called` by its key too is called without that, and the key.
fn by_its_key(called: SharedString) -> (SharedString, Option<SharedString>) {
    let parts = called.strip_suffix(')').and_then(|c| c.rsplit_once(" ("));
    let parts = parts.map(|(says, key)| (says.to_owned(), key.to_owned()));
    match parts {
        Some((says, key)) => (says.into(), Some(key.into())),
        None => (called, None),
    }
}

/// The address of a page as a tip says it: the origin, which tells whose page it is, and the path.
fn in_two(address: &Address) -> [SharedString; 2] {
    let all = address.cut_to(PATH_CHARS);
    let (origin, path) = all.split_at(address.origin.len());
    [origin, path].map(|part| part.to_owned().into())
}

/// The one line of a tip that `says` this. Where it is too long the path of an address gives way first, then
/// the words, and the origin last: that at its start, for its end says whose page it is.
fn line(says: &TipDrawn, colors: Colors) -> Div {
    let words = |id: &'static str, text: &SharedString| {
        let words = div().id(id).test_support().min_w_0().truncate();
        words.child(text.clone())
    };
    let gap = || div().flex_none().w(px(BETWEEN_PX));
    let own = Some(&says.says).filter(|own| !own.is_empty());
    let address = says.address.as_ref().map(|[origin, path]| {
        let origin = words("tip-origin", origin).text_ellipsis_start();
        let origin = origin.when(own.is_some(), |d| d.text_color(colors.faint));
        let path = words("tip-path", path).flex_shrink(1e9);
        let gap = own.map(|_| gap());
        (gap, origin, path.text_color(colors.faint))
    });
    let key = says.key.as_ref().map(|key| {
        let key = words("tip-key", key).flex_none();
        (gap(), key.text_color(colors.faint))
    });
    div()
        .h(px(HIGH_PX))
        .px(px(BETWEEN_PX))
        .flex()
        .flex_row()
        .items_center()
        .overflow_hidden()
        .bg(colors.raised)
        .border_1()
        .border_color(colors.line_strong)
        .rounded(px(5.))
        .text_color(colors.text)
        .text_size(px(12.))
        .children(own.map(|own| words("tip-says", own).flex_shrink(1e4)))
        .when_some(address, |d, (gap, origin, path)| {
            d.children(gap).child(origin).child(path)
        })
        .when_some(key, |d, (gap, key)| d.child(gap).child(key))
}

/// Has the window hear what of all that is `noted` the pointer is on, wherever that goes.
fn hears((view, noted): (WeakEntity<BrowserWindow>, Rc<RefCell<Vec<Noted>>>), window: &mut Window) {
    let (left, turned) = (view.clone(), view.clone());
    window.on_mouse_event(move |event: &MouseMoveEvent, phase, window, cx| {
        if phase == DispatchPhase::Bubble {
            let on = {
                let noted = noted.borrow();
                // What is in something else is after it.
                let mut last = noted.iter().rev();
                last.find(|n| n.over.is_hovered(window)).map(|n| n.tip)
            };
            let held = event.pressed_button.is_some();
            let _ = view.update(cx, |w, cx| w.tip_pointed(on, held, cx));
        }
    });
    window.on_mouse_event(move |_: &MouseExitEvent, phase, _, cx| {
        if phase == DispatchPhase::Bubble {
            let _ = left.update(cx, |w, cx| w.tip_pointed(None, false, cx));
        }
    });
    window.on_mouse_event(move |_: &ScrollEvent, phase, _, cx| {
        if phase == DispatchPhase::Capture {
            let _ = turned.update(cx, |w, cx| w.tip_turned(cx));
        }
    });
}

#[cfg(all(test, feature = "gpui-test"))]
mod tests {
    use gpui_kit::{Bounds, Point, TestAppContext, WindowBounds, WindowOptions};
    use rweb_runtime::RuntimeLimits;
    use rweb_runtime::transport::{FetchError, Fetcher, LocalFuture, Request, Response};

    use super::*;
    use crate::embedder::BrowserEmbedder;
    use crate::gpui::PlatformFilePicker;
    use crate::gpui::theme::RAIL_PX;

    /// Answers nothing.
    struct Never;

    impl Fetcher for Never {
        fn fetch(&self, _: Request) -> LocalFuture<Result<Response, FetchError>> {
            Box::pin(std::future::pending())
        }
    }

    /// A rail on the right is right beside the button that closes the drawer, and nothing cuts off what the
    /// drawer has: a tip that is short enough would lie over the rail.
    #[gpui_kit::test]
    fn the_tip_of_what_closes_the_drawer_has_no_room_in_a_rail(cx: &mut TestAppContext) {
        let embedder = Rc::new(BrowserEmbedder::new());
        let limits = RuntimeLimits::default();
        let runtime = crate::runtime(Rc::new(Never), embedder.clone(), limits, None);
        let options = WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(Bounds {
                origin: Point::default(),
                size: size(px(1000.), px(700.)),
            })),
            ..Default::default()
        };
        let (window, view) = cx
            .update(|cx| {
                super::super::init(cx);
                gpui_kit::open_window(options, cx, |window, cx| {
                    let picker = Rc::new(PlatformFilePicker);
                    cx.new(|cx| BrowserWindow::new(Rc::new(runtime), embedder, picker, window, cx))
                })
            })
            .expect("the window opens");
        for (edge, left) in [(DockEdge::Left, RAIL_PX), (DockEdge::Right, 0.)] {
            let room = cx.update_window(window, |_, window, cx| {
                view.update(cx, |w, cx| {
                    let _ = w.apply_stage(StageMove::SetDockEdge(edge), cx);
                    let now = w.clock(cx);
                    w.room_of_tip(Tip::CloseDevtools, now, window)
                })
            });
            let beside = TileRect::new(left, 0., 1000. - RAIL_PX, 700.);
            assert_eq!(room.unwrap(), Some(Room::Row(beside)), "{edge:?}");
        }
    }
}
