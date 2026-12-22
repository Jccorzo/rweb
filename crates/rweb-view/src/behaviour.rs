//! What a page declares ahead of time and the browser carries out by itself (`docs/VIEW.md`,
//! section 16). None of it runs page code, and none of it sends the page anything by itself.
//!
//! **State styles**: how a node's look differs while the pointer is over it, while it has the
//! focus, while it is pressed and while it is disabled ([`State`]). A drawing asks
//! [`StateStyle::laid`] for what to lay over the node's own style, and an HTML writer turns the
//! same properties into CSS for the real pseudo-classes ([`crate::html::stylesheet`]).

use crate::tree::NodeKind;
use crate::value::{Color, Props};
use crate::vocab::{Element, State, Value};

/// What a node's look is in a state, where it differs: each style the page declared.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct StateStyle {
    /// The background color.
    pub background: Option<Color>,
    /// The color of text in the node and its descendants.
    pub text_color: Option<Color>,
    /// The border color.
    pub border_color: Option<Color>,
    /// How opaque the node and all in it are, 0 to 100 percent.
    pub opacity: Option<u32>,
}

impl StateStyle {
    /// What a node with properties `p` declares for `state`.
    pub fn of(p: &Props, state: State) -> Self {
        let color = |prop| match p.get(prop) {
            Some(Value::Color(c)) => Some(*c),
            _ => None,
        };
        Self {
            background: color(state.background()),
            text_color: color(state.text_color()),
            border_color: color(state.border_color()),
            opacity: match p.get(state.opacity()) {
                Some(Value::Count(n)) => Some(*n),
                _ => None,
            },
        }
    }

    /// Whether it changes nothing.
    pub fn is_empty(&self) -> bool {
        *self == Self::default()
    }

    /// This style with `over` laid over it: what `over` declares shows, and the rest stays.
    pub fn with(self, over: Self) -> Self {
        Self {
            background: over.background.or(self.background),
            text_color: over.text_color.or(self.text_color),
            border_color: over.border_color.or(self.border_color),
            opacity: over.opacity.or(self.opacity),
        }
    }

    /// What a node of `kind` with properties `p` lays over its own style while the states `on`
    /// says hold: each one's style over the one before ([`State::ALL`]'s order). A node the user
    /// cannot use ([`unusable`]) is in the disabled state and in no other, whatever `on` says.
    pub fn laid(kind: NodeKind, p: &Props, on: impl Fn(State) -> bool) -> Self {
        if unusable(kind, p) {
            return Self::of(p, State::Disabled);
        }
        State::ALL
            .into_iter()
            .filter(|s| *s != State::Disabled && on(*s))
            .fold(Self::default(), |laid, s| laid.with(Self::of(p, s)))
    }
}

/// Whether the user cannot use a node of `kind` with properties `p`: it is disabled, or a button
/// that is pending. What the disabled state of a node is, wherever it is asked.
pub fn unusable(kind: NodeKind, p: &Props) -> bool {
    p.disabled() == Some(true)
        || (kind == NodeKind::Known(Element::Button) && p.pending() == Some(true))
}

/// How many styles of states `p` declares ([`crate::Limits::max_state_styles`] counts them over
/// a whole tree).
pub(crate) fn state_styles(p: &Props) -> usize {
    p.iter()
        .filter(|(prop, _)| State::of(*prop).is_some())
        .count()
}
