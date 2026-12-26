//! What the window keeps from one run to the next ([`crate::window_file`]): it opens as the file says,
//! looks at itself with every frame, and has the file written once nothing changed for a while, and
//! when the browser quits.
//!
//! No command says that it changed something of this: whatever did, the next frame shows it. A window
//! that was given no file keeps nothing.

use std::rc::Rc;

use gpui_kit::{
    App, Bounds, Context, Pixels, PlatformDisplay, Size, Task, Window, WindowBounds, WindowOptions,
    px, size,
};

use super::BrowserWindow;
use super::theme::Look;
use crate::desks::StageMove;
use crate::window_file::{
    KeptWindow, LEAST_PX, Standing, WRITE_AFTER, WindowFile, WindowNow, WindowWatch, complain,
};

/// What a window has that keeps something.
pub(super) struct Keeping {
    file: WindowFile,
    watch: WindowWatch,
    /// The wait for nothing to change any more, once something did.
    wait: Option<Task<()>>,
}

fn pixels((width, height): (u32, u32)) -> Size<Pixels> {
    size(px(width as f32), px(height as f32))
}

/// Whether a window can be maximized only once it is open. A window manager of X11 hears of windows as
/// they are put on the screen, and what it is asked for one before that is lost.
fn is_maximized_late(cx: &App) -> bool {
    cx.compositor_name() == "X11"
}

/// How a window opens that is as `kept` says: in the middle of the screen, and no larger than that. On
/// X11 [`BrowserWindow::with_file`] maximizes it.
pub fn window_options(kept: &KeptWindow, cx: &App) -> WindowOptions {
    // One platform knows its screens and not which is the first of them: the window may open on any.
    let room = |screen: &Rc<dyn PlatformDisplay>| screen.visible_bounds().size;
    let rooms = cx.primary_display().as_ref().map(room);
    let rooms = rooms.or_else(|| cx.displays().iter().map(room).reduce(|a, b| a.max(&b)));
    let room = rooms.filter(|room| room.width > px(0.) && room.height > px(0.));
    let wanted = pixels(kept.size);
    let bounds = Bounds::centered(None, room.map_or(wanted, |room| wanted.min(&room)), cx);
    WindowOptions {
        window_bounds: Some(match kept.maximized && !is_maximized_late(cx) {
            true => WindowBounds::Maximized(bounds),
            false => WindowBounds::Windowed(bounds),
        }),
        window_min_size: Some(pixels(LEAST_PX)),
        ..WindowOptions::default()
    }
}

impl BrowserWindow {
    /// Is as `file` says, from the first frame on, and keeps in it what the user changes of that. How
    /// large the window is, is the caller's to open it with ([`window_options`]).
    pub fn with_file(mut self, file: WindowFile, window: &Window, cx: &mut Context<Self>) -> Self {
        let kept = file.kept();
        self.look = match kept.light {
            true => Look::Light,
            false => Look::Dark,
        };
        // It is never refused.
        let _ = self.apply_stage(StageMove::SetDockEdge(kept.bar), cx);
        if kept.maximized && is_maximized_late(cx) {
            window.zoom_window();
        }
        let (view, own, last) = (cx.weak_entity(), window.window_handle(), file.clone());
        let app: &App = cx;
        let quits = app.on_app_quit(move |cx| {
            // A window that is closed already looked at itself before.
            let _ = own.update(cx, |_, window, cx| {
                view.update(cx, |w, cx| w.keep_window(window, cx))
            });
            complain(last.write_last());
            std::future::ready(())
        });
        // It goes with the program and not with the window, which may close first.
        quits.detach();
        self.keeping = Some(Keeping {
            file,
            watch: WindowWatch::new(kept),
            wait: None,
        });
        self
    }

    /// Looks at the window as it is now, and has the file say what is to be kept of it, once that is
    /// written: whether that is something else than before.
    pub(super) fn keep_window(&mut self, window: &Window, cx: &App) -> bool {
        let Some(keeping) = &mut self.keeping else {
            return false;
        };
        // What a window is opened with is the size of all it draws in, not that of its frame.
        let all = window.viewport_size();
        let whole = |px: Pixels| f32::from(px).round() as u32;
        let now = WindowNow {
            light: self.look == Look::Light,
            bar: self.tabs.desks().chosen_edge(),
            size: (whole(all.width), whole(all.height)),
            standing: if window.is_fullscreen() || window.is_simple_fullscreen() {
                Standing::FullScreen
            } else if window.is_maximized() {
                Standing::Maximized
            } else {
                Standing::Free
            },
        };
        let changed = keeping.watch.look(now, cx.background_executor().now());
        if changed {
            keeping.file.keep(keeping.watch.kept());
        }
        changed
    }

    /// The same for each frame: what changed is written once nothing did for [`WRITE_AFTER`].
    pub(super) fn watch_window(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.keep_window(window, cx) {
            return;
        }
        let wait = cx.spawn_in(window, async move |this, cx| {
            cx.background_executor().timer(WRITE_AFTER).await;
            let _ = this.update_in(cx, |w, window, cx| {
                // It may say only since the last frame that it is maximized.
                w.keep_window(window, cx);
                if let Some(keeping) = &w.keeping {
                    let file = keeping.file.clone();
                    let write = async move { complain(file.write()) };
                    cx.background_executor().spawn(write).detach();
                }
            });
        });
        if let Some(keeping) = &mut self.keeping {
            keeping.wait = Some(wait);
        }
    }
}
