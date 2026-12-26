//! What of a square can go to another service, below what its badge says: a button for each
//! ([`Tabs::elsewhere`](crate::tabs::Tabs::elsewhere)), with where that is and what the service lacks.
//! Nothing goes before one is pressed.

use gpui_kit::prelude::*;
use gpui_kit::{Context, Role, SharedString, TestSupportExt as _, div, px};

use super::BrowserWindow;
use super::composer::{line, service_id};
use super::stops::Parts;
use super::theme::of_chrome;
use crate::providers::ProviderSpec;
use crate::tabs::{Elsewhere, Offer};
use crate::web::TabKey;

/// What stands in place of all of it for a square that is off limits.
const LOCKED: &str = "Locked: nothing new of it goes elsewhere";

impl BrowserWindow {
    /// Adds what of tab `id` can go elsewhere to `parts`.
    pub(super) fn add_elsewhere(&mut self, id: TabKey, parts: &mut Parts, cx: &mut Context<Self>) {
        let colors = self.colors();
        let rule = div().w_full().h(px(1.)).flex_none().bg(colors.line);
        parts.push(rule, &[]);
        let offers = match self.tabs.elsewhere(id, &self.services.registry) {
            Elsewhere::Offers(offers) => offers,
            Elsewhere::Locked => {
                parts.push(line("elsewhere-locked", LOCKED, colors.faint), &[]);
                return;
            }
        };
        for offer in offers {
            let service = offer.service();
            let way = self.services.registry.get(service);
            let says = offer.says(way.map_or("", ProviderSpec::way));
            let lacks = self.services.lacks(service);
            let label = match &lacks {
                None => says.clone(),
                Some(lacks) => format!("{says}, {lacks}"),
            };
            let kind = match offer {
                Offer::Search { .. } => "search",
                Offer::Same { .. } => "same",
                Offer::Beside(_) => "beside",
            };
            let stop: SharedString = service_id(kind, service);
            let button = div().id(stop.clone()).test_support().role(Role::Button);
            let button = of_chrome(button.aria_label(label), colors)
                .track_focus(&self.stops.focus(&stop, cx))
                .flex_none()
                .px(px(6.))
                .py(px(3.))
                .rounded(px(5.))
                .hover(move |s| s.bg(colors.line))
                .child(says)
                .children(lacks.map(|lacks| div().text_color(colors.error).child(lacks)))
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.uncover(|w| w.go_elsewhere(id, &offer, cx));
                }));
            parts.push(button, &[stop]);
        }
    }

    /// The user took `offer` of tab `id`. When it is refused, which says so of a square that was locked
    /// meanwhile, the notice line of the square has why.
    fn go_elsewhere(&mut self, id: TabKey, offer: &Offer, cx: &mut Context<Self>) {
        let before = self.before();
        let went = self.tabs.go_elsewhere(id, offer, &self.services.registry);
        self.set_overlay(None, cx);
        let (launched, asks) = match went {
            Ok((launched, asks)) => {
                // What opened has the keyboard, and not what had it before.
                self.focus_is_placed();
                (Ok(launched), asks)
            }
            Err(why) => (Err(why), None),
        };
        match (self.opened(launched, before, cx), asks) {
            (Err(why), _) => {
                if let Some(tab) = self.tabs.tab_mut(id) {
                    tab.set_notice(why);
                }
            }
            (Ok(tabs), Some(prompt)) => {
                // One conversation, for one service.
                if let Some(tab) = tabs.first() {
                    self.ask(*tab, prompt, cx);
                }
            }
            (Ok(_), None) => {}
        }
    }
}
