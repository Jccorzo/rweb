//! A smoke run: pages loaded one after another, each reported once a frame of it was drawn.

use std::time::{Duration, Instant};

use gpui_kit::Context;
use gpui_kit::prelude::*;

use super::BrowserWindow;
use crate::ahead::MayGo;
use crate::cli::{SmokeLine, SmokeLoads, SmokeNext, SmokeRun};
use crate::tab::LoadState;
use crate::urlbar::Typing;

/// Where a smoke run's lines go, one per URL in order (the binary prints each and exits after
/// the one whose `next` is [`SmokeNext::Exit`]).
pub type SmokeReport = Box<dyn FnMut(&SmokeLine)>;

/// A smoke run in progress: the run's own state ([`SmokeRun`]), how long each load may take,
/// and where its lines go.
pub(super) struct Smoke {
    run: SmokeRun,
    guard: Duration,
    report: SmokeReport,
}

impl BrowserWindow {
    // --- Smoke ----------------------------------------------------------------------------

    /// Loads `urls` one after another in the active tab and, once each load settles, draws a
    /// frame and hands its line to `report`; then loads the next. If a load does not settle
    /// within `guard`, its line is a failure saying how far it came, and the run ends there
    /// (as at any failure). The frame is drawn here rather than waiting for the display,
    /// which does not draw a window that is hidden or covered. Without a URL nothing happens.
    /// With `click`, each page's node of that key is clicked once the page is drawn, and its
    /// line waits for the frame drawn once the page has nothing left to do.
    pub fn smoke(
        &mut self,
        urls: Vec<String>,
        loads: SmokeLoads,
        click: Option<String>,
        guard: Duration,
        report: SmokeReport,
        cx: &mut Context<Self>,
    ) {
        let Some(run) = SmokeRun::new(urls, Instant::now()) else {
            return;
        };
        let run = run.with_loads(loads).with_click(click);
        self.smoke = Some(Smoke { run, guard, report });
        self.start_smoke_load(cx);
    }

    /// Starts the smoke run's current load, with its guard; what the pointer resting on a link
    /// to follow would have started is done first (its clock starts once that ended).
    fn start_smoke_load(&mut self, cx: &mut Context<Self>) {
        let Some(smoke) = &self.smoke else { return };
        if let Some((index, url)) = smoke.run.preparing() {
            let url = url.to_owned();
            let (tab, href) = (self.active_id(), url.as_str());
            match self.may_go(MayGo::Link { tab, href }, cx) {
                Some(ahead) => cx
                    .spawn(async move |this, cx| {
                        ahead.await;
                        let _ = this.update(cx, |w, cx| w.begin_smoke_link(index, cx));
                    })
                    .detach(),
                None => self.begin_smoke_link(index, cx),
            }
            return;
        }
        let Some((index, url)) = smoke.run.loading() else {
            return;
        };
        let (url, guard) = (url.to_owned(), smoke.guard);
        if index > 0 && smoke.run.loads() == SmokeLoads::Links {
            let id = self.active_id();
            self.follow_link(id, &url, cx);
        } else {
            self.submit(&url, cx);
        }
        if self.tabs.active().address().is_none() {
            let error = match self.tabs.active().typing() {
                Typing::Refused { error, .. } => error.clone(),
                other => format!("{other:?}"),
            };
            self.smoke_settled(index, Err(error), cx);
            return;
        }
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(guard).await;
            let _ = this.update(cx, |w, cx| {
                let stage = w.tabs.active().load_state().label();
                let reason = format!("no frame after {}s: {stage}", guard.as_secs());
                w.smoke_settled(index, Err(reason), cx);
            });
        })
        .detach();
        self.check_smoke(cx);
    }

    /// Load `index` of the smoke run ended: report its line, then load the next URL or stop.
    /// A late word about an earlier load does nothing ([`SmokeRun::settled`]).
    /// The smoke run's link `index` is prepared: its load starts now.
    fn begin_smoke_link(&mut self, index: usize, cx: &mut Context<Self>) {
        let Some(smoke) = &mut self.smoke else { return };
        if smoke.run.begin(index, Instant::now()) {
            self.start_smoke_load(cx);
        }
    }

    fn smoke_settled(
        &mut self,
        index: usize,
        result: Result<String, String>,
        cx: &mut Context<Self>,
    ) {
        let Some(smoke) = &mut self.smoke else { return };
        let Some(line) = smoke.run.settled(index, result, Instant::now()) else {
            self.smoke_click(index, cx);
            return;
        };
        (smoke.report)(&line);
        if let SmokeNext::Load { .. } = line.next {
            self.start_smoke_load(cx);
        }
        cx.notify();
    }

    /// Makes the smoke run's click on page `index`, if it was drawn just now.
    fn smoke_click(&mut self, index: usize, cx: &mut Context<Self>) {
        let Some(smoke) = &self.smoke else { return };
        let Some((_, key)) = smoke.run.clicking().filter(|(i, _)| *i == index) else {
            return;
        };
        let node = self.tabs.active().guest_page().and_then(|p| {
            p.tree()
                .walk()
                .find(|(_, n, _)| n.props().key() == Some(key))
                .map(|(id, _, _)| id)
        });
        match node {
            Some(node) => self.click_page(self.active_id(), node, cx),
            None => {
                let reason = format!("the page has no node keyed `{key}` to click");
                self.smoke_settled(index, Err(reason), cx);
            }
        }
    }

    /// Once the page the smoke run clicked has nothing left to do: draw a frame, then report.
    pub(super) fn check_smoke_click(&mut self, cx: &mut Context<Self>) {
        let Some((index, _)) = self.smoke.as_ref().and_then(|s| s.run.clicking()) else {
            return;
        };
        let result = match self.tabs.active().guest_page() {
            Some(p) => match p.state() {
                rweb_runtime::guest::GuestState::Idle if !p.has_work() => Ok(()),
                rweb_runtime::guest::GuestState::Stopped(why) => Err(why.to_string()),
                _ => return,
            },
            None => Err("the page went away".to_owned()),
        };
        match result {
            Ok(()) => self.draw_for_smoke(index, cx),
            Err(reason) => self.smoke_settled(index, Err(reason), cx),
        }
    }

    /// Once the smoke run's current load shows its page (the server's first frame, before the
    /// page is interactive, or the first part of a page that is still arriving): draw a frame and
    /// note when. Once it settles: draw a frame, then report.
    pub(super) fn check_smoke(&mut self, cx: &mut Context<Self>) {
        let Some(smoke) = &mut self.smoke else { return };
        let Some((index, _)) = smoke.run.loading() else {
            return;
        };
        let framed = matches!(
            self.tabs.active().frame_phase(),
            Some(crate::guest::FramePhase::Shown { .. } | crate::guest::FramePhase::Ahead { .. })
        ) || self.tabs.active().is_growing();
        if framed && !smoke.run.page_shown_at(index) {
            let handle = self.handle;
            cx.spawn(async move |this, cx| {
                let drawn = cx.update_window(handle, |_, window, cx| {
                    window.refresh();
                    window.draw(cx).clear(cx);
                });
                let _ = this.update(cx, |w, _| {
                    if let (Ok(()), Some(smoke)) = (drawn, &mut w.smoke) {
                        smoke.run.page_drawn(index, Instant::now());
                    }
                });
            })
            .detach();
        }
        let failure = match self.tabs.active().load_state() {
            LoadState::Loading { .. } | LoadState::Blank | LoadState::Conversation => return,
            LoadState::Ready { .. } => None,
            LoadState::Failed { error, .. } => Some(error.to_string()),
            LoadState::Crashed { reason, .. } => Some(reason),
            LoadState::Stopped { .. } => Some("the load was stopped".to_owned()),
            LoadState::Blocked { url, reason, .. } => Some(format!("{url}: {reason}")),
        };
        if let Some(reason) = failure {
            self.smoke_settled(index, Err(reason), cx);
            return;
        }
        if !smoke.run.begin_drawing(index) {
            return;
        }
        self.draw_for_smoke(index, cx);
    }

    /// Draws a frame of the smoke run's page `index`, then settles it.
    fn draw_for_smoke(&mut self, index: usize, cx: &mut Context<Self>) {
        let handle = self.handle;
        cx.spawn(async move |this, cx| {
            let drawn = cx.update_window(handle, |_, window, cx| {
                window.refresh();
                window.draw(cx).clear(cx);
            });
            let _ = this.update(cx, |w, cx| {
                let result = match drawn {
                    Err(e) => Err(format!("the frame was not drawn: {e}")),
                    Ok(()) => Ok(w.tabs.active().state_word().to_owned()),
                };
                w.smoke_settled(index, result, cx);
            });
        })
        .detach();
    }
}
