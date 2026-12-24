//! Which tooltip of an interactive page shows (`docs/VIEW.md`, section 18): that of the node the
//! pointer has rested on for [`REST`], or else that of the node with the keyboard focus.
//!
//! What a tooltip says is the page's ([`rweb_view::overlay::tooltip`]); whether it shows is the
//! browser's alone, and the page never hears of it. [`Tips`] is told what the pointer and the focus
//! did and says which node's is to show at a given time. It knows no window and no clock.

use std::time::{Duration, Instant};

use rweb_view::NodeId;

/// How long the pointer rests on a node before its tooltip shows.
pub const REST: Duration = Duration::from_millis(500);

/// What decides which tooltip of a page shows: at most one does.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Tips {
    /// The node with a tooltip the pointer is on, and since when.
    pointer: Option<(NodeId, Instant)>,
    /// The node with the keyboard focus, while the browser shows which one has it.
    focus: Option<NodeId>,
    /// The user pressed something: none shows until the pointer or the focus goes to another node.
    sent_away: bool,
}

impl Tips {
    /// The pointer is on `node`, which has a tooltip, or not on it (any more). Whether that is news.
    pub fn pointer(&mut self, node: NodeId, on_it: bool, now: Instant) -> bool {
        let was_on_it = self.pointer.is_some_and(|(on, _)| on == node);
        if was_on_it == on_it {
            return false;
        }
        self.pointer = on_it.then_some((node, now));
        self.sent_away &= !on_it;
        true
    }

    /// The page changed: a node that is not `there` any more has no pointer on it, also when it
    /// comes back with the pointer where it was.
    pub fn keep(&mut self, there: impl Fn(NodeId) -> bool) {
        self.pointer = self.pointer.filter(|(node, _)| there(*node));
    }

    /// The keyboard focus is on `node` and shows, or on none.
    pub fn focus(&mut self, node: Option<NodeId>) {
        if self.focus != node {
            self.focus = node;
            self.sent_away &= node.is_none();
        }
    }

    /// The browser gave the keyboard focus back to `node`, where the user had left it: its tooltip
    /// does not show for that.
    pub fn focus_returned(&mut self, node: NodeId) {
        self.focus = Some(node);
        self.sent_away = true;
    }

    /// The user pressed a key or a button of the pointer. Whether one showed or was about to.
    pub fn send_away(&mut self) -> bool {
        let any = self.pointer.is_some() || self.focus.is_some();
        !std::mem::replace(&mut self.sent_away, any) && any
    }

    /// The node whose tooltip shows at `now`.
    pub fn shown(&self, now: Instant) -> Option<NodeId> {
        if self.sent_away {
            return None;
        }
        let rested = |(node, since): (NodeId, Instant)| {
            (now.saturating_duration_since(since) >= REST).then_some(node)
        };
        self.pointer.and_then(rested).or(self.focus)
    }

    /// How long after `now` another shows, if the pointer stays where it is.
    pub fn due(&self, now: Instant) -> Option<Duration> {
        let (_, since) = self.pointer.filter(|_| !self.sent_away)?;
        let left = REST.checked_sub(now.saturating_duration_since(since))?;
        (!left.is_zero()).then_some(left)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn node(n: u32) -> NodeId {
        NodeId::new(n).unwrap()
    }

    #[test]
    fn it_shows_once_the_pointer_rested_and_goes_with_it() {
        let start = Instant::now();
        let mut tips = Tips::default();
        assert!(tips.pointer(node(1), true, start));
        assert!(!tips.pointer(node(1), true, start + REST / 2));
        assert_eq!(tips.shown(start + REST / 2), None);
        assert_eq!(tips.due(start + REST / 2), Some(REST / 2));
        assert_eq!(tips.shown(start + REST), Some(node(1)));
        assert_eq!(tips.due(start + REST), None);
        // A node it was not on tells nothing; the next begins again.
        assert!(!tips.pointer(node(2), false, start + REST));
        assert!(tips.pointer(node(2), true, start + REST));
        assert!(!tips.pointer(node(1), false, start + REST));
        assert_eq!(tips.shown(start + REST), None);
        assert_eq!(tips.shown(start + REST * 2), Some(node(2)));
        assert!(tips.pointer(node(2), false, start + REST * 2));
        assert_eq!(tips.shown(start + REST * 3), None);
    }

    #[test]
    fn it_goes_with_its_node_and_does_not_come_back_with_it() {
        let start = Instant::now();
        let mut tips = Tips::default();
        tips.pointer(node(1), true, start);
        tips.keep(|id| id == node(1));
        assert_eq!(tips.shown(start + REST), Some(node(1)));
        tips.keep(|id| id == node(2));
        assert_eq!(tips.shown(start + REST), None);
        assert_eq!(tips.due(start), None);
        // The pointer moves on it: it comes onto it again.
        assert!(tips.pointer(node(1), true, start + REST));
        assert_eq!(tips.shown(start + REST), None);
        assert_eq!(tips.shown(start + REST * 2), Some(node(1)));
    }

    #[test]
    fn it_shows_at_once_where_the_focus_is_unless_the_pointer_rests() {
        let start = Instant::now();
        let mut tips = Tips::default();
        tips.focus(Some(node(1)));
        assert_eq!(tips.shown(start), Some(node(1)));
        tips.pointer(node(2), true, start);
        assert_eq!(tips.shown(start), Some(node(1)));
        assert_eq!(tips.shown(start + REST), Some(node(2)));
        tips.pointer(node(2), false, start + REST);
        assert_eq!(tips.shown(start + REST), Some(node(1)));
        tips.focus(None);
        assert_eq!(tips.shown(start + REST), None);
    }

    #[test]
    fn none_shows_for_a_focus_the_browser_gave_back() {
        let start = Instant::now();
        let mut tips = Tips::default();
        tips.focus(Some(node(1)));
        tips.focus(None);
        tips.focus_returned(node(1));
        tips.focus(Some(node(1)));
        assert_eq!(tips.shown(start), None);
        // The user goes on, and back.
        tips.focus(Some(node(2)));
        assert_eq!(tips.shown(start), Some(node(2)));
        tips.focus(Some(node(1)));
        assert_eq!(tips.shown(start), Some(node(1)));
    }

    #[test]
    fn a_press_sends_it_away_until_the_user_is_somewhere_else() {
        let start = Instant::now();
        let mut tips = Tips::default();
        assert!(!tips.send_away(), "there is none");
        tips.pointer(node(1), true, start);
        assert!(tips.send_away());
        assert!(!tips.send_away());
        assert_eq!(tips.due(start), None);
        assert_eq!(tips.shown(start + REST), None);
        // Leaving brings none back; coming again does.
        tips.focus(Some(node(3)));
        tips.send_away();
        tips.pointer(node(1), false, start + REST);
        assert_eq!(tips.shown(start + REST), None);
        tips.focus(None);
        tips.focus(Some(node(3)));
        assert_eq!(tips.shown(start + REST), Some(node(3)));
        tips.send_away();
        tips.pointer(node(1), true, start + REST);
        assert_eq!(tips.due(start + REST), Some(REST));
    }
}
