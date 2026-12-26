//! Which presses of the pointer are meant for what is under it.
//!
//! What the user presses is what they saw there. That is not so for a press that comes too soon after
//! something else took the place, and a button there can have a service asked. Two rules keep such a press
//! from doing anything:
//!
//! - Presses in quick succession at one place, as those of a double click, are for what the first one was on.
//!   Once that did its work, whatever comes to its place hears of none that follow ([`Presses`]).
//! - A button that has a service asked has to have been there for a moment, with what is said of it
//!   ([`Stood`]). Else a press on one that was there before, such as the one that stops an answer which ends
//!   by itself just then, would ask.

use std::time::{Duration, Instant};

/// How long something has to have been there before a press on it is meant for it: longer than anybody takes
/// from the moment they made up their mind, and shorter than it takes to read a word of it.
pub const MEANT_AFTER: Duration = Duration::from_millis(500);

/// The presses of the pointer's button that follow each other at one place.
#[derive(Clone, Copy, Debug, Default)]
pub struct Presses {
    /// The first of them did its work, and something else can be there by now.
    done: bool,
}

impl Presses {
    /// The button was pressed, for the `count`th time in a row, from 1. Returns whether what is under the
    /// pointer hears of it.
    pub fn press(&mut self, count: usize) -> bool {
        if count <= 1 {
            self.done = false;
        }
        !self.done
    }

    /// What was pressed did its work, and something else can be in its place.
    pub fn done(&mut self) {
        self.done = true;
    }
}

/// What is offered at some place, and since when.
#[derive(Clone, Debug)]
pub struct Stood<T>(Option<(T, Instant)>);

impl<T> Default for Stood<T> {
    /// Nothing is.
    fn default() -> Self {
        Self(None)
    }
}

impl<T: PartialEq> Stood<T> {
    /// It is `what` at `now`, or nothing: since then, unless it was that already.
    pub fn is_now(&mut self, what: Option<T>, now: Instant) {
        let was = self.0.as_ref().map(|(what, _)| what);
        if was != what.as_ref() {
            self.0 = what.map(|what| (what, now));
        }
    }

    /// Whether a press at `now` is meant for `what`: it is there, and has been for [`MEANT_AFTER`].
    pub fn is_meant(&self, what: &T, now: Instant) -> bool {
        let stands = self.0.as_ref().filter(|(is, _)| is == what);
        stands.is_some_and(|(_, since)| now.duration_since(*since) >= MEANT_AFTER)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_presses_that_follow_are_for_what_the_first_was_on() {
        let mut presses = Presses::default();
        // While nothing came of the first the others are heard: a word is selected by two, a line by three.
        assert_eq!([1, 2, 3].map(|n| presses.press(n)), [true; 3]);
        presses.press(1);
        presses.done();
        assert_eq!([2, 3].map(|n| presses.press(n)), [false; 2]);
        // The next one is its own.
        assert!(presses.press(1) && presses.press(2));
        // A key that did something keeps no press back.
        presses.done();
        assert!(presses.press(1));
    }

    #[test]
    fn a_press_is_meant_for_what_has_been_there_for_a_moment() {
        let start = Instant::now();
        let at = |ms| start + Duration::from_millis(ms);
        let mut stood = Stood::default();
        assert!(!stood.is_meant(&"ask", at(9000)));
        stood.is_now(Some("ask"), at(0));
        // Each frame says so again.
        stood.is_now(Some("ask"), at(300));
        let after = [0, 499, 500, 9000].map(|ms| stood.is_meant(&"ask", at(ms)));
        assert_eq!(after, [false, false, true, true]);
        // Something else takes its place, and it comes back.
        stood.is_now(Some("stop"), at(1000));
        assert!(!stood.is_meant(&"ask", at(1600)) && stood.is_meant(&"stop", at(1600)));
        stood.is_now(None, at(1700));
        stood.is_now(Some("ask"), at(1800));
        assert!(!stood.is_meant(&"ask", at(1900)) && stood.is_meant(&"ask", at(2300)));
    }
}
