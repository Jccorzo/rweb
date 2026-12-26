//! The icons of the sites in the pills of their tabs: asked for, held while the window is open, and
//! drawn.
//!
//! Which are asked for and when, which are held and how one is read is [`crate::site_icon`]'s to say. The
//! window asks with the runtime's fetcher, as it does for an image of a page
//! ([`rweb_runtime::transport::fetch_asset`]): no further than the origin, and at most [`MAX_BYTES`]. For a
//! page of the runtime's the cookies of the origin go with it, as with that page. For an HTML page none
//! do and none are kept: its web view has cookies of its own, and may be at a site that the runtime never
//! was at.
//!
//! An icon is what a site chose, so it stands in pills and nowhere else: never in a header, a prompt or
//! the badge, nor beside an address, where it would look like something the browser says. It can look like
//! a sign of the browser's, so on a pill those have another place ([`super::topbar`]).

use std::collections::HashMap;
use std::rc::Rc;
use std::sync::Arc;

use gpui_kit::prelude::*;
use gpui_kit::{
    AnyElement, App, BackgroundExecutor, Context, RenderImage, Rgba, Task, TestSupportExt as _,
    Window, div, img, px,
};
use rweb_protocol::cookie::SiteContext;
use rweb_runtime::transport::{Credentials, Fetcher, TransferStats, fetch_asset_with};

use super::topbar::BESIDE_ACTIVE;
use super::{BrowserWindow, TabUi};
use crate::address::Address;
use crate::site_icon::{MAX_BYTES, PATH, SiteIcon, SiteIcons, Tone, has_come, site_of};
use crate::tab::BrowserTab;
use crate::web::TabKey;

/// How large an icon is in a pill, and one that lies on a plate, in pixels.
const ICON_PX: f32 = 16.0;
const ON_PLATE_PX: f32 = ICON_PX - 2.0;

/// How round its corners are, in pixels.
const CORNER_PX: f32 = 3.0;

/// An icon as the window draws it.
struct Drawn {
    image: Arc<RenderImage>,
    tone: Tone,
}

impl Drawn {
    fn of(icon: SiteIcon) -> Self {
        let SiteIcon { mut pixels, tone } = icon;
        // The window has blue first.
        for pixel in pixels.pixels_mut() {
            pixel.0.swap(0, 2);
        }
        let image = Arc::new(RenderImage::new([image::Frame::new(pixels)]));
        Self { image, tone }
    }
}

/// The icons of a window.
#[derive(Default)]
pub(super) struct Icons {
    /// Whether it asks for any.
    on: bool,
    sites: SiteIcons<Drawn>,
    /// The requests under way, by origin. One ends when its answer is not waited for any more.
    asked: HashMap<String, Task<()>>,
}

impl BrowserWindow {
    /// With the icons of the sites in the pills of their tabs, which it asks the sites for. A smoke run
    /// asks for none all the same.
    pub fn with_site_icons(mut self) -> Self {
        self.site_icons.on = true;
        self
    }

    fn asks_for_icons(&self) -> bool {
        self.site_icons.on && self.smoke.is_none()
    }

    /// Asks for the icons that are due, and gives back what was drawn of those that had to go. Called for
    /// every frame, once the pages of it have started to load what they show.
    pub(super) fn sync_site_icons(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.asks_for_icons() {
            return;
        }
        let Icons { sites, asked, .. } = &mut self.site_icons;
        let tabs = &self.tabs;
        let shown = tabs.ids().filter_map(|id| Some((id, tabs.tab(id)?)));
        let shown = shown.filter_map(|(id, tab)| Some((id, site_of(tab)?)));
        let shown: Vec<(TabKey, &str)> = shown.collect();
        sites.show(&shown);
        for (id, origin) in shown {
            let Some(tab) = tabs.tab(id).filter(|_| !sites.has(id, origin)) else {
                continue;
            };
            let waits = self.ui.get(&id).is_some_and(|ui| loads_more(ui, cx));
            if waits || !has_come(tab) || !sites.came(id, origin) {
                continue;
            }
            let fetcher = tabs.runtime().fetcher().clone();
            // A page of the runtime's has the cookies of its origin, and its requests are in the developer
            // tools: this one beside them. Those of an HTML page are its web view's, as its cookies are.
            let (credentials, stats) = match tab.page_context() {
                Some(page) => {
                    let cookies = Credentials::Include(SiteContext::SameSite);
                    (cookies, page.stats.clone())
                }
                None => (Credentials::Omit, TransferStats::default()),
            };
            let origin = origin.to_owned();
            let from = origin.clone();
            let request = cx.spawn(async move |this, cx| {
                let background = cx.background_executor();
                let answer = load(fetcher, &from, credentials, &stats, background).await;
                let _ = this.update(cx, |w, cx| {
                    w.site_icons.sites.answered(&from, answer);
                    cx.notify();
                });
            });
            asked.insert(origin, request);
        }
        asked.retain(|origin, _| sites.is_asked(origin));
        for icon in sites.take_gone() {
            // Its texture goes with it; an icon never painted has none.
            let _ = window.drop_image(icon.image);
        }
    }

    /// Where tab `id` is in its history, and the address there.
    pub(super) fn place_of(&self, id: TabKey) -> Option<(usize, Address)> {
        let history = self.tabs.tab(id)?.history();
        Some((history.cursor()?, history.current()?.address.clone()))
    }

    /// The user had tab `id`, which was at `was_at`, go somewhere. When that is where it was, they have
    /// the page loaded again.
    pub(super) fn site_icon_after_navigation(
        &mut self,
        id: TabKey,
        was_at: Option<(usize, Address)>,
    ) {
        if let Some((_, address)) = &was_at
            && self.place_of(id) == was_at
        {
            self.site_icons.sites.reloaded(id, &address.origin);
        }
    }

    /// Whether the pill of `tab` has the room for the icon of a site: not where it shows none, nor in a
    /// window that asks for no icons.
    pub(super) fn has_room_for_icon(&self, tab: &BrowserTab) -> bool {
        self.asks_for_icons() && site_of(tab).is_some()
    }

    /// The room for the icon of the site tab `id` shows, which is on its pill before the icon is, and where
    /// there is none too: so a title does not move for it, and the pill is as wide as it was.
    pub(super) fn room_for_icon(&self, id: TabKey) -> impl IntoElement + use<> {
        let room = div().flex_none().size(px(ICON_PX));
        room.children(self.site_icon(id))
    }

    /// The icon of the site tab `id` shows, for its pill: a square of [`ICON_PX`] pixels, or `None` while
    /// there is none. It is a sign beside the title and says nothing itself. One that could not be told
    /// from the pill as it is now lies on a plate.
    pub(super) fn site_icon(&self, id: TabKey) -> Option<AnyElement> {
        let icon = self.drawn_icon(id)?;
        let (ground, plate) = self.under_pill(id);
        let ground = Tone::of([ground.r, ground.g, ground.b]);
        let plate = (!icon.tone.is_seen_on(ground)).then_some(plate);
        let side = px(if plate.is_some() {
            ON_PLATE_PX
        } else {
            ICON_PX
        });
        let element = div()
            .id("pill-icon")
            .test_support()
            .flex_none()
            .size(px(ICON_PX))
            .overflow_hidden()
            .rounded(px(CORNER_PX))
            .flex()
            .items_center()
            .justify_center()
            .when_some(plate, |d, plate| d.bg(plate))
            .child(
                img(icon.image.clone())
                    .id("pill-icon-picture")
                    .test_support()
                    .size(side)
                    .rounded(px(CORNER_PX)),
            );
        Some(element.into_any_element())
    }

    fn drawn_icon(&self, id: TabKey) -> Option<&Drawn> {
        self.site_icons.sites.icon(site_of(self.tabs.tab(id)?)?)
    }

    /// The picture that the pill of tab `id` has for its site.
    #[cfg(feature = "gpui-test")]
    pub fn site_icon_drawn(&self, id: TabKey) -> Option<Arc<RenderImage>> {
        self.drawn_icon(id).map(|icon| icon.image.clone())
    }

    /// What the pill of tab `id` has for its ground, and a colour that stands out from it: a pill whose
    /// tab is on screen is in the colours of the other look.
    fn under_pill(&self, id: TabKey) -> (Rgba, Rgba) {
        let here = self.colors();
        match self.tabs.desks().is_on_screen(id) {
            false => (here.chrome, self.look.inverted().colors().chrome),
            true if id == self.active_id() => (here.text, here.chrome),
            true => {
                let ground = here.chrome.blend(here.text.alpha(BESIDE_ACTIVE));
                (ground, here.chrome)
            }
        }
    }

    /// Why the site tab `id` shows has no icon, for the developer tools.
    pub(super) fn no_site_icon(&self, id: TabKey) -> Option<String> {
        let origin = site_of(self.tabs.tab(id)?)?;
        let why = self.site_icons.sites.why_none(origin)?;
        Some(format!("icon {PATH}: not shown: {why}"))
    }
}

/// Whether something the page of a tab shows is still on its way.
fn loads_more(ui: &TabUi, cx: &App) -> bool {
    let models = |(_, scene): &(_, gpui_kit::Entity<rweb_3d::gpui::Scene3dView>)| {
        scene.read(cx).fetches_in_flight() > 0
    };
    ui.images.are_coming() || ui.scene.as_ref().is_some_and(models)
}

/// Asks `origin` for its icon with `credentials`, and reads it away from the window's thread.
async fn load(
    fetcher: Rc<dyn Fetcher>,
    origin: &str,
    credentials: Credentials,
    stats: &TransferStats,
    background: &BackgroundExecutor,
) -> Result<Drawn, String> {
    let bytes = fetch_asset_with(credentials, &*fetcher, origin, PATH, MAX_BYTES, stats).await;
    let bytes = bytes.map_err(|e| e.to_string())?;
    let read = background.spawn(async move { SiteIcon::read(&bytes).map(Drawn::of) });
    read.await
}
