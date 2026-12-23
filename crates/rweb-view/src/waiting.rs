//! What waits for a page's next call: the one rule for which event takes the place of an older
//! one (`docs/VIEW.md`, section 14, "What waits to be sent"). A reader follows it for what it has
//! yet to send, and a page's own end for what came at once, whoever sent it.
//!
//! | What comes | What waits already | What becomes of it |
//! |---|---|---|
//! | a text input's value | an older value of the same input, and no submit carrying the input after it | takes its place, there: one report, the newest value, its edit count |
//! | the rows a list needs | the rows the same list needed before | takes their place, there: one question, for where the user is now |
//! | anything else | anything | goes last; never merged, never dropped |
//!
//! A value is state, so only the newest matters; the rest are things that happened. A value
//! typed after a submit that waits stays after it: a page that heard the newer value first
//! would take the submit's older one for the newest.

use std::collections::HashMap;

use crate::{Event, NodeId};

/// Where, among the events that wait, a newer one may take a place. The caller holds the events
/// and numbers their places.
#[derive(Debug, Default)]
pub struct Places {
    /// The newest value of each text input that no later submit carries: its place and count.
    values: HashMap<NodeId, (usize, u32)>,
    /// The rows each list needs.
    rows: HashMap<NodeId, usize>,
}

impl Places {
    /// The place of the older event that `event` takes, if one waits. The others go last.
    pub fn older(&self, event: &Event) -> Option<usize> {
        match event {
            Event::Value { node, edits, .. } => self
                .values
                .get(node)
                .filter(|(_, older)| older < edits)
                .map(|(place, _)| *place),
            Event::Viewport { node, .. } => self.rows.get(node).copied(),
            _ => None,
        }
    }

    /// `event` waits at `place` now. Told of each event in the order it came.
    pub fn waits(&mut self, event: &Event, place: usize) {
        match event {
            Event::Value { node, edits, .. } => {
                self.values.insert(*node, (place, *edits));
            }
            Event::Viewport { node, .. } => {
                self.rows.insert(*node, place);
            }
            Event::Submit { fields, .. } => {
                for f in fields {
                    self.values.remove(&f.node);
                }
            }
            Event::Click { .. } | Event::Change { .. } | Event::Unknown { .. } => {}
        }
    }
}

/// `events`, which came one after another, as they are after they waited together.
pub fn waited(events: impl IntoIterator<Item = Event>) -> Vec<Event> {
    let mut places = Places::default();
    let mut waiting = Vec::new();
    for event in events {
        let place = places.older(&event).unwrap_or(waiting.len());
        places.waits(&event, place);
        if place == waiting.len() {
            waiting.push(event);
        } else {
            waiting[place] = event;
        }
    }
    waiting
}
