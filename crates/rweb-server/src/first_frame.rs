//! What a page sends as soon as its loader has finished, rendered on the server
//! (`docs/SERVER.md`): an interactive page's first frame, or a document or scene page's data.
//!
//! When its loader has finished, an interactive page is rendered once, natively, through the
//! same adapter and the same view producer a guest uses ([`rweb::guest::first_frame_for_level`]):
//! from its route values (as the browser's page gets them) and its loader's props, with no task
//! run, no capability granted and no origin. The snapshot batch it gives goes into the page's
//! stream as a `FIRST_FRAME_ZSTD` frame, in the form the client reads (the level of the view
//! vocabulary its `Accept` names), and into its HTML as the page's body, in the form any reader
//! does.
//!
//! A document or scene page is rendered by its load itself ([`rweb::meta::Wants`]); its value
//! goes into a `DOCUMENT_ZSTD` or `SCENE_ZSTD` frame (`FirstFrames::data`) for a client that
//! draws such pages from data. A document goes as a view, in parts, to a client that reads one
//! ([`crate::content`]), and a scene in its written form (`docs/SCENE.md`), in a
//! `SCENE_DESC_ZSTD` frame, to a client that reads that (`FirstFrames::scene`). A scene that has
//! no such form goes as its value, which is no failure; why is a warning, once per route.
//!
//! A client that asked for plain frames ([`Payloads::Plain`]) gets the same bytes in the kinds
//! that are not compressed.
//!
//! A render that fails or panics sends no frame, and the page loads as it would without one.
//! Its failure is logged once per route, not once per request. Each frame's size, raw and
//! compressed, is logged at debug level against [`FIRST_FLIGHT_BUDGET`]; nothing is refused
//! for its size. `FirstFrames` is the one home of what the server knows about a route's
//! frames: the last outcome ([`crate::http::Server::first_frame`] reads it), whether its
//! failure was logged and whether it was said that its scene has no written form.

use std::collections::HashMap;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::Mutex;

use rweb::data::PageData;
use rweb::doc::Document;
use rweb::doc::content::Content;
use rweb::guest::RenderFn;
use rweb::scene::{Scene3dDesc, wire};
use rweb_protocol::frame::{Compressed, Frame, FrameKind, MAX_FRAME_BYTES};
use rweb_protocol::http::{DataKind, Payloads, asked_scene};

use crate::content::Parts;

/// The bytes a server can send before its first round trip ends (about ten TCP segments): a
/// frame stream whose first frame fits in them can be drawn before the client could have asked
/// for anything more. Reported against, never enforced.
pub const FIRST_FLIGHT_BUDGET: usize = 14 * 1024;

/// How a client takes a scene page's scene.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum SceneForm {
    /// As its value.
    Value,
    /// In its written form.
    Written,
}

impl SceneForm {
    /// What a request whose `Accept` value is `accept` said.
    pub(crate) fn asked(accept: Option<&str>) -> Self {
        match asked_scene(accept) {
            Some(version) if version >= wire::FORMAT_VERSION => Self::Written,
            _ => Self::Value,
        }
    }
}

/// A first frame's size, or a page's data's.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FrameSize {
    /// The frame's kind: `FirstFrame`, `Document`, `Scene`, `SceneDesc` or `Content` (the first
    /// part of a content page), or the plain kind in its place.
    pub kind: FrameKind,
    /// The snapshot batch's bytes, or those of the data in the form it went in.
    pub raw: usize,
    /// The frame's payload: compressed, except in a plain frame (what compresses that one is
    /// the whole answer's content coding, which is not counted here).
    pub compressed: usize,
}

impl FrameSize {
    /// Whether the compressed frame fits in [`FIRST_FLIGHT_BUDGET`].
    pub fn within_first_flight(&self) -> bool {
        self.compressed <= FIRST_FLIGHT_BUDGET
    }
}

/// What the latest render of a route's first frame (or data) came to.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FirstFrameOutcome {
    /// It was rendered and sent, this big.
    Sent(FrameSize),
    /// It could not be rendered (or panicked, or encoded): no frame was sent. Why.
    Failed(String),
}

/// What the server knows about one route's first frames.
#[derive(Debug, Default)]
struct RouteFrames {
    /// The latest render's outcome, once there is one.
    last: Option<FirstFrameOutcome>,
    /// Whether a failure of this route was logged (it is logged once).
    failure_logged: bool,
    /// Whether it was a warning that a scene of this route has no written form (it is one once).
    unwritten_logged: bool,
}

/// The server's record of first frames, per route pattern: see the module documentation.
#[derive(Debug, Default)]
pub(crate) struct FirstFrames {
    routes: Mutex<HashMap<String, RouteFrames>>,
}

impl FirstFrames {
    /// Renders the first frame of the page at `route` with `render`, from its route values
    /// `params` and its loader's `props`: the snapshot batch's bytes, for a client that reads the
    /// view vocabulary up to `level` (0 when it did not say). `None` when it cannot be rendered
    /// (recorded, and logged once per route).
    pub(crate) fn render(
        &self,
        route: &str,
        render: RenderFn,
        params: Vec<(String, String)>,
        props: Vec<u8>,
        level: u32,
    ) -> Option<Vec<u8>> {
        let rendered = catch_unwind(AssertUnwindSafe(|| {
            rweb::guest::first_frame_for_level(render, params, props, level)
        }));
        let result = match rendered {
            Ok(Ok(raw)) => Ok(raw),
            Ok(Err(e)) => Err(format!("its first render failed: {e}")),
            Err(_) => Err("its first render panicked".to_owned()),
        };
        result.map_err(|reason| self.failed(route, reason)).ok()
    }

    /// The frame of the first frame `raw` (from [`FirstFrames::render`]), as `payloads` says:
    /// compressed at `zstd_level`, or plain; its size is recorded. `None` when it cannot be sent
    /// (recorded, and logged once per route).
    pub(crate) fn first_frame(
        &self,
        route: &str,
        raw: Vec<u8>,
        payloads: Payloads,
        zstd_level: i32,
    ) -> Option<Frame> {
        let len = raw.len();
        let frame = match payloads {
            Payloads::Zstd => compress(&raw, zstd_level).map(Frame::FirstFrame),
            Payloads::Plain => bounded(&raw).map(|_| Frame::FirstFramePlain(raw)),
        };
        self.sent(route, len, frame)
    }

    /// The frame carrying `data`, the value a document or scene page rendered, as `payloads`
    /// says: compressed at `zstd_level`, or plain; its size is recorded. `None` when it cannot
    /// be sent (recorded, and logged once per route).
    pub(crate) fn data(
        &self,
        route: &str,
        data: &PageData,
        payloads: Payloads,
        zstd_level: i32,
    ) -> Option<Frame> {
        let raw = data.encode().map_err(|e| e.to_string());
        let len = raw.as_ref().map_or(0, Vec::len);
        let frame = raw.and_then(|raw| {
            Ok(match (payloads, data.kind()) {
                (Payloads::Zstd, DataKind::Document) => {
                    Frame::Document(compress(&raw, zstd_level)?)
                }
                (Payloads::Zstd, DataKind::Scene) => Frame::Scene(compress(&raw, zstd_level)?),
                (Payloads::Plain, kind) => {
                    bounded(&raw)?;
                    match kind {
                        DataKind::Document => Frame::DocumentPlain(raw),
                        DataKind::Scene => Frame::ScenePlain(raw),
                    }
                }
            })
        });
        self.sent(route, len, frame)
    }

    /// The first frame of document `doc` as a content page, as `payloads` says, and the parts
    /// after it; the frame's size is recorded. `None` when a reader would not take the document
    /// as a view: it goes as its value then ([`FirstFrames::data`]).
    pub(crate) fn content(
        &self,
        route: &str,
        doc: &Document,
        payloads: Payloads,
        zstd_level: i32,
    ) -> Option<(Frame, Parts)> {
        let first = Content::new(doc)
            .map_err(|e| e.to_string())
            .and_then(|content| Parts::first(content, payloads, zstd_level));
        match first {
            Ok((frame, raw, parts)) => Some((self.sent(route, raw, Ok(frame))?, parts)),
            Err(reason) => {
                tracing::debug!(
                    route,
                    reason,
                    "the document goes as its value, not as a view"
                );
                None
            }
        }
    }

    /// The frame carrying `scene` in its written form, as `payloads` says: compressed at
    /// `zstd_level`, or plain; its size is recorded. `None` when a reader would not take the scene
    /// in that form: it goes as its value then ([`FirstFrames::data`]). The page did not fail, and
    /// nothing of it is on record. Why is a warning, the first time for a route: it is all that
    /// tells the page's author.
    pub(crate) fn scene(
        &self,
        route: &str,
        scene: &Scene3dDesc,
        payloads: Payloads,
        zstd_level: i32,
    ) -> Option<Frame> {
        let written = wire::encode(scene)
            .map_err(|e| e.to_string())
            .and_then(|raw| {
                let len = raw.len();
                let frame = match payloads {
                    Payloads::Zstd => Frame::SceneDesc(compress(&raw, zstd_level)?),
                    Payloads::Plain => Frame::SceneDescPlain(raw),
                };
                Ok((frame, len))
            });
        match written {
            Ok((frame, raw)) => self.sent(route, raw, Ok(frame)),
            Err(reason) => {
                if self.first_unwritten(route) {
                    tracing::warn!(
                        route,
                        reason,
                        "the scene goes as its value, not in its written form (a warning once per \
                         route)"
                    );
                } else {
                    tracing::debug!(
                        route,
                        reason,
                        "the scene goes as its value, not in its written form"
                    );
                }
                None
            }
        }
    }

    /// Records that a document or scene page at `route` rendered no data: why (logged once
    /// per route).
    pub(crate) fn no_data(&self, route: &str, reason: String) {
        self.failed(route, reason);
    }

    /// Records the outcome of making a frame for `route` from `raw` bytes.
    fn sent(&self, route: &str, raw: usize, frame: Result<Frame, String>) -> Option<Frame> {
        match frame {
            Ok(frame) => {
                let size = FrameSize {
                    kind: frame.kind(),
                    raw,
                    compressed: match &frame {
                        Frame::FirstFrame(c)
                        | Frame::Document(c)
                        | Frame::Scene(c)
                        | Frame::SceneDesc(c)
                        | Frame::Content(c) => c.bytes.len(),
                        _ => raw,
                    },
                };
                tracing::debug!(
                    route,
                    kind = ?size.kind,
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
                self.failed(route, reason);
                None
            }
        }
    }

    /// Records a failure of `route`'s frame, logged if it is the route's first.
    fn failed(&self, route: &str, reason: String) {
        if self.record(route, FirstFrameOutcome::Failed(reason.clone())) {
            tracing::error!(
                route,
                error = %reason,
                "no first frame for this page (logged once per route; the page loads without one)"
            );
        }
    }

    /// Records `outcome` for `route`; `true` when it is a failure to log now (the route's
    /// first).
    fn record(&self, route: &str, outcome: FirstFrameOutcome) -> bool {
        let failed = matches!(outcome, FirstFrameOutcome::Failed(_));
        self.at(route, |r| {
            r.last = Some(outcome);
            let log = failed && !r.failure_logged;
            r.failure_logged |= failed;
            log
        })
    }

    /// Whether a scene of `route` that has no written form is the route's first.
    fn first_unwritten(&self, route: &str) -> bool {
        self.at(route, |r| !std::mem::replace(&mut r.unwritten_logged, true))
    }

    /// What `f` gives for what is known of `route`.
    fn at<T>(&self, route: &str, f: impl FnOnce(&mut RouteFrames) -> T) -> T {
        let mut routes = self.routes.lock().unwrap_or_else(|p| p.into_inner());
        match routes.get_mut(route) {
            Some(r) => f(r),
            None => f(routes.entry(route.to_owned()).or_default()),
        }
    }

    /// The latest outcome of `route`'s first frame, if one was rendered since the server
    /// started.
    pub(crate) fn outcome(&self, route: &str) -> Option<FirstFrameOutcome> {
        let routes = self.routes.lock().unwrap_or_else(|p| p.into_inner());
        routes.get(route).and_then(|r| r.last.clone())
    }
}

/// The length of `raw`, if a frame may hold so much.
pub(crate) fn bounded(raw: &[u8]) -> Result<u32, String> {
    u32::try_from(raw.len())
        .ok()
        .filter(|l| *l <= MAX_FRAME_BYTES)
        .ok_or_else(|| {
            format!(
                "its frame would be {} bytes, over the frame limit",
                raw.len()
            )
        })
}

/// `raw` as a frame payload.
pub(crate) fn compress(raw: &[u8], level: i32) -> Result<Compressed, String> {
    let uncompressed_len = bounded(raw)?;
    let bytes = zstd::bulk::compress(raw, level).map_err(|e| format!("zstd failed: {e}"))?;
    Ok(Compressed {
        uncompressed_len,
        bytes,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use rweb_protocol::http::{MEDIA_FRAME, accept_frames, accept_level};

    #[test]
    fn a_route_s_failure_is_logged_once_and_its_last_outcome_kept() {
        let frames = FirstFrames::default();
        assert_eq!(frames.outcome("/a"), None);
        let failed = || FirstFrameOutcome::Failed("boom".into());
        assert!(frames.record("/a", failed()));
        assert!(!frames.record("/a", failed()), "logged once");
        assert!(frames.record("/b", failed()), "another route logs its own");
        let size = FrameSize {
            kind: FrameKind::FirstFrame,
            raw: 100,
            compressed: 40,
        };
        assert!(!frames.record("/a", FirstFrameOutcome::Sent(size)));
        assert_eq!(frames.outcome("/a"), Some(FirstFrameOutcome::Sent(size)));
        assert!(!frames.record("/a", failed()), "still once per route");
        assert_eq!(frames.outcome("/a"), Some(failed()));
    }

    #[test]
    fn a_route_s_scene_without_a_written_form_is_a_warning_once_and_no_outcome() {
        let frames = FirstFrames::default();
        assert!(frames.first_unwritten("/a"));
        assert!(!frames.first_unwritten("/a"), "once");
        assert!(frames.first_unwritten("/b"), "another route has its own");
        assert_eq!(frames.outcome("/a"), None);
        // It is apart from what the frame then comes to, and from a failure.
        let failed = FirstFrameOutcome::Failed("boom".into());
        assert!(frames.record("/a", failed.clone()));
        assert!(!frames.first_unwritten("/a"));
        assert_eq!(frames.outcome("/a"), Some(failed));
    }

    #[test]
    fn only_a_client_that_reads_the_written_form_of_a_scene_takes_it() {
        for (accept, form) in [
            (None, SceneForm::Value),
            (Some(MEDIA_FRAME.to_owned()), SceneForm::Value),
            (Some(accept_level(6)), SceneForm::Value),
            (Some(accept_frames(6, 0)), SceneForm::Value),
            (Some(accept_frames(6, 1)), SceneForm::Written),
            (Some(accept_frames(0, 60)), SceneForm::Written),
            (Some("*/*;scene=1".to_owned()), SceneForm::Value),
        ] {
            assert_eq!(SceneForm::asked(accept.as_deref()), form, "{accept:?}");
        }
    }

    #[test]
    fn the_budget_is_the_compressed_size() {
        let size = |compressed| FrameSize {
            kind: FrameKind::Document,
            raw: 100_000,
            compressed,
        };
        assert!(size(FIRST_FLIGHT_BUDGET).within_first_flight());
        assert!(!size(FIRST_FLIGHT_BUDGET + 1).within_first_flight());
    }
}
