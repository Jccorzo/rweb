//! The images of the page a tab shows: fetched, decoded and held, each once.
//!
//! An image comes from the page's own origin only ([`BrowserTab::image_path`]), through the
//! runtime's fetcher ([`rweb_runtime::transport::fetch_asset`], at most
//! `RuntimeLimits::max_image_bytes`), and is read by the decoder a model's textures are read by
//! ([`rweb_3d::loader::ImageHead`]: PNG or JPEG, its size bounded). What its pixels take is
//! charged to the origin's GPU budget before they are decoded, and given back when the page no
//! longer shows it. Nothing in an image runs.
//!
//! Every source has one state, moved only here:
//!
//! ```text
//!   (none) ──the page shows it──▶ Waiting ──a place is free──▶ Loading
//!   Loading ──its pixels are there──▶ Shown
//!   Loading ──refused, not answered, over a bound, not an image──▶ Failed
//!   any ──the page no longer shows it, or is left──▶ (none)
//! ```
//!
//! A load belongs to its entry: an entry that goes takes its load with it, so an answer never
//! arrives for a page that was left.

use std::collections::{HashMap, HashSet};
use std::rc::Rc;
use std::sync::Arc;

use gpui_kit::{Context, RenderImage, Task, Window};
use rweb_3d::loader::{GltfLimits, ImageHead};
use rweb_3d::quota::Reservation;
use rweb_runtime::TabContext;

use super::BrowserWindow;
use crate::tab::BrowserTab;

/// How many images of a page load at once.
const MAX_LOADING: usize = 6;

/// How many images of a page load at all: as many as an interactive page may have. A document
/// may name more; those after are left as they are, and devtools say how many.
pub(super) const MAX_IMAGES: usize = rweb_view::Limits::DEFAULT.max_images;

/// An image's pixels, with the memory charged for them.
struct Pixels {
    image: Arc<RenderImage>,
    _charged: Reservation,
}

enum State {
    Waiting,
    Loading(#[allow(dead_code)] Task<()>),
    Shown(Pixels),
    Failed(String),
}

/// What the page area draws for an image.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum Look {
    /// Its box, empty: its bytes are not here yet.
    Coming,
    /// Its pixels.
    Pixels(Arc<RenderImage>),
    /// The text that stands for it: it cannot be shown.
    Alt,
}

/// The images of the page a tab shows. See the module documentation.
#[derive(Default)]
pub(super) struct PageImages {
    images: HashMap<String, State>,
    /// How many more the page names than may load.
    over: usize,
    /// Pixels no page shows any more, still in the window's texture atlas.
    gone: Vec<Arc<RenderImage>>,
}

impl PageImages {
    /// Forgets every image: another page shows.
    pub(super) fn clear(&mut self) {
        self.keep(|_| false);
        self.over = 0;
    }

    fn keep(&mut self, wanted: impl Fn(&str) -> bool) {
        let gone = &mut self.gone;
        self.images.retain(|src, state| {
            let keep = wanted(src);
            if let State::Shown(p) = state
                && !keep
            {
                gone.push(p.image.clone());
            }
            keep
        });
    }

    /// Brings the images in line with `sources`, what the page of `tab` (browser tab `id`)
    /// shows now, in its order (the first [`MAX_IMAGES`] of them): forgets the others, and
    /// starts the first ones that wait, as many as may load at once. Called for every frame of
    /// the page. `over` is how many it names after those.
    pub(super) fn sync(
        &mut self,
        sources: &[&str],
        over: usize,
        id: u64,
        tab: &BrowserTab,
        window: &mut Window,
        cx: &mut Context<BrowserWindow>,
    ) {
        let wanted: HashSet<&str> = sources.iter().copied().collect();
        self.keep(|src| wanted.contains(src));
        self.over = over;
        for image in self.gone.drain(..) {
            // Its texture goes with it; an image never painted has none.
            let _ = window.drop_image(image);
        }
        let mut loading = self
            .images
            .values()
            .filter(|s| matches!(s, State::Loading(_)))
            .count();
        for src in sources {
            let state = self
                .images
                .entry((*src).to_owned())
                .or_insert(State::Waiting);
            if loading >= MAX_LOADING || !matches!(state, State::Waiting) {
                continue;
            }
            *state = match (tab.image_path(src), tab.page_context()) {
                (Ok(path), Some(ctx)) => {
                    loading += 1;
                    let src = (*src).to_owned();
                    State::Loading(cx.spawn(async move |this, cx| {
                        let result = load(&ctx, &path, cx.background_executor()).await;
                        let _ = this.update(cx, |w, cx| {
                            if let Some(ui) = w.ui.get_mut(&id) {
                                ui.images.arrived(&src, result);
                            }
                            cx.notify();
                        });
                    }))
                }
                (Err(why), _) => State::Failed(why),
                (_, None) => State::Failed("the page is gone".to_owned()),
            };
        }
    }

    fn arrived(&mut self, src: &str, result: Result<Pixels, String>) {
        if let Some(state @ State::Loading(_)) = self.images.get_mut(src) {
            *state = match result {
                Ok(p) => State::Shown(p),
                Err(why) => State::Failed(why),
            };
        }
    }

    /// What is drawn for the image at `src`.
    pub(super) fn look(&self, src: &str) -> Look {
        match self.images.get(src) {
            None | Some(State::Waiting | State::Loading(_)) => Look::Coming,
            Some(State::Shown(p)) => Look::Pixels(p.image.clone()),
            Some(State::Failed(_)) => Look::Alt,
        }
    }

    /// The pixels held, by source.
    pub(super) fn shown(&self) -> impl Iterator<Item = (&str, &Arc<RenderImage>)> {
        self.images.iter().filter_map(|(src, s)| match s {
            State::Shown(p) => Some((src.as_str(), &p.image)),
            _ => None,
        })
    }

    /// Whether one is on its way.
    pub(super) fn are_coming(&self) -> bool {
        let mut states = self.images.values();
        states.any(|state| matches!(state, State::Loading(_)))
    }

    /// A line for each image that cannot be shown, saying why, and one for those over
    /// [`MAX_IMAGES`] (for devtools).
    pub(super) fn failures(&self) -> Vec<String> {
        let mut lines: Vec<String> = self
            .images
            .iter()
            .filter_map(|(src, s)| match s {
                State::Failed(why) => Some(format!("image {src}: not shown: {why}")),
                _ => None,
            })
            .collect();
        lines.sort();
        if self.over > 0 {
            lines.push(format!(
                "images: the first {MAX_IMAGES} of the page load, {} more do not",
                self.over
            ));
        }
        lines
    }
}

/// Fetches and decodes the image at `path` on the page's origin. Its pixels are charged for
/// before they are decoded, away from the window's thread.
async fn load(
    ctx: &Rc<TabContext>,
    path: &str,
    background: &gpui_kit::BackgroundExecutor,
) -> Result<Pixels, String> {
    let shared = ctx.shared.clone();
    let bytes = rweb_runtime::transport::fetch_asset(
        &*shared.fetcher,
        &ctx.origin,
        path,
        shared.limits.max_image_bytes,
        &ctx.stats,
    )
    .await
    .map_err(|e| e.to_string())?;
    let head = ImageHead::read(&bytes, &GltfLimits::DEFAULT).map_err(|e| e.to_string())?;
    let charged = ctx.gpu.reserve(head.alloc()).map_err(|e| e.to_string())?;
    let image = background
        .spawn(async move { rweb_3d::gpui::decode_for_window(&head, &bytes) })
        .await
        .map_err(|e| e.to_string())?;
    Ok(Pixels {
        image,
        _charged: charged,
    })
}
