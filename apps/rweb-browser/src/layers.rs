//! What lies over the stage or is open beside it: the browser's own overlays ([`Overlay`]), and which
//! of all that is open Escape closes first ([`Open::first`]).
//!
//! Each of these is kept where it belongs (the overlay by the window, a drag by [`crate::drag`], find
//! by [`crate::find`], a page's dialogs by the page). [`Open`] is gathered from there when it is asked
//! for, and nothing of it is kept a second time.

use crate::about::About;
use crate::desks::Desks;
use crate::drag::StageDrag;
use crate::web::TabKey;

/// An overlay of the browser's: drawn over all of the window, with the keyboard, until it is closed.
/// There is at most one.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Overlay {
    /// What the badge of this tab's page says: the engine that shows it, and under which policy.
    Engine(TabKey),
    /// The menu of the browser's commands.
    Menu,
    /// The sheet of the browser's keyboard shortcuts.
    Shortcuts,
    /// The menu of something the user pressed with the right button, where that was pressed.
    Context {
        /// What it is about.
        about: About,
        /// Where it stands in the window, in whole pixels.
        at: (i32, i32),
    },
    /// The field for a search or a question.
    Composer,
    /// Whether to quit, with what is open in the tabs.
    Quit,
}

impl Overlay {
    /// Whether what it is about is still there, with the tabs as `desks` has them. It closes when that goes.
    pub fn is_there(&self, desks: &Desks) -> bool {
        match self {
            Self::Engine(tab) => desks.is_on_screen(*tab),
            Self::Context { about, .. } => about.is_there(desks),
            Self::Menu | Self::Shortcuts | Self::Composer | Self::Quit => true,
        }
    }
}

/// What is open now.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Open {
    /// Something is dragged over the stage, or a gutter is.
    pub drag: bool,
    /// The browser's overlay.
    pub overlay: Option<Overlay>,
    /// The page that has the keys has a dialog, popover or menu of its own open.
    pub page: bool,
    /// The find through the stage.
    pub find: bool,
    /// The comparison of the answers on the stage.
    pub comparison: bool,
    /// The user types in the address field of the active square.
    pub address: bool,
}

/// Something that is open, as Escape closes it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Layer {
    /// The drag is given up.
    Drag,
    /// The browser's overlay closes.
    Overlay(Overlay),
    /// The page closes what it has open, by its own rules.
    Page,
    /// Find closes.
    Find,
    /// The comparison closes.
    Comparison,
    /// The address is not being typed any more.
    Address,
}

impl Open {
    /// What Escape closes: one thing, the first one of these that is open. What is on top of the others
    /// and has the keyboard goes before what it lies over: the browser's overlay lies over all of the
    /// window, a page's dialog too, and to close something under it would not be seen. An address being
    /// typed goes last. `None`: the key is for what has the focus.
    pub fn first(&self) -> Option<Layer> {
        let open = |open: bool, layer: Layer| open.then_some(layer);
        open(self.drag, Layer::Drag)
            .or(self.overlay.clone().map(Layer::Overlay))
            .or(open(self.page, Layer::Page))
            .or(open(self.find, Layer::Find))
            .or(open(self.comparison, Layer::Comparison))
            .or(open(self.address, Layer::Address))
    }
}

/// How many things lie over the stage. While there is one, no web view shows: it would be drawn over
/// them ([`crate::web::WebSurfaces::set_overlays`]). Find, the comparison and the devtools drawer are
/// beside the squares, and what a page has open is drawn in its own square, so they do not count.
pub fn covers(overlay: Option<&Overlay>, drag: &StageDrag) -> usize {
    usize::from(overlay.is_some()) + usize::from(drag.covers())
}

#[cfg(test)]
mod tests {
    use super::*;

    use crate::bsp::TileRect;
    use crate::desks::{Desks, StageMove};
    use crate::drag::{Grab, Ground, Press};

    fn overlays() -> [Overlay; 6] {
        let about = About::Page(1);
        [
            Overlay::Engine(1),
            Overlay::Menu,
            Overlay::Shortcuts,
            Overlay::Context { about, at: (0, 0) },
            Overlay::Composer,
            Overlay::Quit,
        ]
    }

    #[test]
    fn escape_closes_the_first_that_is_open() {
        for overlay in overlays() {
            let mut open = Open {
                drag: true,
                overlay: Some(overlay.clone()),
                page: true,
                find: true,
                comparison: true,
                address: true,
            };
            // One at a time, each once, until nothing is left.
            let mut closed = Vec::new();
            while let Some(layer) = open.first() {
                match layer {
                    Layer::Drag => open.drag = false,
                    Layer::Overlay(_) => open.overlay = None,
                    Layer::Page => open.page = false,
                    Layer::Find => open.find = false,
                    Layer::Comparison => open.comparison = false,
                    Layer::Address => open.address = false,
                }
                closed.push(layer);
            }
            let order = [
                Layer::Drag,
                Layer::Overlay(overlay),
                Layer::Page,
                Layer::Find,
                Layer::Comparison,
                Layer::Address,
            ];
            assert_eq!(closed, order);
            assert_eq!(open, Open::default());
        }
    }

    #[test]
    fn what_an_overlay_is_about_takes_it_along() {
        // 1 beside 2, and 3 in the bar.
        let mut desks = Desks::new();
        desks.apply(StageMove::Open { beside: None }).unwrap();
        desks.apply(StageMove::Open { beside: None }).unwrap();
        desks.apply(StageMove::DockToBar(3)).unwrap();
        let context = |about| Overlay::Context { about, at: (0, 0) };
        let link = |tab| About::Link {
            tab,
            href: "/a".into(),
        };
        let there = |desks: &Desks, tab: TabKey| {
            let of = [
                Overlay::Engine(tab),
                context(About::Page(tab)),
                context(link(tab)),
                context(About::Tab(tab)),
            ];
            of.map(|overlay| overlay.is_there(desks))
        };
        assert_eq!(there(&desks, 1), [true; 4]);
        // One in the bar is seen by its pill alone.
        assert_eq!(there(&desks, 3), [false, false, false, true]);
        for (mv, pill) in [
            (StageMove::DockToBar(1), true),
            (StageMove::Close(1), false),
            (StageMove::MoveToDesk { tab: 1, desk: 1 }, false),
            (StageMove::SwitchDesk(1), false),
        ] {
            let mut desks = desks.clone();
            desks.apply(mv).unwrap();
            assert_eq!(there(&desks, 1), [false, false, false, pill]);
            for overlay in [
                Overlay::Menu,
                Overlay::Shortcuts,
                Overlay::Composer,
                Overlay::Quit,
            ] {
                assert!(overlay.is_there(&desks));
            }
        }
    }

    #[test]
    fn only_what_lies_over_the_stage_covers_it() {
        let nothing = StageDrag::Idle;
        assert_eq!(covers(None, &nothing), 0);
        for overlay in overlays() {
            assert_eq!(covers(Some(&overlay), &nothing), 1);
        }
        // 1 beside 2.
        let mut desks = Desks::new();
        desks.apply(StageMove::Open { beside: None }).unwrap();
        let ground = Ground {
            window: TileRect::new(0.0, 0.0, 1000.0, 640.0),
            bar: TileRect::new(0.0, 600.0, 1000.0, 40.0),
            stage: TileRect::new(0.0, 0.0, 1000.0, 600.0),
            desks: &desks,
        };
        let gutter = Grab::Gutter {
            gutter: desks.layout(ground.stage, false).gutters.remove(0),
            squares: desks.current().squares(),
        };
        let pill = |docked| Grab::Pill { tab: 1, docked };
        for (grab, over) in [
            (pill(true), 1),
            (pill(false), 1),
            (Grab::Square(1), 1),
            (Grab::Bar, 1),
            // The pointer was pressed on what the window draws, and stays the window's.
            (gutter, 0),
        ] {
            let mut drag = StageDrag::default();
            drag.press(Press {
                grab,
                at: (500.0, 50.0),
                clicks: 1,
                secondary: false,
            });
            assert_eq!(covers(None, &drag), 0, "only pressed");
            drag.moved((600.0, 50.0), &ground);
            assert!(drag.is_moving());
            assert_eq!(covers(None, &drag), over, "{drag:?}");
            assert_eq!(covers(Some(&Overlay::Menu), &drag), 1 + over);
        }
    }
}
