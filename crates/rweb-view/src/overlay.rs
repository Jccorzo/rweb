//! What a page shows over itself: dialogs, popovers and menus (`docs/VIEW.md`, section 18).
//!
//! An overlay is what a disclosure toggles, so whether it is open is that disclosure's state, which
//! has one owner ([`crate::Controls`]). This module holds the rest: what an overlay is
//! ([`Overlay`], settled when a batch is applied and kept with the tree, [`Tree::overlay`]), which
//! key does what in the ones that are open ([`Controls::overlay_key`]), and where a popover goes
//! ([`place`]). Every reader uses these, so an overlay is the same in each. What a node's tooltip
//! says is here too ([`tooltip`]).
//!
//! An overlay is placed in the page's area, wherever it is in the tree: a row or a scroll container
//! it is declared in does not cut it off.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fmt;

use crate::behaviour::{has_box, within};
use crate::control::{Action, ControlKind, Controls};
use crate::op::NodeId;
use crate::tree::{NodeKind, Tree};
use crate::value::Props;
use crate::vocab::{Element, Side, SideAlign};

/// What kind of overlay a node is.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum OverlayKind {
    /// Shown in the middle of the page, the rest of which cannot be used meanwhile.
    Dialog,
    /// Shown beside its anchor.
    Popover,
    /// A popover whose content is items to choose from.
    Menu,
}

impl OverlayKind {
    /// The overlay a node of `kind` is, if it is one.
    pub fn of(kind: NodeKind) -> Option<Self> {
        match kind {
            NodeKind::Known(Element::Dialog) => Some(Self::Dialog),
            NodeKind::Known(Element::Popover) => Some(Self::Popover),
            NodeKind::Known(Element::Menu) => Some(Self::Menu),
            _ => None,
        }
    }
}

/// An overlay of a tree.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Overlay {
    /// What it is.
    pub kind: OverlayKind,
    /// The disclosure that opens and closes it.
    pub opener: NodeId,
    /// The node it is beside: the one its `anchor` names, or its opener. A dialog's is its opener,
    /// and says nothing about where it is.
    pub anchor: NodeId,
}

/// Why a node cannot be the overlay it is declared as.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum OverlayError {
    /// No disclosure toggles it: nothing could close it.
    Untoggled,
    /// No node has the key its `anchor` names.
    AnchorMissing,
    /// Several nodes have it.
    AnchorAmbiguous,
    /// The anchor is text, a run of text or an option, which has no box to be beside.
    AnchorNoBox,
    /// The anchor is the overlay itself, or in it.
    AnchorInside,
    /// It is a popover or menu in another dialog than the disclosure that toggles it (or one of
    /// the two is in none): while the dialog is open the other of them cannot be used.
    Apart,
    /// It is a menu, and holds this node, which is no item of one: a control the arrow keys move
    /// in, a list, another overlay, or a disclosure that opens neither a menu nor a dialog.
    Holds(NodeId),
    /// It is a menu opened from a menu that is opened from a menu itself.
    TooDeep,
}

impl fmt::Display for OverlayError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Untoggled => "no disclosure toggles it",
            Self::AnchorMissing => "no node has the key of its anchor",
            Self::AnchorAmbiguous => "several nodes have the key of its anchor",
            Self::AnchorNoBox => "its anchor has no box of its own",
            Self::AnchorInside => "its anchor is the node itself, or in it",
            Self::Apart => "it and the disclosure that toggles it are not in the same dialog",
            Self::Holds(id) => return write!(f, "it is a menu, and node {id} is no item of one"),
            Self::TooDeep => "it is a menu two menus down",
        })
    }
}

/// The nearest node around `node` of `tree` that `is` says, not counting itself.
fn around(tree: &Tree, node: NodeId, is: impl Fn(NodeKind) -> bool) -> Option<NodeId> {
    let mut cur = tree.get(node)?.parent();
    while let Some(id) = cur {
        let n = tree.get(id)?;
        if is(n.kind()) {
            return Some(id);
        }
        cur = n.parent();
    }
    None
}

/// The overlay node `node` of `tree` is in, the nearest, not counting itself.
pub(crate) fn overlay_around(tree: &Tree, node: NodeId) -> Option<NodeId> {
    around(tree, node, |k| OverlayKind::of(k).is_some())
}

/// The menu node `node` of `tree` is in, when no other overlay is nearer.
pub(crate) fn menu_around(tree: &Tree, node: NodeId) -> Option<NodeId> {
    overlay_around(tree, node).filter(|o| {
        tree.overlay(*o)
            .is_some_and(|o| o.kind == OverlayKind::Menu)
    })
}

/// What a node in a menu is to assistive technology.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ItemKind {
    /// It does something, or opens something.
    Plain,
    /// It is on or off: a checkbox or a switch.
    Checked,
}

/// The item of a menu that node `node` of `tree` is, if it is one: something to activate whose
/// nearest dialog, popover or menu is a menu. Also one that is disabled now.
pub fn item(tree: &Tree, node: NodeId) -> Option<ItemKind> {
    let n = tree.get(node)?;
    let kind = match n.kind() {
        NodeKind::Known(Element::Checkbox | Element::Switch) => ItemKind::Checked,
        NodeKind::Known(
            Element::Button | Element::Disclosure | Element::Link | Element::LinkBox,
        ) => ItemKind::Plain,
        NodeKind::Known(Element::Box) if n.props().clickable() == Some(true) => ItemKind::Plain,
        _ => return None,
    };
    menu_around(tree, node).map(|_| kind)
}

/// What the tooltip of a node of `kind` with properties `p` says, if it has one: something the user
/// presses that has a box to be beside, also while it is disabled. The one definition the drawing
/// and the HTML use.
///
/// A tooltip is no overlay: nothing opens it but the pointer that rests on its node or the keyboard
/// focus on it, nothing in it can be used, and whether it shows is its reader's alone.
pub fn tooltip(kind: NodeKind, p: &Props) -> Option<&str> {
    let pressed = match kind {
        NodeKind::Known(
            Element::Button
            | Element::Disclosure
            | Element::LinkBox
            | Element::Checkbox
            | Element::Switch,
        ) => true,
        NodeKind::Known(Element::Box) => p.clickable() == Some(true),
        _ => false,
    };
    p.tooltip().filter(|says| pressed && !says.is_empty())
}

/// The overlays `node` of `tree` is in, those the disclosures that open them are in, and so on:
/// what stays open when the user goes on in `node`.
pub(crate) fn chain(tree: &Tree, node: NodeId) -> BTreeSet<NodeId> {
    let mut out = BTreeSet::new();
    let mut from = vec![node];
    while let Some(node) = from.pop() {
        let mut cur = Some(node);
        while let Some(id) = cur {
            if let Some(o) = tree.overlay(id)
                && out.insert(id)
            {
                from.push(o.opener);
            }
            cur = tree.get(id).and_then(|n| n.parent());
        }
    }
    out
}

/// The overlays of `tree`, those of its nodes `declared` in document order, when its disclosures
/// toggle `toggles` and `keyed` holds the nodes of each key; or the first that cannot be one.
pub(crate) fn resolve(
    tree: &Tree,
    declared: &[(NodeId, OverlayKind)],
    toggles: &BTreeMap<NodeId, NodeId>,
    keyed: &HashMap<&str, Vec<NodeId>>,
) -> Result<BTreeMap<NodeId, Overlay>, (NodeId, OverlayError)> {
    let kinds: BTreeMap<NodeId, OverlayKind> = declared.iter().copied().collect();
    let openers: BTreeMap<NodeId, NodeId> = toggles.iter().map(|(d, t)| (*t, *d)).collect();
    let is_menu = |id: NodeId| kinds.get(&id) == Some(&OverlayKind::Menu);
    let menu_of = |id: NodeId| {
        around(tree, id, |k| OverlayKind::of(k).is_some()).filter(|around| is_menu(*around))
    };
    let dialog_of = |id: NodeId| {
        around(tree, id, |k| {
            OverlayKind::of(k) == Some(OverlayKind::Dialog)
        })
    };
    let mut out = BTreeMap::new();
    for &(id, kind) in declared {
        let refuse = |why| Err((id, why));
        let Some(&opener) = openers.get(&id) else {
            return refuse(OverlayError::Untoggled);
        };
        let mut anchor = opener;
        if kind != OverlayKind::Dialog {
            if let Some(key) = tree.get(id).and_then(|n| n.props().anchor()) {
                anchor = match keyed.get(key).map(Vec::as_slice) {
                    None => return refuse(OverlayError::AnchorMissing),
                    Some([one]) => *one,
                    Some(_) => return refuse(OverlayError::AnchorAmbiguous),
                };
                if within(tree, anchor, |n| n == id) {
                    return refuse(OverlayError::AnchorInside);
                }
                if !tree.get(anchor).is_some_and(|n| has_box(n.kind())) {
                    return refuse(OverlayError::AnchorNoBox);
                }
            }
            if dialog_of(id) != dialog_of(opener) {
                return refuse(OverlayError::Apart);
            }
        }
        if kind == OverlayKind::Menu {
            if menu_of(opener)
                .and_then(|above| openers.get(&above))
                .and_then(|above| menu_of(*above))
                .is_some()
            {
                return refuse(OverlayError::TooDeep);
            }
            let opens = |d: NodeId| {
                toggles
                    .get(&d)
                    .and_then(|t| kinds.get(t))
                    .is_some_and(|k| *k != OverlayKind::Popover)
            };
            if let Some(node) = no_item(tree, id, opens) {
                return refuse(OverlayError::Holds(node));
            }
        }
        out.insert(
            id,
            Overlay {
                kind,
                opener,
                anchor,
            },
        );
    }
    Ok(out)
}

/// The first node in menu `menu` that a menu cannot hold, `opens` telling which of its
/// disclosures open what one may. Iterative.
fn no_item(tree: &Tree, menu: NodeId, opens: impl Fn(NodeId) -> bool) -> Option<NodeId> {
    let children = |id: NodeId| {
        tree.get(id)
            .into_iter()
            .flat_map(|n| n.children().iter().rev().copied())
    };
    let mut stack: Vec<NodeId> = children(menu).collect();
    while let Some(id) = stack.pop() {
        let kind = tree.get(id)?.kind();
        let refused = match ControlKind::of(kind) {
            Some(ControlKind::Checkbox | ControlKind::Switch) => false,
            Some(ControlKind::Disclosure) => !opens(id),
            Some(_) => true,
            None => OverlayKind::of(kind).is_some() || kind == NodeKind::Known(Element::List),
        };
        if refused {
            return Some(id);
        }
        stack.extend(children(id));
    }
    None
}

/// A key pressed while an overlay is open.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OverlayKey<'a> {
    /// Escape.
    Escape,
    /// Tab, with shift or without.
    Tab,
    /// The up arrow.
    Up,
    /// The down arrow.
    Down,
    /// The left arrow.
    Left,
    /// The right arrow.
    Right,
    /// Home.
    Home,
    /// End.
    End,
    /// A key that types this character.
    Typed(&'a str),
}

impl<'a> OverlayKey<'a> {
    /// The key named `key`, as both the desktop browser and a web browser may name it (`up` and
    /// `ArrowUp`), or the one that types it; `None` for one that does nothing in an overlay.
    pub fn named(key: &'a str) -> Option<Self> {
        Some(match key {
            "escape" | "Escape" => Self::Escape,
            "tab" | "Tab" => Self::Tab,
            "up" | "ArrowUp" => Self::Up,
            "down" | "ArrowDown" => Self::Down,
            "left" | "ArrowLeft" => Self::Left,
            "right" | "ArrowRight" => Self::Right,
            "home" | "Home" => Self::Home,
            "end" | "End" => Self::End,
            _ => {
                let mut chars = key.chars();
                match (chars.next(), chars.next()) {
                    // Space activates an item.
                    (Some(c), None) if !c.is_whitespace() => Self::Typed(key),
                    _ => return None,
                }
            }
        })
    }
}

impl Controls {
    /// What `key` does in the overlays that are open on `tree`, for the reader to carry out
    /// ([`Controls::act`]); `None` when it does nothing there, and goes on to whatever it does in
    /// the page. The one definition of the keys of an overlay:
    ///
    /// - Escape closes the last one opened, unless it is a dialog that must be answered.
    /// - In a menu, down and up move to the item after and before, round the ends; Home and End to
    ///   the first and the last; a character to the next item that begins with it. Right opens the
    ///   menu an item opens, and left closes a menu opened from another. Tab closes them all.
    pub fn overlay_key(&self, tree: &Tree, key: OverlayKey<'_>) -> Option<Action> {
        if key == OverlayKey::Escape {
            return self
                .open_overlays()
                .last()
                .filter(|top| !self.must_answer(tree, *top))
                .map(Action::Dismiss);
        }
        let focus = self.focus().node()?;
        // The menu itself has the focus when none of its items can.
        let menu = match tree.overlay(focus) {
            Some(o) if o.kind == OverlayKind::Menu => focus,
            _ => menu_around(tree, focus)?,
        };
        let opener = tree.overlay(menu)?.opener;
        let above = menu_around(tree, opener);
        let items = self.items(tree, menu);
        let at = items.iter().position(|i| *i == focus);
        let to = match key {
            OverlayKey::Escape => None,
            OverlayKey::Tab => return Some(Action::Dismiss(above.unwrap_or(menu))),
            OverlayKey::Left => return above.map(|_| Action::Dismiss(menu)),
            OverlayKey::Right => {
                let closed = tree.toggled(focus).filter(|t| !self.is_open(*t));
                return closed
                    .and_then(|t| tree.overlay(t))
                    .filter(|o| o.kind == OverlayKind::Menu)
                    .map(|_| Action::Toggle(focus));
            }
            OverlayKey::Home => items.first(),
            OverlayKey::End => items.last(),
            OverlayKey::Down => at.and_then(|i| items.get(i + 1)).or(items.first()),
            OverlayKey::Up => at
                .and_then(|i| i.checked_sub(1))
                .and_then(|i| items.get(i))
                .or(items.last()),
            OverlayKey::Typed(c) => {
                let c = c.to_lowercase();
                let (before, after) = items.split_at(at.map_or(0, |i| i + 1));
                after
                    .iter()
                    .chain(before)
                    .find(|i| said(tree, **i).to_lowercase().starts_with(&c))
            }
        };
        to.filter(|to| **to != focus).map(|to| Action::Focus(*to))
    }

    /// The items of menu `menu` of `tree`, in order: what in it can take the focus.
    fn items(&self, tree: &Tree, menu: NodeId) -> Vec<NodeId> {
        self.focus_order(tree)
            .into_iter()
            .filter(|id| *id != menu && within(tree, *id, |n| n == menu))
            .collect()
    }

    /// Whether overlay `id` of `tree` is a dialog the user must answer.
    pub(crate) fn must_answer(&self, tree: &Tree, id: NodeId) -> bool {
        tree.get(id).is_some_and(|n| {
            OverlayKind::of(n.kind()) == Some(OverlayKind::Dialog)
                && n.props().must_answer() == Some(true)
        })
    }
}

/// What node `id` of `tree` is called: its label, or else the text in it. Iterative.
fn said(tree: &Tree, id: NodeId) -> String {
    let mut out = String::new();
    let mut stack = vec![id];
    while let Some(id) = stack.pop() {
        let Some(n) = tree.get(id) else { continue };
        if let Some(label) = n.props().label() {
            out.push_str(label);
            continue;
        }
        out.push_str(n.text().unwrap_or(""));
        stack.extend(n.children().iter().rev().copied());
    }
    out.trim_start().to_owned()
}

/// A rectangle in the page's area, in pixels from its top left corner.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Rect {
    /// Its left edge.
    pub x: f64,
    /// Its top edge.
    pub y: f64,
    /// Its width.
    pub width: f64,
    /// Its height.
    pub height: f64,
}

impl Rect {
    /// Whether any of it is in an area as large as `area`, at the origin: an anchor that is not has
    /// gone out of view, and what is beside it closes. A box without any size is where it is.
    pub fn shows_in(&self, area: (f64, f64)) -> bool {
        self.x <= area.0
            && self.y <= area.1
            && self.x + self.width >= 0.0
            && self.y + self.height >= 0.0
    }
}

/// Where a popover of `size` goes that is on `side` of `anchor`, `align` along it, in a page area of
/// `area` (width and height): its top left corner. It is on the opposite side when it does not fit
/// on `side` and there is more room there. Then it is moved into the area, so it is never outside,
/// but for what is larger than the area, whose top left corner shows.
pub fn place(
    anchor: Rect,
    size: (f64, f64),
    area: (f64, f64),
    side: Side,
    align: SideAlign,
) -> (f64, f64) {
    let across = matches!(side, Side::Left | Side::Right);
    // Along the axis it is beside the anchor on, and along the other.
    let (start, length, own, room) = if across {
        (anchor.x, anchor.width, size.0, area.0)
    } else {
        (anchor.y, anchor.height, size.1, area.1)
    };
    let (before, after) = (start, room - start - length);
    let wants_after = matches!(side, Side::Bottom | Side::Right);
    let (wanted, other) = if wants_after {
        (after, before)
    } else {
        (before, after)
    };
    let is_after = wants_after == (own <= wanted || other <= wanted);
    let beside = if is_after {
        start + length
    } else {
        start - own
    };
    let (edge, extent, size_along) = if across {
        (anchor.y, anchor.height, size.1)
    } else {
        (anchor.x, anchor.width, size.0)
    };
    let along = match align {
        SideAlign::Start => edge,
        SideAlign::Center => edge + (extent - size_along) / 2.0,
        SideAlign::End => edge + extent - size_along,
    };
    let (x, y) = if across {
        (beside, along)
    } else {
        (along, beside)
    };
    let inside = |at: f64, size: f64, room: f64| at.min(room - size).max(0.0);
    (inside(x, size.0, area.0), inside(y, size.1, area.1))
}
