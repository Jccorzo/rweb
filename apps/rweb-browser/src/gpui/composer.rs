//! The searches and AI services the user can ask from the window ([`Services`]), the overlay they ask
//! them in ([`Composer`]), and what opens for what they ask ([`BrowserWindow::launch`]).
//!
//! What the text in the composer means and who gets it is [`ComposerInput`]'s to say, and what opens
//! where is [`crate::tabs::Tabs`]'; the window shows the one before anything is sent, loads the results
//! and sends the questions.
//!
//! Nothing goes anywhere until the user presses Enter in it. What is typed is asked of nobody meanwhile,
//! no connection is made ahead for it, and it goes with the composer when that is closed.

use std::cell::OnceCell;
use std::collections::BTreeMap;
use std::rc::Rc;

use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::prelude::*;
use gpui_kit::{
    AnyElement, App, Context, Entity, EntityInputHandler as _, FocusHandle, FontWeight, Rgba,
    ScrollHandle, SharedString, Subscription, TestSupportExt as _, Window, div, px,
};
use rweb_runtime::transport::Fetcher;

use super::BrowserWindow;
use super::overlays::MARGIN_PX;
use super::stage::{Before, window_rect};
use super::theme::{Colors, Look, of_chrome, on_paper};
use super::topbar::ring;
use crate::address::Address;
use crate::ai::{self, AiPrompt};
use crate::flight::FlightDir;
use crate::layers::Overlay;
use crate::providers::{
    ComposerInput, ComposerRefused, LaunchRefused, LaunchTarget, ProviderId, ProviderLaunch,
    ProviderRegistry, ProviderSpec, Secret, SecretLookup,
};
use crate::tabs::{Launched, NotLaunched, Place};
use crate::web::TabKey;

/// How wide the composer is where there is room for it, in pixels.
const WIDE_PX: f32 = 640.0;

/// How much of the window is above it, and how much in pixels at most.
const ABOVE: f32 = 0.15;
const MOST_ABOVE_PX: f32 = 120.0;

/// How wide what it says beside a button is at least, in pixels.
const SAYS_PX: f32 = 220.0;

/// How much of an address's path it shows, in characters.
const PATH_CHARS: usize = 240;

/// Knows no key.
struct NoSecrets;

impl SecretLookup for NoSecrets {
    fn secret(&self, _: &str) -> Option<Secret> {
        None
    }
}

/// The services the user can ask, and what it takes to ask one. It holds no key, only where they are
/// looked up, and has no `Debug`, for that may know them.
pub(super) struct Services {
    registry: ProviderRegistry,
    secrets: Rc<dyn SecretLookup>,
    /// The network of the AI services, once one was asked.
    net: OnceCell<Rc<dyn Fetcher>>,
}

impl Default for Services {
    fn default() -> Self {
        Self::new(ProviderRegistry::default(), Rc::new(NoSecrets))
    }
}

impl Services {
    fn new(registry: ProviderRegistry, secrets: Rc<dyn SecretLookup>) -> Self {
        Self {
            registry,
            secrets,
            net: OnceCell::new(),
        }
    }

    /// Where keys are looked up.
    pub(super) fn secrets(&self) -> Rc<dyn SecretLookup> {
        self.secrets.clone()
    }

    /// The network of the AI services: a thread of its own, started for the first question and by
    /// nothing else. Why not, when it does not start.
    pub(super) fn net(&self) -> Result<Rc<dyn Fetcher>, String> {
        if let Some(net) = self.net.get() {
            return Ok(net.clone());
        }
        let net = ai::network().map_err(|e| format!("the network thread did not start: {e}"))?;
        Ok(self.net.get_or_init(|| Rc::new(net)).clone())
    }
}

/// What is in the composer. It is made for the composer that opens and goes with it, so the next one is
/// empty again, with the user's own search chosen and nothing else.
pub(super) struct Composer {
    field: Entity<InputState>,
    /// The services the user chose ([`ComposerInput::choose`]). Who gets the query is not always these
    /// ([`ComposerInput::chosen`]).
    selected: Vec<ProviderId>,
    /// What is asked opens on a desk of its own.
    on_fresh_desk: bool,
    /// Why nothing came of what the user did last, until they do something else.
    refused: Option<String>,
    /// What each service that was shown lacks ([`crate::providers::AiService::lacks`]). It is looked up
    /// once: a lookup hands out the key itself, and there is a frame for each letter typed.
    lacks: BTreeMap<ProviderId, Option<String>>,
    /// The services offered, each with what has the focus while its button does.
    offered: Vec<(ProviderId, FocusHandle)>,
    /// The same for the button of the fresh desk.
    fresh_desk: FocusHandle,
    /// How far what is below the field is scrolled, where there is little room for that.
    scroll: ScrollHandle,
    /// Which of the buttons there had the focus in the last frame.
    at: Option<usize>,
    _events: Subscription,
}

impl Composer {
    /// What is typed.
    fn text(&self, cx: &App) -> SharedString {
        self.field.read(cx).value()
    }

    /// What that means. All that the composer shows is made of this in each frame.
    fn typed(&self, cx: &App) -> Result<ComposerInput, ComposerRefused> {
        ComposerInput::parse(&self.text(cx), &self.selected)
    }

    /// Its text field.
    pub(super) fn field(&self) -> &Entity<InputState> {
        &self.field
    }

    /// Scrolls the button that the focus came to since the last frame into sight. Those of the services
    /// are the first of what is below the field, and that of the fresh desk is the one at `last`.
    fn follow_focus(&mut self, last: usize, window: &Window) {
        let mut services = self.offered.iter().map(|(_, focus)| focus);
        let service = services.position(|focus| focus.is_focused(window));
        let fresh_desk = self.fresh_desk.is_focused(window);
        let at = service.or(fresh_desk.then_some(last));
        if at != self.at {
            self.at = at;
            if let Some(at) = at {
                self.scroll.scroll_to_item(at);
            }
        }
    }
}

impl BrowserWindow {
    // --- The composer ----------------------------------------------------------------------------

    /// Shows the composer over an empty window, for a browser that was started without a URL.
    pub fn start(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
        self.open_composer(cx);
    }

    /// Opens the composer, empty: the one way it opens. Find and the comparison close, so that Escape
    /// closes the composer and nothing before it. One that is open stays as it is.
    pub fn open_composer(&mut self, cx: &mut Context<Self>) {
        if self.composer_open() {
            return;
        }
        self.close_find(cx);
        self.close_comparison(cx);
        self.set_overlay(Some(Overlay::Composer), cx);
    }

    /// Whether the composer is open.
    pub fn composer_open(&self) -> bool {
        self.overlay == Some(Overlay::Composer)
    }

    /// Closes the comparison of the answers on the stage, with the request of one that is being made.
    /// The window shows none yet.
    fn close_comparison(&mut self, _: &mut Context<Self>) {}

    /// Makes what is in the composer in the first frame that shows it. It goes as soon as the overlay
    /// does ([`BrowserWindow::set_overlay`]).
    pub(super) fn ensure_composer(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.composer_open() || self.composer.is_some() {
            return;
        }
        let hint = "Search, ask, or type an address";
        let field = cx.new(|cx| InputState::new(window, cx).placeholder(hint));
        let events = cx.subscribe_in(&field, window, Self::on_composer_event);
        let button = || cx.focus_handle().tab_index(1).tab_stop(true);
        let registry = &self.services.registry;
        self.composer = Some(Composer {
            field,
            selected: vec![registry.search()],
            on_fresh_desk: false,
            refused: None,
            lacks: BTreeMap::new(),
            offered: registry.specs().map(|s| (s.id(), button())).collect(),
            fresh_desk: button(),
            scroll: ScrollHandle::new(),
            at: None,
            _events: events,
        });
    }

    fn on_composer_event(
        &mut self,
        field: &Entity<InputState>,
        ev: &InputEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match ev {
            InputEvent::Change => {
                if let Some(composer) = &mut self.composer {
                    composer.refused = None;
                }
            }
            InputEvent::PressEnter { .. } => {
                let composing = field.update(cx, |s, cx| s.marked_text_range(window, cx).is_some());
                match composing {
                    // It says that what an input method composes is as it is to be.
                    true => self.end_composition(window, cx),
                    false => self.launch_typed(cx),
                }
            }
            // It would go on composing once the focus is back, and what is typed then would take the
            // place of what was.
            InputEvent::Blur => field.update(cx, |s, cx| s.unmark_text(window, cx)),
            InputEvent::Focus => {}
        }
        cx.notify();
    }

    /// Enter was pressed in the composer: opens the address typed, or asks the services shown. When that
    /// is refused the composer says why, and all that is in it stays.
    fn launch_typed(&mut self, cx: &mut Context<Self>) {
        let Some(composer) = &self.composer else {
            return;
        };
        let place = match composer.on_fresh_desk {
            true => Place::FreshDesk,
            false => Place::Beside,
        };
        let opened = match composer.typed(cx) {
            Ok(ComposerInput::Open(address)) => self.open_at(address, place, cx),
            Ok(ComposerInput::Launch(launch))
                if self.services.registry.refusal(&launch).is_none() =>
            {
                self.launch(&launch, place, cx)
            }
            // The composer says why already.
            _ => return,
        };
        match (opened, &mut self.composer) {
            (Err(why), Some(composer)) => composer.refused = Some(why),
            _ => self.set_overlay(None, cx),
        }
    }

    /// The user pressed the button of service `id` in the composer.
    fn choose_service(&mut self, id: ProviderId, cx: &mut Context<Self>) {
        if let Some(composer) = &mut self.composer {
            composer.refused = None;
            match ComposerInput::choose(&composer.text(cx), &composer.selected, id) {
                Ok(selected) => composer.selected = selected,
                Err(why) => composer.refused = Some(why.to_string()),
            }
        }
        cx.notify();
    }

    /// The user pressed the button of the fresh desk in the composer.
    fn choose_fresh_desk(&mut self, cx: &mut Context<Self>) {
        if let Some(composer) = &mut self.composer {
            composer.on_fresh_desk = !composer.on_fresh_desk;
            composer.refused = None;
        }
        cx.notify();
    }

    /// The composer: its field, the services offered, and what Enter does now, with who gets what. It is
    /// as wide as fits and near the top of the window. Where that is low, what is below the field scrolls
    /// and the field stays.
    pub(super) fn render_composer(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let (look, colors) = (self.look, self.colors());
        let composer = self.composer.as_mut()?;
        let typed = composer.typed(cx);
        let chosen = ComposerInput::chosen(&typed, &composer.selected);
        // Each a child of what scrolls, for that is what it scrolls to.
        let mut below = Vec::new();
        for (id, focus) in &composer.offered {
            let (id, on) = (*id, chosen.contains(id));
            let button = choice(service_id("composer", id), id.name(), on, focus, look)
                .on_click(cx.listener(move |this, _, _, cx| this.choose_service(id, cx)));
            below.push(button.into_any_element());
        }
        below.push(div().w_full().h(px(1.)).bg(colors.line).into_any_element());
        if let Some(why) = &composer.refused {
            let refused = line("composer-refused", why.clone(), colors.error);
            below.push(refused.w_full().into_any_element());
        }
        // What Enter does. What is refused goes to nobody.
        let registry = &self.services.registry;
        let only = "Only what you type is sent.";
        let says = match &typed {
            Ok(ComposerInput::Open(address)) => {
                Ok((format!("Opens {}", address.cut_to(PATH_CHARS)), colors.text))
            }
            Ok(ComposerInput::Launch(launch)) => match registry.refusal(launch) {
                None => Ok((only.into(), colors.faint)),
                Some(why) => Err(why.to_string()),
            },
            Err(ComposerRefused::Empty) => {
                let empty = "Type an address, or what to look for.";
                Ok((empty.into(), colors.faint))
            }
            Err(why) => Err(why.to_string()),
        };
        for id in chosen.iter().filter(|_| says.is_ok()) {
            if let Some(spec) = registry.get(*id) {
                let secrets = &*self.services.secrets;
                let lacks = composer.lacks.entry(*id);
                let lacks = lacks.or_insert_with(|| spec.ai()?.lacks(secrets));
                below.push(who_gets_it(spec, lacks.as_deref(), colors));
            }
        }
        let (says, color) = says.unwrap_or_else(|why| (why, colors.error));
        let (on, focus) = (composer.on_fresh_desk, &composer.fresh_desk);
        let fresh_desk = choice(
            "composer-fresh-desk".into(),
            "On a fresh desk",
            on,
            focus,
            look,
        )
        .on_click(cx.listener(|this, _, _, cx| this.choose_fresh_desk(cx)));
        // In one row with the button where both have room.
        let says = line("composer-says", says, color).flex_grow(1.);
        let says = says.flex_basis(px(SAYS_PX)).min_w_0();
        below.extend([says.into_any_element(), fresh_desk.into_any_element()]);
        composer.follow_focus(below.len() - 1, window);

        let all = window_rect(window);
        let above = (all.h * ABOVE).min(MOST_ABOVE_PX);
        let room = |all: f32| (all - 2.0 * MARGIN_PX).max(0.0);
        let below_field = div()
            .id("composer-below")
            .test_support()
            .min_h_0()
            .flex()
            .flex_row()
            .flex_wrap()
            .items_center()
            .gap(px(6.))
            .p(px(2.))
            .overflow_y_scroll()
            .track_scroll(&composer.scroll)
            .children(below);
        let panel = div()
            .id("composer")
            .test_support()
            .aria_label("Search or ask")
            .occlude()
            // The focus stays where it is, but for a press on the field.
            .on_any_mouse_down(|_, window, _| window.prevent_default())
            .flex_none()
            .w(px(WIDE_PX.min(room(all.w))))
            .max_h(px((room(all.h) - above).max(0.0)))
            .flex()
            .flex_col()
            .gap(px(8.))
            .p(px(10.))
            .rounded(px(8.))
            .border_1()
            .border_color(colors.line_strong)
            .bg(colors.raised)
            .text_color(colors.text)
            .text_size(px(12.))
            .child(
                div()
                    .id("composer-field")
                    .test_support()
                    .flex_none()
                    .text_color(on_paper().text)
                    .on_any_mouse_down(|_, _, cx| cx.stop_propagation())
                    .child(Input::new(&composer.field)),
            )
            .child(below_field);
        let place = div().size_full().flex().flex_col().items_center();
        let place = place.pt(px(MARGIN_PX + above)).child(panel);
        Some(place.into_any_element())
    }

    // --- What opens ------------------------------------------------------------------------------

    /// With the services of `registry`, whose keys are looked up in `secrets`. Without this the window
    /// has those everybody has ([`ProviderRegistry::default`]) and no key.
    pub fn with_services(
        mut self,
        registry: ProviderRegistry,
        secrets: Rc<dyn SecretLookup>,
    ) -> Self {
        self.services = Services::new(registry, secrets);
        self
    }

    /// Whether an AI service was ever asked from this window. Until then there is no network for them.
    pub fn has_asked(&self) -> bool {
        self.services.net.get().is_some()
    }

    /// Asks each service of `launch` its query, at `place`: a search opens its results, and an AI service
    /// is asked in a new conversation. One that cannot be asked for want of a key says so in its own
    /// square, and the others go on. When this is refused, nothing opened: why, for the user to read.
    pub fn launch(
        &mut self,
        launch: &ProviderLaunch,
        place: Place,
        cx: &mut Context<Self>,
    ) -> Result<(), String> {
        let before = self.before();
        let launched = self.tabs.launch(launch, place, &self.services.registry);
        for tab in self.opened(launched, before, cx)? {
            self.ask(tab, AiPrompt::new(launch.query()), cx);
        }
        Ok(())
    }

    /// Opens `address` at `place`, as the user typed it where a query can be typed too. Why not, when it is
    /// refused.
    fn open_at(
        &mut self,
        address: Address,
        place: Place,
        cx: &mut Context<Self>,
    ) -> Result<(), String> {
        let before = self.before();
        let launched = self.tabs.open(address, place);
        self.opened(launched, before, cx).map(drop)
    }

    /// Opens an empty conversation with the AI service `id` in a square beside the one of tab `about`,
    /// or beside the active one. Nothing is asked. Why not, when it is refused.
    pub fn open_ai_beside(
        &mut self,
        about: Option<TabKey>,
        id: ProviderId,
        cx: &mut Context<Self>,
    ) -> Result<(), String> {
        let service = self.services.registry.get(id).and_then(|spec| spec.ai());
        let service = service.ok_or_else(|| LaunchRefused::NotOffered(id).to_string())?;
        let before = self.before();
        let launched = self.tabs.open_ai_beside(about, service);
        self.opened(launched, before, cx).map(drop)
    }

    /// Has the window follow what a query, an address or a conversation opened, from what was `before`,
    /// and gives the active square the focus. What has an address loads; the tabs of the conversations,
    /// which are empty, are what it returns.
    fn opened(
        &mut self,
        launched: Result<Launched, NotLaunched>,
        before: Before,
        cx: &mut Context<Self>,
    ) -> Result<Vec<TabKey>, String> {
        let Launched { moved, opens } = launched.map_err(|why| why.to_string())?;
        for (tab, way) in moved.flights {
            // Nothing is drawn that flies: what goes to the stage is there.
            if way == FlightDir::ToStage {
                self.tabs.landed(tab);
            }
        }
        self.carry_out(moved.effects, before, cx);
        self.refocus = true;
        let mut conversations = Vec::new();
        for (tab, target) in opens {
            match target {
                LaunchTarget::Results(address) => {
                    self.navigate_with(tab, cx, |t| Some(t.open(address)));
                }
                LaunchTarget::Ask(_) => conversations.push(tab),
            }
        }
        cx.notify();
        Ok(conversations)
    }
}

/// The id of what the composer shows of service `id`: `composer-claude`, and `goes-claude` for what goes
/// to it.
fn service_id(kind: &str, id: ProviderId) -> SharedString {
    format!("{kind}-{}", id.name().to_lowercase()).into()
}

/// Button `id` of the composer, which says `says` and is `on` or off. `focus` is what has the focus while
/// it does.
fn choice(
    id: SharedString,
    says: &'static str,
    on: bool,
    focus: &FocusHandle,
    look: Look,
) -> impl StatefulInteractiveElement + Styled + IntoElement {
    let (colors, inverted) = (look.colors(), look.inverted().colors());
    let button = div().id(id).test_support().aria_label(says);
    let button = of_chrome(button.aria_selected(on), colors)
        .track_focus(focus)
        .focus_visible(move |s| s.border_color(colors.text).shadow(ring(colors)))
        .flex_none()
        .px(px(10.))
        .py(px(3.))
        .rounded_full()
        .child(says);
    match on {
        true => button.bg(colors.text).text_color(inverted.text),
        false => button
            .border_color(colors.line_strong)
            .hover(move |s| s.bg(colors.line)),
    }
}

/// What the composer says in words.
fn line(id: &'static str, says: String, color: Rgba) -> impl Styled + IntoElement {
    let says = SharedString::from(says);
    let line = div().id(id).test_support().aria_label(says.clone());
    line.text_color(color).child(says)
}

/// The line of a service that gets the query: which one, where that goes, and what the service `lacks`.
fn who_gets_it(spec: &ProviderSpec, lacks: Option<&str>, colors: Colors) -> AnyElement {
    let (name, way) = (spec.id().name(), spec.way());
    let label = match lacks {
        None => format!("{name}, {way}"),
        Some(lacks) => format!("{name}, {way}, {lacks}"),
    };
    div()
        .id(service_id("goes", spec.id()))
        .test_support()
        .aria_label(SharedString::from(label))
        .w_full()
        .flex()
        .flex_row()
        .flex_wrap()
        .gap_x(px(8.))
        .child(div().font_weight(FontWeight::BOLD).child(name))
        .child(div().text_color(colors.faint).child(way))
        .children(lacks.map(|lacks| div().text_color(colors.error).child(lacks.to_owned())))
        .into_any_element()
}
