//! The server's log, for a test that reads it: the lines of every test of its binary, each with its
//! level.

use std::sync::{Mutex, Once};

use tracing::field::Field;
use tracing::span::{Attributes, Id, Record};
use tracing::{Event, Level, Metadata};

/// The lines kept so far.
static LOG: Mutex<Vec<(Level, String)>> = Mutex::new(Vec::new());

struct Log;

impl tracing::Subscriber for Log {
    fn enabled(&self, _: &Metadata<'_>) -> bool {
        true
    }

    fn new_span(&self, _: &Attributes<'_>) -> Id {
        Id::from_u64(1)
    }

    fn record(&self, _: &Id, _: &Record<'_>) {}

    fn record_follows_from(&self, _: &Id, _: &Id) {}

    fn event(&self, event: &Event<'_>) {
        let mut line = String::new();
        event.record(&mut |field: &Field, value: &dyn std::fmt::Debug| {
            line.push_str(&format!("{field}={value:?} "));
        });
        LOG.lock().unwrap().push((*event.metadata().level(), line));
    }

    fn enter(&self, _: &Id) {}

    fn exit(&self, _: &Id) {}
}

/// Has the server's log kept from here on: the first test to ask sets it up, and any other waits
/// until it has.
pub fn keep() {
    static KEPT: Once = Once::new();
    KEPT.call_once(|| tracing::subscriber::set_global_default(Log).unwrap());
}

/// Whether a line of the server's log holds `text`.
pub fn logged(text: &str) -> bool {
    !lines(text).is_empty()
}

/// The lines of the server's log that hold `text`, as they came.
pub fn lines(text: &str) -> Vec<(Level, String)> {
    let log = LOG.lock().unwrap();
    log.iter()
        .filter(|(_, line)| line.contains(text))
        .cloned()
        .collect()
}
