//! The desks and tabs from one run of the browser to the next ([`crate::session_file`]): a window that is
//! given the file begins with what is left there, and from then on the file says what is open in it.
//!
//! No command says that it changed something of this: whatever did, the next frame shows it. A page that is
//! scrolled for long is another place in each frame, so the file is written a while after the first change
//! it does not have, whatever changes meanwhile. What changed with no frame after it is found when the
//! browser quits.
//!
//! Of the tabs that were left those on screen load at once, and each of the others when a move of the stage
//! brings it there ([`BrowserWindow::apply_stage`]). A window that was given no file keeps nothing.

use gpui_kit::{App, Context, Task, Window};

use super::BrowserWindow;
use crate::desks::Described;
use crate::quitting::Keeps;
use crate::session::kept;
use crate::session_file::SessionFile;
use crate::tabs::Holds;
use crate::window_file::{WRITE_AFTER, complain};

/// What a window has whose tabs are there again at the next start.
pub(super) struct Session {
    file: SessionFile,
    /// What was open when that was looked at last.
    seen: Described<Holds>,
    /// The wait for the next write, once something changed.
    wait: Option<Task<()>>,
}

impl BrowserWindow {
    /// Begins with the desks and tabs that were `left` in `file`, if some were, and keeps in it what is open
    /// from then on. What else the window has is given to it before: how large it is and where its bar is
    /// say what shows, the web profile opens the pages, and a conversation is with one of its services.
    pub fn with_session(
        mut self,
        file: SessionFile,
        left: Option<Described<Holds>>,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Self {
        // A narrow window shows one of its squares, and loads no other.
        self.fit(window, cx);
        if let Some(left) = left {
            self.begin_with(left, cx);
        }
        let (view, last) = (cx.weak_entity(), file.clone());
        let app: &App = cx;
        let quits = app.on_app_quit(move |cx| {
            // A window that is closed already looked at itself before.
            let _ = view.update(cx, |w, cx| w.keep_session(cx));
            complain(last.write_last());
            std::future::ready(())
        });
        // It goes with the program and not with the window, which may close first.
        quits.detach();
        self.session = Some(Session {
            file,
            seen: self.what_is_open(cx),
            wait: None,
        });
        self
    }

    /// What is worth keeping of the tabs, with the pages where they are scrolled to now.
    fn what_is_open(&self, cx: &App) -> Described<Holds> {
        self.tabs.described(&|tab| {
            let ui = self.ui.get(&tab)?;
            let (runtime_tab, page) = ui.shown?;
            // The tab may be in another one since that was drawn, whose pages have the same numbers.
            let is_there = self.tabs.tab(tab)?.loads_in() == Some(runtime_tab);
            // A scene is not scrolled.
            (is_there && ui.scene.is_none()).then(|| (page, ui.anchor(cx)))
        })
    }

    /// Looks at what is open now, and has the file say that, once it is written: whether it is something
    /// else than before.
    pub(super) fn keep_session(&mut self, cx: &App) -> bool {
        if self.session.is_none() {
            return false;
        }
        let now = self.what_is_open(cx);
        let Some(session) = self.session.as_mut().filter(|s| s.seen != now) else {
            return false;
        };
        session.file.keep(now.clone());
        session.seen = now;
        true
    }

    /// The same for each frame: what changed is written [`WRITE_AFTER`] the first change of it.
    pub(super) fn watch_session(&mut self, cx: &mut Context<Self>) {
        if !self.keep_session(cx) {
            return;
        }
        let Some(session) = self.session.as_mut().filter(|s| s.wait.is_none()) else {
            return;
        };
        session.wait = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(WRITE_AFTER).await;
            let _ = this.update(cx, |w, cx| {
                // It may be something else again since the last frame.
                w.keep_session(cx);
                w.write_session(cx);
            });
        }));
    }

    /// Has the file written, away from the window's thread. What the window says of that may be another thing
    /// then.
    fn write_session(&mut self, cx: &mut Context<Self>) {
        let Some(session) = &mut self.session else {
            return;
        };
        session.wait = None;
        let (file, was_failing) = (session.file.clone(), session.file.is_failing());
        let written = cx.background_executor().spawn(async move {
            complain(file.write());
            file.is_failing()
        });
        cx.spawn(async move |this, cx| {
            if written.await != was_failing {
                let _ = this.update(cx, |_, cx| cx.notify());
            }
        })
        .detach();
    }

    /// What it keeps of the tabs there are, as every frame says that asks whether to quit.
    pub(super) fn keeps(&self) -> Keeps {
        match &self.session {
            None => Keeps::Nothing,
            Some(session) if session.file.is_failing() => Keeps::Failing,
            // The frame looked at what is open as it began.
            Some(session) => Keeps::Kept(kept(&session.seen)),
        }
    }
}
