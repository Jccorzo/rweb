//! What the page shows over itself in an ordinary browser: its dialogs, popovers and menus that are
//! open (`docs/VIEW.md`, section 18).
//!
//! What is open, and what has the focus then, is the user's side of the controls to say
//! ([`rweb_view::Controls`]). [`Overlays::sync`] brings the DOM in line with it after every batch
//! and every action, from what it finds there and not from what it did before, so an element that
//! was built again, or that the browser closed by itself, is over the page again. How an element
//! comes to be over the page is the mount's ([`Stage`]): a dialog and a popover of the platform's,
//! where the browser has them.

use std::collections::BTreeMap;

use rweb_view::html;
use rweb_view::overlay::{ItemKind, OverlayKind, Rect, item, place};
use rweb_view::vocab::{Side, SideAlign};
use rweb_view::{Controls, Element, NodeId, Tree};

/// What is asked of the browser for it. Every place is in the window, in CSS pixels from its top
/// left corner.
pub trait Stage {
    /// Shows exactly the elements of `open` over the page, each over the one before it; all else is
    /// where it is in the page. While a dialog is, nothing but it and what it holds can be used.
    /// Returns whether anything changed: then the browser may have moved the focus.
    fn show_over(&mut self, open: &[(NodeId, OverlayKind)]) -> bool;

    /// Gives node `node`'s element `role`, its lead element if it has one; `None` takes it away.
    fn set_role(&mut self, node: NodeId, role: Option<&str>);

    /// Where node `node`'s element is.
    fn rect(&self, node: NodeId) -> Option<Rect>;

    /// How large the window is, without its scrollbars.
    fn window(&self) -> (f64, f64);

    /// Puts node `node`'s element, which is over the page, there.
    fn put(&mut self, node: NodeId, x: f64, y: f64);

    /// Gives the focus to node `node`'s element, or for `None` takes it from the page's; not when
    /// something that is not the page's has it.
    fn set_focus(&mut self, node: Option<NodeId>);
}

/// What the shell remembers of it.
#[derive(Debug, Default)]
pub struct Overlays {
    /// The roles given to the items of menus, with what each has by itself.
    items: BTreeMap<NodeId, ItemKind>,
    /// The moves of the focus the elements were last given ([`Controls::focus_moves`]).
    moves: u32,
}

impl Overlays {
    /// Brings `stage` in line with what is open on `tree`.
    pub fn sync(&mut self, tree: &Tree, controls: &Controls, stage: &mut dyn Stage) {
        self.name_menus(tree, stage);
        let open: Vec<(NodeId, OverlayKind)> = controls
            .open_overlays()
            .filter_map(|id| Some((id, tree.overlay(id)?.kind)))
            .collect();
        let changed = stage.show_over(&open);
        // Before one has the focus: the browser scrolls to what does.
        position(tree, controls, stage);
        let (was, focus) = (self.moves, controls.focus().node());
        self.moves = controls.focus_moves();
        if self.moves != was || (changed && focus.is_some()) {
            stage.set_focus(focus);
        }
    }

    /// Says of each menu that it is one and what each item of it is, and of what is none any more
    /// what it is by itself. No HTML a server writes does: without the shell it is no menu.
    fn name_menus(&mut self, tree: &Tree, stage: &mut dyn Stage) {
        let mut menus = false;
        for (menu, _) in (tree.overlays()).filter(|(_, o)| o.kind == OverlayKind::Menu) {
            menus = true;
            stage.set_role(menu, Some("menu"));
        }
        if !menus && self.items.is_empty() {
            return;
        }
        let now: BTreeMap<NodeId, ItemKind> = tree
            .walk()
            .filter_map(|(id, ..)| Some((id, item(tree, id)?)))
            .collect();
        for gone in self.items.keys().filter(|id| !now.contains_key(id)) {
            if let Some(shape) = html::shape(tree, *gone) {
                let attrs = shape.lead.as_ref().unwrap_or(&shape.attrs);
                let role = attrs.iter().find(|(name, _)| *name == "role");
                stage.set_role(*gone, role.map(|(_, role)| role.as_str()));
            }
        }
        // Each time: a batch may have written its element's role, or built it again.
        for (id, kind) in &now {
            let role = match kind {
                ItemKind::Plain => "menuitem",
                ItemKind::Checked => "menuitemcheckbox",
            };
            stage.set_role(*id, Some(role));
        }
        self.items = now;
    }
}

/// Puts each popover and menu that is open where it goes now, by what the browser laid out. Returns
/// those whose anchor nobody can see any more: they close.
pub fn position(tree: &Tree, controls: &Controls, stage: &mut dyn Stage) -> Vec<NodeId> {
    let mut lost = Vec::new();
    let window = stage.window();
    for id in controls.open_overlays() {
        let Some(overlay) = tree.overlay(id).filter(|o| o.kind != OverlayKind::Dialog) else {
            continue;
        };
        let (Some(anchor), Some(own)) = (stage.rect(overlay.anchor), stage.rect(id)) else {
            continue;
        };
        if !shows(tree, overlay.anchor, anchor, window, stage) {
            lost.push(id);
        }
        let props = tree.get(id).map(|n| n.props());
        let side = props.and_then(|p| p.side()).unwrap_or(Side::Bottom);
        let align = props
            .and_then(|p| p.side_align())
            .unwrap_or(SideAlign::Start);
        let (x, y) = place(anchor, (own.width, own.height), window, side, align);
        stage.put(id, x, y);
    }
    lost
}

/// Whether any of node `node`, which is at `at`, shows: in the window, and in each scroll container
/// it is in, up to the dialog, popover or menu that has it over the page.
fn shows(tree: &Tree, node: NodeId, at: Rect, window: (f64, f64), stage: &dyn Stage) -> bool {
    if !at.shows_in(window) {
        return false;
    }
    let mut up = tree.get(node).and_then(|n| n.parent());
    while let Some((id, n)) = up.and_then(|id| Some((id, tree.get(id)?))) {
        let over = OverlayKind::of(n.kind()).is_some();
        if (over || n.kind().drawn() == Some(Element::Scroll))
            && let Some(area) = stage.rect(id)
            && !(Rect {
                x: at.x - area.x,
                y: at.y - area.y,
                ..at
            })
            .shows_in((area.width, area.height))
        {
            return false;
        }
        if over {
            break;
        }
        up = n.parent();
    }
    true
}
