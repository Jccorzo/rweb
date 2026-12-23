//! The timers a page runs (`docs/GUEST.md`, section 4): the one place that says which run, when
//! each is due, and what becomes of one when its time comes. It reads no clock: the time is given
//! to it ([`crate::guest::GuestHost::now`]).
//!
//! | A timer | Its time comes | The page is not shown |
//! |---|---|---|
//! | that runs once | one event, then its answer: it is done | it waits, and comes once the page is shown |
//! | that repeats | one event, and it is due again a period after it was due | it waits: one event once the page is shown, however many times passed, and it goes on from there |

use std::num::NonZeroU32;
use std::time::Duration;

use rweb_view::guest::timer::{MAX, MIN_MS};

/// One timer that runs.
#[derive(Clone, Copy, Debug)]
struct Timer {
    /// The request that started it.
    number: NonZeroU32,
    /// When it is due, by the embedder's clock.
    due: Duration,
    /// How long after that it is due again; `None` for one that runs once.
    every: Option<Duration>,
}

/// A timer whose time came.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Fired {
    pub(crate) number: NonZeroU32,
    /// Whether it is done: it ran once.
    pub(crate) done: bool,
}

/// The timers of one page.
#[derive(Debug, Default)]
pub(crate) struct Timers {
    running: Vec<Timer>,
    /// Whether the page is out of sight: nothing is due until it is shown.
    hidden: bool,
}

impl Timers {
    /// Starts the timer request `number` asks for, at `now`; why not, when it does not.
    pub(crate) fn start(
        &mut self,
        number: NonZeroU32,
        after_ms: u32,
        repeats: bool,
        now: Option<Duration>,
    ) -> Result<(), String> {
        let now = now.ok_or("there is no clock here")?;
        if self.running.len() >= MAX {
            return Err(format!("{MAX} timers run already, the most a page has"));
        }
        let time = Duration::from_millis(u64::from(after_ms.max(MIN_MS)));
        self.running.push(Timer {
            number,
            due: now.saturating_add(time),
            every: repeats.then_some(time),
        });
        Ok(())
    }

    /// Stops timer `number`. Returns whether it ran.
    pub(crate) fn stop(&mut self, number: NonZeroU32) -> bool {
        let before = self.running.len();
        self.running.retain(|t| t.number != number);
        self.running.len() < before
    }

    /// Stops them all: the page is gone.
    pub(crate) fn clear(&mut self) {
        self.running.clear();
    }

    /// The page is shown, or not.
    pub(crate) fn set_hidden(&mut self, hidden: bool) {
        self.hidden = hidden;
    }

    /// Takes those whose time came by `now`, the one due first first.
    pub(crate) fn due(&mut self, now: Duration) -> Vec<Fired> {
        if self.hidden {
            return Vec::new();
        }
        let mut fired: Vec<Timer> = Vec::new();
        self.running.retain_mut(|t| {
            if t.due > now {
                return true;
            }
            fired.push(*t);
            let Some(every) = t.every else {
                return false;
            };
            // What passed unseen is not made up for.
            let next = t.due.saturating_add(every);
            t.due = if next > now {
                next
            } else {
                now.saturating_add(every)
            };
            true
        });
        fired.sort_by_key(|t| t.due);
        fired
            .iter()
            .map(|t| Fired {
                number: t.number,
                done: t.every.is_none(),
            })
            .collect()
    }

    /// When the next is due, while the page is shown.
    pub(crate) fn next(&self) -> Option<Duration> {
        if self.hidden {
            return None;
        }
        self.running.iter().map(|t| t.due).min()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn n(number: u32) -> NonZeroU32 {
        NonZeroU32::new(number).unwrap()
    }

    fn ms(ms: u64) -> Duration {
        Duration::from_millis(ms)
    }

    /// The numbers of the timers due at `now`, a done one negative.
    fn due(timers: &mut Timers, now: u64) -> Vec<i64> {
        let sign = |f: Fired| i64::from(f.number.get()) * if f.done { -1 } else { 1 };
        timers.due(ms(now)).into_iter().map(sign).collect()
    }

    #[test]
    fn one_runs_once_or_every_time_its_period_passes() {
        let mut timers = Timers::default();
        timers.start(n(1), 500, false, Some(ms(1000))).unwrap();
        timers.start(n(2), 200, true, Some(ms(1000))).unwrap();
        assert_eq!(timers.next(), Some(ms(1200)));
        assert_eq!(due(&mut timers, 1199), []);
        assert_eq!(due(&mut timers, 1210), [2]);
        // Late by a little, it does not drift.
        assert_eq!(timers.next(), Some(ms(1400)));
        assert_eq!(due(&mut timers, 1410), [2]);
        // In the order they were due.
        assert_eq!(due(&mut timers, 1600), [-1, 2]);
        assert_eq!(due(&mut timers, 1800), [2]);
        assert!(timers.stop(n(2)));
        assert!(!timers.stop(n(2)), "it was");
        assert!(!timers.stop(n(1)), "it was done");
        assert_eq!(timers.next(), None);
    }

    #[test]
    fn a_page_out_of_sight_is_not_called_and_then_once_for_each() {
        let mut timers = Timers::default();
        timers.start(n(1), 500, false, Some(ms(0))).unwrap();
        timers.start(n(2), 200, true, Some(ms(0))).unwrap();
        timers.start(n(3), 9000, true, Some(ms(0))).unwrap();
        timers.set_hidden(true);
        assert_eq!((due(&mut timers, 5050), timers.next()), (vec![], None));
        timers.set_hidden(false);
        assert_eq!(timers.next(), Some(ms(200)), "overdue");
        assert_eq!(due(&mut timers, 5050), [2, -1]);
        // From there, not from where it was.
        assert_eq!(timers.next(), Some(ms(5250)));
    }

    #[test]
    fn a_page_has_so_many_and_none_shorter_than_the_bound() {
        let mut timers = Timers::default();
        assert!(timers.start(n(1), 500, false, None).is_err(), "no clock");
        for i in 1..=MAX as u32 {
            timers.start(n(i), 0, true, Some(ms(0))).unwrap();
        }
        assert_eq!(timers.next(), Some(ms(u64::from(MIN_MS))));
        let one_more = timers.start(n(99), 0, true, Some(ms(0)));
        assert!(one_more.is_err_and(|why| why.contains("16")));
        timers.stop(n(3));
        assert_eq!(timers.start(n(99), 0, true, Some(ms(0))), Ok(()));
        timers.clear();
        assert_eq!(timers.next(), None);
    }
}
