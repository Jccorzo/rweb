//! An interactive page's first frame, rendered on the server (`docs/SERVER.md`).
//!
//! When its loader has finished, an interactive page is rendered once, natively, through the
//! same adapter and the same view producer a guest uses ([`rweb::guest::first_frame`]): from
//! its route values (as the browser's page gets them) and its loader's props, with no task
//! run, no capability granted and no origin. The snapshot batch it gives goes into the page's
//! stream as a `FIRST_FRAME_ZSTD` frame.
//!
//! A render that fails or panics sends no frame, and the page loads as it would without one.
//! Its failure is logged once per route, not once per request. Each frame's size, raw and
//! compressed, is logged at debug level against [`FIRST_FLIGHT_BUDGET`]; nothing is refused
//! for its size. [`FirstFrames`] is the one home of what the server knows about a route's
//! frames: the last outcome ([`crate::http::Server::first_frame`] reads it) and whether its
//! failure was logged.

use std::collections::HashMap;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::Mutex;

use rweb::guest::RenderFn;
use rweb_protocol::frame::{Compressed, MAX_FRAME_BYTES};

/// The bytes a server can send before its first round trip ends (about ten TCP segments): a
/// frame stream whose first frame fits in them can be drawn before the client could have asked
/// for anything more. Reported against, never enforced.
pub const FIRST_FLIGHT_BUDGET: usize = 14 * 1024;

/// A first frame's size.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FrameSize {
    /// The snapshot batch's bytes.
    pub raw: usize,
    /// On the wire, compressed (the frame's payload).
    pub compressed: usize,
}

impl FrameSize {
    /// Whether the compressed frame fits in [`FIRST_FLIGHT_BUDGET`].
    pub fn within_first_flight(&self) -> bool {
        self.compressed <= FIRST_FLIGHT_BUDGET
    }
}

/// What the latest render of a route's first frame came to.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FirstFrameOutcome {
    /// It was rendered and sent, this big.
    Sent(FrameSize),
    /// It could not be rendered (or panicked): no frame was sent. Why.
    Failed(String),
}

/// What the server knows about one route's first frames.
#[derive(Debug)]
struct RouteFrames {
    /// The latest render's outcome.
    last: FirstFrameOutcome,
    /// Whether a failure of this route was logged (it is logged once).
    failure_logged: bool,
}

/// The server's record of first frames, per route pattern: see the module documentation.
#[derive(Debug, Default)]
pub(crate) struct FirstFrames {
    routes: Mutex<HashMap<String, RouteFrames>>,
}

impl FirstFrames {
    /// Renders the first frame of the page at `route` with `render`, from its route values
    /// `params` and its loader's `props`, compressed at `zstd_level`. `None` when it cannot be
    /// rendered or sent (recorded, and logged once per route).
    pub(crate) fn render(
        &self,
        route: &str,
        render: RenderFn,
        params: Vec<(String, String)>,
        props: Vec<u8>,
        zstd_level: i32,
    ) -> Option<Compressed> {
        let rendered = catch_unwind(AssertUnwindSafe(|| {
            rweb::guest::first_frame(render, params, props)
        }));
        let result = match rendered {
            Ok(Ok(raw)) => compress(&raw, zstd_level),
            Ok(Err(e)) => Err(format!("its first render failed: {e}")),
            Err(_) => Err("its first render panicked".to_owned()),
        };
        match result {
            Ok(frame) => {
                let size = FrameSize {
                    raw: frame.uncompressed_len as usize,
                    compressed: frame.bytes.len(),
                };
                tracing::debug!(
                    route,
                    raw = size.raw,
                    compressed = size.compressed,
                    budget = FIRST_FLIGHT_BUDGET,
                    within_budget = size.within_first_flight(),
                    "first frame"
                );
                self.record(route, FirstFrameOutcome::Sent(size));
                Some(frame)
            }
            Err(reason) => {
                if self.record(route, FirstFrameOutcome::Failed(reason.clone())) {
                    tracing::error!(
                        route,
                        error = %reason,
                        "no first frame for this page (logged once per route; the page loads without one)"
                    );
                }
                None
            }
        }
    }

    /// Records `outcome` for `route`; `true` when it is a failure to log now (the route's
    /// first).
    fn record(&self, route: &str, outcome: FirstFrameOutcome) -> bool {
        let mut routes = self.routes.lock().unwrap_or_else(|p| p.into_inner());
        let failed = matches!(outcome, FirstFrameOutcome::Failed(_));
        match routes.get_mut(route) {
            Some(r) => {
                r.last = outcome;
                let log = failed && !r.failure_logged;
                r.failure_logged |= failed;
                log
            }
            None => {
                routes.insert(
                    route.to_owned(),
                    RouteFrames {
                        last: outcome,
                        failure_logged: failed,
                    },
                );
                failed
            }
        }
    }

    /// The latest outcome of `route`'s first frame, if one was rendered since the server
    /// started.
    pub(crate) fn outcome(&self, route: &str) -> Option<FirstFrameOutcome> {
        let routes = self.routes.lock().unwrap_or_else(|p| p.into_inner());
        routes.get(route).map(|r| r.last.clone())
    }
}

/// `raw` as a frame payload.
fn compress(raw: &[u8], level: i32) -> Result<Compressed, String> {
    let uncompressed_len = u32::try_from(raw.len())
        .ok()
        .filter(|l| *l <= MAX_FRAME_BYTES)
        .ok_or_else(|| {
            format!(
                "its first frame is {} bytes, over the frame limit",
                raw.len()
            )
        })?;
    let bytes = zstd::bulk::compress(raw, level).map_err(|e| format!("zstd failed: {e}"))?;
    Ok(Compressed {
        uncompressed_len,
        bytes,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_route_s_failure_is_logged_once_and_its_last_outcome_kept() {
        let frames = FirstFrames::default();
        assert_eq!(frames.outcome("/a"), None);
        let failed = || FirstFrameOutcome::Failed("boom".into());
        assert!(frames.record("/a", failed()));
        assert!(!frames.record("/a", failed()), "logged once");
        assert!(frames.record("/b", failed()), "another route logs its own");
        let size = FrameSize {
            raw: 100,
            compressed: 40,
        };
        assert!(!frames.record("/a", FirstFrameOutcome::Sent(size)));
        assert_eq!(frames.outcome("/a"), Some(FirstFrameOutcome::Sent(size)));
        assert!(!frames.record("/a", failed()), "still once per route");
        assert_eq!(frames.outcome("/a"), Some(failed()));
    }

    #[test]
    fn the_budget_is_the_compressed_size() {
        let size = |compressed| FrameSize {
            raw: 100_000,
            compressed,
        };
        assert!(size(FIRST_FLIGHT_BUDGET).within_first_flight());
        assert!(!size(FIRST_FLIGHT_BUDGET + 1).within_first_flight());
    }
}
