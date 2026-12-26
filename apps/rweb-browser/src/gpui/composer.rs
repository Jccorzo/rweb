//! The searches and AI services the user can ask from the window ([`Services`]), the overlay they ask
//! them in ([`Composer`]), and what opens for what they ask ([`BrowserWindow::launch`]).
//!
//! What the text in the composer means and who gets it is [`ComposerInput`]'s to say, and what opens
//! where is [`crate::tabs::Tabs`]'; the window shows the one before anything is sent, loads the results
//! and sends the questions.
//!
//! Nothing goes anywhere until the user presses Enter in it, or one of its buttons that say so. What is
//! typed is asked of nobody meanwhile, and no connection is made ahead for it.

use std::cell::{OnceCell, RefCell};
use std::collections::BTreeMap;
use std::rc::Rc;

use gpui_kit::component::Sizable as _;
use gpui_kit::component::input::{InputEvent, Textarea, TextareaState};
use gpui_kit::prelude::*;
use gpui_kit::{
    AnyElement, App, ClickEvent, Context, Element, Entity, EntityInputHandler as _, FocusHandle,
    FontWeight, Rgba, Role, SharedString, Subscription, TestSupportExt as _, Window, div, px,
};
use rweb_runtime::transport::Fetcher;

use super::overlays::MARGIN_PX;
use super::stage::{Before, window_rect};
use super::stops::{Parts, Stops};
use super::theme::{Colors, of_chrome, on_paper, told};
use super::tips::Tips;
use super::topbar::ring;
use super::{BrowserWindow, has_focus, is_composing};
use crate::address::Address;
use crate::ai::{self, AiPrompt};
use crate::flight::FlightDir;
use crate::layers::Overlay;
use crate::providers::{
    ComposerInput, ComposerRefused, LaunchRefused, LaunchTarget, ProviderClass, ProviderId,
    ProviderLaunch, ProviderRegistry, Secret, SecretLookup,
};
use crate::tabs::{Launched, NotLaunched, Place, says_instead};
use crate::tips::Tip;
use crate::web::TabKey;

/// How wide the composer is where there is room for it, in pixels.
const WIDE_PX: f32 = 640.0;

/// How far from the top of the window it is, in pixels, and how much of a low window that is at most.
const ABOVE_PX: f32 = 96.0;
const MOST_ABOVE: f32 = 0.2;

/// How high its field is with one line, in pixels, how high a line is and how large its text, and how many
/// lines it shows where the window is high enough.
const FIELD_PX: f32 = 40.0;
const FIELD_LINE_PX: f32 = 18.0;
const FIELD_TEXT_PX: f32 = 15.0;
const FIELD_LINES: usize = 6;

/// How much room the field and what is around it need at least beside a button, in pixels. Where there is
/// less there is no button, and Enter does the same.
const LEAST_FIELD_PX: f32 = 140.0;

/// How high the button beside the field is, in pixels, and how wide at least.
const GO_PX: f32 = 32.0;
const LEAST_GO_PX: f32 = 84.0;

/// How far what is in it is from its edge, in pixels.
const PADDING_PX: f32 = 12.0;

/// How high the button of a service is, in pixels.
const PILL_PX: f32 = 26.0;

/// How far what is below the field is from each other, in pixels.
const GAP_PX: f32 = 6.0;

/// How wide what it says beside a button is at least, in pixels.
const SAYS_PX: f32 = 220.0;

/// What its field says while nothing is typed.
const HINT: &str = "Search, ask, or type an address";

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
    pub(super) registry: ProviderRegistry,
    secrets: Rc<dyn SecretLookup>,
    /// The network of the AI services, once one was asked.
    net: OnceCell<Rc<dyn Fetcher>>,
    /// What a test has in its place ([`BrowserWindow::with_ai_network`]).
    #[cfg(feature = "gpui-test")]
    scripted: Option<Result<Rc<dyn Fetcher>, String>>,
    /// What each AI service lacks that the user was told of ([`crate::providers::AiService::lacks`]),
    /// looked up once: a lookup hands out the key itself, and there is a frame for each letter typed.
    lacks: RefCell<BTreeMap<ProviderId, Option<String>>>,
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
            #[cfg(feature = "gpui-test")]
            scripted: None,
            lacks: RefCell::default(),
        }
    }

    /// Where keys are looked up.
    pub(super) fn secrets(&self) -> Rc<dyn SecretLookup> {
        self.secrets.clone()
    }

    /// What the user has to do before service `id` can be asked, to be read after its name: nothing for a
    /// search. It is what was found at first, until it is [looked up again](Self::look_up_again).
    pub(super) fn lacks(&self, id: ProviderId) -> Option<String> {
        let service = self.registry.get(id)?.ai()?;
        let mut lacks = self.lacks.borrow_mut();
        let found = lacks
            .entry(id)
            .or_insert_with(|| service.lacks(&*self.secrets));
        found.clone()
    }

    /// The user comes to something that says what a service lacks: that may have changed since.
    pub(super) fn look_up_again(&self) {
        self.lacks.borrow_mut().clear();
    }

    /// The network of the AI services: a thread of its own, started for the first question and by
    /// nothing else. Why not, when it does not start.
    pub(super) fn net(&self) -> Result<Rc<dyn Fetcher>, String> {
        if let Some(net) = self.net.get() {
            return Ok(net.clone());
        }
        #[cfg(feature = "gpui-test")]
        if let Some(net) = &self.scripted {
            let net = net.clone()?;
            return Ok(self.net.get_or_init(|| net).clone());
        }
        let net = ai::network().map_err(|e| format!("the network thread did not start: {e}"))?;
        Ok(self.net.get_or_init(|| Rc::new(net)).clone())
    }
}

/// What is in the composer. It is made for the composer that opens, with the user's own search chosen and
/// nothing else, and goes with it, unless the user only left it: then it is as it was when it opens again.
pub(super) struct Composer {
    field: Entity<TextareaState>,
    /// How many lines that shows at most.
    lines: usize,
    /// The services the user chose ([`ComposerInput::choose`]), one at least. Who gets the query is not
    /// always these ([`ComposerInput::chosen`]).
    selected: Vec<ProviderId>,
    /// What is asked opens on a desk of its own.
    on_fresh_desk: bool,
    /// Why nothing came of what the user did last, until they do something else.
    refused: Option<String>,
    /// What the keyboard goes through below the field.
    stops: Stops,
    /// The same for the button beside it.
    go: FocusHandle,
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

    /// Where it opens.
    fn place(&self) -> Place {
        match self.on_fresh_desk {
            true => Place::FreshDesk,
            false => Place::Beside,
        }
    }

    /// Its text field.
    pub(super) fn field(&self) -> &Entity<TextareaState> {
        &self.field
    }

    /// Whether the caret is on the first line that the field shows, and whether it is on the last.
    fn caret_at(&self, cx: &App) -> (bool, bool) {
        let field = self.field.read(cx);
        let line = |at: usize| Some(field.range_to_bounds(&(at..at))?.top());
        let at = line(field.cursor());
        let is = |end: usize| at.is_none() || at == line(end);
        (is(0), is(field.text().len()))
    }
}

impl BrowserWindow {
    // --- The composer ----------------------------------------------------------------------------

    /// Begins a browser that was started without a URL: with the composer, where there is nothing but an
    /// empty tab. A window that has its tabs again ([`BrowserWindow::with_session`]) shows them.
    pub fn start(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
        if self.tabs.has_nothing() {
            self.open_composer(cx);
        }
    }

    /// Opens the composer: the one way it opens. It is empty, or has what was typed when the user left it,
    /// all of it selected. The comparison closes: it is about the squares that what is asked now takes the
    /// place of. One that is open stays as it is.
    pub fn open_composer(&mut self, cx: &mut Context<Self>) {
        if self.composer_open() {
            return;
        }
        self.close_comparison(cx);
        self.set_overlay(Some(Overlay::Composer), cx);
        self.presses.done();
        if let Some(composer) = &mut self.composer {
            composer.refused = None;
            composer.stops = Stops::default();
            composer.field.update(cx, |s, cx| {
                s.set_selected_range(0..s.text().len(), cx);
            });
        }
    }

    /// Whether the composer is open.
    pub fn composer_open(&self) -> bool {
        self.overlay == Some(Overlay::Composer)
    }

    /// The text field of the composer, while that is open and was drawn.
    #[cfg(feature = "gpui-test")]
    pub fn composer_field(&self) -> Option<Entity<TextareaState>> {
        let composer = self.composer.as_ref().filter(|_| self.composer_open());
        composer.map(|composer| composer.field.clone())
    }

    /// Closes the composer, and what is in it goes.
    pub(super) fn drop_composer(&mut self, cx: &mut Context<Self>) {
        if self.composer_open() {
            self.composer = None;
            self.set_overlay(None, cx);
        }
    }

    /// The composer closes, whatever has it: what was typed in it stays, for when it opens again.
    pub(super) fn leave_composer(&mut self, cx: &App) {
        let is_empty = |composer: &mut Composer| composer.text(cx).is_empty();
        self.composer.take_if(is_empty);
    }

    /// Closes the comparison of the answers on the stage, with the request of one that is being made.
    fn close_comparison(&mut self, cx: &mut Context<Self>) {
        if self.comparison.is_open() {
            self.compare_answers(cx);
        }
    }

    /// Makes what is in the composer in the first frame that shows it.
    pub(super) fn ensure_composer(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.composer_open() || self.composer.is_some() {
            return;
        }
        let field = cx.new(|cx| {
            // A question can have several lines: Shift and Enter make one, and what is pasted keeps its own.
            TextareaState::new(window, cx)
                .placeholder(HINT)
                .auto_grow(1, FIELD_LINES)
                .submit_on_enter(true)
        });
        let events = cx.subscribe_in(&field, window, Self::on_composer_event);
        self.composer = Some(Composer {
            field,
            lines: FIELD_LINES,
            selected: vec![self.services.registry.search()],
            on_fresh_desk: false,
            refused: None,
            stops: Stops::default(),
            go: cx.focus_handle().tab_index(1).tab_stop(true),
            _events: events,
        });
    }

    fn on_composer_event(
        &mut self,
        field: &Entity<TextareaState>,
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
            // It made a line.
            InputEvent::PressEnter { shift: true, .. } => {}
            InputEvent::PressEnter { .. } => match is_composing(field, window, cx) {
                // It says that what an input method composes is as it is to be.
                true => self.end_composition(window, cx),
                false => self.launch_typed(cx),
            },
            // It would go on composing once the focus is back, and what is typed then would take the
            // place of what was.
            InputEvent::Blur => field.update(cx, |s, cx| s.unmark_text(window, cx)),
            InputEvent::Focus => {}
        }
        cx.notify();
    }

    /// Does what the composer says Enter does: opens the address typed, or asks the services shown.
    fn launch_typed(&mut self, cx: &mut Context<Self>) {
        let Some(composer) = &self.composer else {
            return;
        };
        let (typed, place) = (composer.typed(cx), composer.place());
        let can = |typed: &ComposerInput| {
            let registry = &self.services.registry;
            self.tabs.says(typed, place, registry).is_ok()
        };
        // Else the composer says why already.
        if let Some(typed) = typed.ok().filter(can) {
            self.open_from_composer(&typed, cx);
        }
    }

    /// Asks the service that is chosen what is typed, though it reads as an address.
    fn launch_instead(&mut self, cx: &mut Context<Self>) {
        let composer = self.composer.as_ref();
        let launch = composer.and_then(|c| ComposerInput::instead(&c.text(cx), &c.selected));
        if let Some(launch) = launch {
            self.open_from_composer(&ComposerInput::Launch(launch), cx);
        }
    }

    /// Opens `typed` and closes the composer. When that is refused the composer says why, and all that is
    /// in it stays.
    fn open_from_composer(&mut self, typed: &ComposerInput, cx: &mut Context<Self>) {
        let Some(place) = self.composer.as_ref().map(Composer::place) else {
            return;
        };
        self.uncover(
            |w| match (w.open_typed(typed, place, cx), &mut w.composer) {
                (Err(why), Some(composer)) => composer.refused = Some(why),
                _ => {
                    // What opened has the keyboard, and not what had it before the composer.
                    w.focus_is_placed();
                    w.drop_composer(cx);
                }
            },
        );
        cx.notify();
    }

    /// Opens what the user typed, at `place`. Why not, when it is refused: then nothing opened.
    pub(super) fn open_typed(
        &mut self,
        typed: &ComposerInput,
        place: Place,
        cx: &mut Context<Self>,
    ) -> Result<(), String> {
        match typed {
            ComposerInput::Open(address) => self.open_at(address.clone(), place, cx),
            ComposerInput::Launch(launch) => self.launch(launch, place, cx),
        }
    }

    /// The user pressed the button of service `id` in the composer: that one alone is chosen, or with
    /// `add` it is one of several, or not any more.
    fn choose_service(&mut self, id: ProviderId, add: bool, cx: &mut Context<Self>) {
        if let Some(composer) = &mut self.composer {
            composer.refused = None;
            match ComposerInput::choose(&composer.text(cx), &composer.selected, id, add) {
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

    /// Up or Down was pressed in the composer: whether it went to what takes the place of an address there,
    /// or from that back to the field, or is the field's own, which has the caret on another line for it.
    pub(super) fn key_in_composer(
        &mut self,
        key: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<bool> {
        let composer = self
            .composer
            .as_mut()
            .filter(|_| self.overlay == Some(Overlay::Composer))?;
        let instead = composer.stops.focus(&INSTEAD.into(), cx);
        if has_focus(&composer.field, window, cx) {
            let (on_first, on_last) = composer.caret_at(cx);
            let offers = ComposerInput::instead(&composer.text(cx), &composer.selected).is_some();
            return match key {
                "up" if !on_first => Some(false),
                "down" if !on_last => Some(false),
                "down" if offers => {
                    self.take_focus(&instead, window, cx);
                    Some(true)
                }
                "left" | "right" => Some(false),
                _ => None,
            };
        }
        if key == "up" && instead.is_focused(window) {
            let field = self.overlay_field(cx)?;
            self.take_focus(&field, window, cx);
            return Some(true);
        }
        None
    }

    /// The composer: its field with a button that says what Enter does, the services offered, who gets
    /// what is typed or what opens, and what can be done in its place. It is as wide as fits and near the
    /// top of the window. Where that is low, what is below the field scrolls and the field stays.
    pub(super) fn render_composer(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let colors = self.colors();
        let composer = self.composer.as_ref()?;
        let (text, place) = (composer.text(cx), composer.place());
        let (typed, selected) = (composer.typed(cx), &composer.selected);
        let chosen = ComposerInput::chosen(&text, selected);
        let verb = ComposerInput::verb(&text, selected);
        let instead = ComposerInput::instead(&text, selected);
        let registry = &self.services.registry;
        // What is refused goes to nobody.
        let says = match &typed {
            Ok(typed) => self
                .tabs
                .says(typed, place, registry)
                .map(|says| match typed {
                    ComposerInput::Open(_) => (format!("{says}."), colors.text),
                    ComposerInput::Launch(_) => (format!("{says}. {ONLY}"), colors.text),
                })
                .map_err(|why| why.to_string()),
            Err(ComposerRefused::Empty) => {
                let empty = "Type an address, or what to look for.";
                Ok((empty.into(), colors.faint))
            }
            Err(why) => Err(why.to_string()),
        };
        let does = says.is_ok() && typed.is_ok();
        let lacks: Vec<(ProviderId, String)> = (registry.specs())
            .filter_map(|spec| Some((spec.id(), self.services.lacks(spec.id())?)))
            .collect();
        let services: Vec<ProviderId> = registry.specs().map(|spec| spec.id()).collect();

        let composer = self.composer.as_mut()?;
        let stops = &mut composer.stops;
        let mut below = Parts::default();
        for (row, is_search) in [("Search", true), ("Ask", false)] {
            let label = div().w(px(46.)).text_color(colors.faint).child(row);
            below.push(label.mb(px(GAP_PX)), &[]);
            let is_of_row = |id: &&ProviderId| (id.class() == ProviderClass::Web) == is_search;
            for id in services.iter().filter(is_of_row) {
                let lacks = lacks.iter().any(|(lacking, _)| lacking == id);
                let (pill, stops) =
                    service_pill(*id, lacks, &chosen, stops, &self.tips, colors, cx);
                below.push(pill.mr(px(4.)).mb(px(GAP_PX)), &stops);
            }
            // The next one begins a row.
            below.push(div().w_full(), &[]);
        }
        let (says, color) = says.unwrap_or_else(|why| (why, colors.error));
        // In one row with the button where both have room.
        let says = line("composer-says", says, color).flex_grow(1.);
        let says = says.flex_basis(px(SAYS_PX)).min_w_0().mr(px(GAP_PX));
        below.push(says.my(px(GAP_PX)), &[]);
        let (fresh, on) = (
            SharedString::from("composer-fresh-desk"),
            composer.on_fresh_desk,
        );
        let on_fresh_desk = pill_part(fresh.clone(), "On a fresh desk".into(), on, colors)
            .track_focus(&stops.focus(&fresh, cx))
            .role(Role::CheckBox)
            .aria_toggled(on.into())
            .px(px(10.))
            .child("On a fresh desk")
            .on_click(cx.listener(|this, _, _, cx| this.choose_fresh_desk(cx)));
        let on_fresh_desk = pill(on, colors).child(on_fresh_desk);
        below.push(on_fresh_desk.my(px(GAP_PX)), &[fresh]);
        for (id, lacks) in lacks.iter().filter(|(id, _)| does && chosen.contains(id)) {
            let says = format!("{} {lacks}. Nothing is sent to it until then.", id.name());
            let says = line(service_id("lacks", *id), says, colors.error);
            below.push(says.w_full().mb(px(GAP_PX)), &[]);
        }
        if let Some(why) = &composer.refused {
            let refused = line("composer-refused", why.clone(), colors.error);
            below.push(refused.w_full().mb(px(GAP_PX)), &[]);
        }
        if let Some(launch) = &instead {
            let id = SharedString::from(INSTEAD);
            let says = SharedString::from(says_instead(launch));
            let button = div().id(id.clone()).test_support().role(Role::Button);
            let button = of_chrome(button.aria_label(says.clone()), colors)
                .track_focus(&stops.focus(&id, cx))
                .w_full()
                .min_w_0()
                .px(px(8.))
                .py(px(5.))
                .rounded(px(6.))
                .border_color(colors.line)
                .hover(move |s| s.bg(colors.line))
                .child(says)
                .on_click(cx.listener(|this, _, _, cx| this.launch_instead(cx)));
            below.push(button, &[id]);
        }
        let below = stops.of(below, window);

        let all = window_rect(window);
        let above = ABOVE_PX.min(all.h * MOST_ABOVE);
        let wide = WIDE_PX.min((all.w - 2.0 * MARGIN_PX).max(0.0));
        let high = (all.h - above - MARGIN_PX).max(0.0);
        // Of what is below the field a row is to be seen, however much is typed.
        let room = high - 2.0 * (PADDING_PX + 1.0) - FIELD_PX - PILL_PX - 2.0 * GAP_PX;
        let lines = 1 + (room / FIELD_LINE_PX) as usize;
        let lines = lines.min(FIELD_LINES);
        if composer.lines != lines {
            composer.lines = lines;
            (composer.field).update(cx, |s, cx| s.set_auto_grow(1, lines, cx));
        }

        let go = div()
            .id("composer-go")
            .test_support()
            .role(Role::Button)
            .aria_label(verb.clone());
        let go = of_chrome(go, colors)
            .track_focus(&composer.go)
            .focus_visible(move |s| s.shadow(ring(colors)))
            .flex_none()
            .h(px(GO_PX))
            .min_w(px(LEAST_GO_PX))
            .mb(px((FIELD_PX - GO_PX) / 2.0))
            .px(px(12.))
            .flex()
            .items_center()
            .justify_center()
            .rounded(px(6.))
            .bg(colors.text)
            .text_color(colors.chrome)
            .text_size(px(13.))
            .font_weight(FontWeight::MEDIUM)
            .when(!does, |d| d.opacity(0.4))
            .child(verb)
            .on_click(cx.listener(|this, _, _, cx| this.launch_typed(cx)));
        let field = Textarea::new(&composer.field)
            .large()
            .text_size(px(FIELD_TEXT_PX))
            .line_height(px(FIELD_LINE_PX));
        let field = div()
            .flex_none()
            .flex()
            .flex_row()
            .items_end()
            .gap(px(8.))
            .child(
                div()
                    .id("composer-field")
                    .test_support()
                    .flex_1()
                    .min_w_0()
                    .text_color(on_paper().text)
                    .child(field),
            )
            .children((wide >= LEAST_FIELD_PX + LEAST_GO_PX).then_some(go));

        let below = div()
            .id("composer-below")
            .test_support()
            .min_h_0()
            .flex()
            .flex_row()
            .flex_wrap()
            .items_center()
            // For the line around what the keyboard has at its edge.
            .p(px(2.))
            .mx(px(-2.))
            .overflow_y_scroll()
            .track_scroll(&composer.stops.scroll)
            .children(below);
        let panel = div()
            .id("composer")
            .test_support()
            .role(Role::Dialog)
            .aria_label("Search or ask")
            // Nothing behind it takes the focus by a press on it.
            .occlude()
            .flex_none()
            .w(px(wide))
            .max_h(px(high))
            .flex()
            .flex_col()
            .gap(px(8.))
            .p(px(PADDING_PX))
            .rounded(px(8.))
            .border_1()
            .border_color(colors.line_strong)
            .bg(colors.raised)
            .text_color(colors.text)
            .text_size(px(12.))
            .child(field)
            .child(below);
        let place = div().size_full().flex().flex_col().items_center();
        let place = place.pt(px(all.y + above)).child(panel);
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

    /// With `net` for the requests to AI services, for a test of what goes over the internet: that is to
    /// leave nothing. It is there from the first question on, as the browser's own is.
    #[cfg(feature = "gpui-test")]
    pub fn with_ai_network(mut self, net: Rc<dyn Fetcher>) -> Self {
        self.services.scripted = Some(Ok(net));
        self
    }

    /// With no network for them, as when its thread does not start: `why` says so.
    #[cfg(feature = "gpui-test")]
    pub fn without_ai_network(mut self, why: &str) -> Self {
        self.services.scripted = Some(Err(why.to_owned()));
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
    pub(super) fn opened(
        &mut self,
        launched: Result<Launched, NotLaunched>,
        before: Before,
        cx: &mut Context<Self>,
    ) -> Result<Vec<TabKey>, String> {
        let Launched { mut moved, opens } = launched.map_err(|why| why.to_string())?;
        if cx.reduce_motion() {
            // Nothing flies: what goes to the stage is there.
            let flights = std::mem::take(&mut moved.flights).into_iter();
            for (tab, _) in flights.filter(|(_, way)| *way == FlightDir::ToStage) {
                self.tabs.landed(tab);
            }
        }
        self.carry_out(moved, before, cx);
        self.refocus = true;
        self.presses.done();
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

/// The id of the button for what the composer can do in place of opening an address.
const INSTEAD: &str = "composer-instead";

/// What it says of a query, always: no page that is open goes with it.
const ONLY: &str = "Only what you type is sent.";

/// The id of what the window shows of service `id`: `composer-claude` for its button in the composer.
pub(super) fn service_id(kind: &str, id: ProviderId) -> SharedString {
    format!("{kind}-{}", id.name().to_lowercase()).into()
}

/// The button of service `id`, of those `chosen`, which `lacks` a key, and the stops of Tab in it. A press
/// chooses the service alone. The sign on it has it be one more, or one less while there are several, and a
/// press with the secondary key does the same.
fn service_pill(
    id: ProviderId,
    lacks: bool,
    chosen: &[ProviderId],
    stops: &mut Stops,
    tips: &Tips,
    colors: Colors,
    cx: &mut Context<BrowserWindow>,
) -> (gpui_kit::Div, Vec<SharedString>) {
    let (on, name) = (chosen.contains(&id), id.name());
    let is_alone = on && chosen.len() == 1;
    let says = match lacks {
        true => format!("{name}, needs a key"),
        false => name.to_owned(),
    };
    let pick = service_id("composer", id);
    let button = pill_part(pick.clone(), says.clone(), on, colors)
        .track_focus(&stops.focus(&pick, cx))
        .role(Role::CheckBox)
        .aria_toggled(on.into())
        .pl(px(8.))
        .pr(px(if is_alone { 8. } else { 1. }))
        .child(says)
        .on_click(cx.listener(move |this, event: &ClickEvent, _, cx| {
            this.choose_service(id, event.modifiers().secondary(cx), cx)
        }));
    let pill = pill(on, colors).child(button);
    if is_alone {
        return (pill, vec![pick]);
    }
    let (sign, says) = match on {
        true => ("−", format!("Take {name} out")),
        false => ("+", format!("Add {name}")),
    };
    let add = service_id("composer-add", id);
    let button = pill_part(add.clone(), says, on, colors);
    let button = tips
        .on(Tip::Service(id), button)
        .track_focus(&stops.focus(&add, cx))
        .pl(px(2.))
        .pr(px(7.))
        .child(sign)
        .on_click(cx.listener(move |this, _, _, cx| this.choose_service(id, true, cx)));
    (pill.child(button), vec![pick, add])
}

/// What is `on` or off, with one button in it or two ([`pill_part`]).
fn pill(on: bool, colors: Colors) -> gpui_kit::Div {
    let pill = div().flex_none().flex().flex_row().items_center();
    let pill = pill.h(px(PILL_PX)).rounded_full().border_1();
    match on {
        true => pill
            .bg(colors.text)
            .text_color(colors.chrome)
            .border_color(colors.text),
        false => pill.border_color(colors.line_strong),
    }
}

/// Button `id` of a [`pill`], which is `says` to who cannot see it.
fn pill_part(
    id: SharedString,
    says: String,
    on: bool,
    colors: Colors,
) -> impl StatefulInteractiveElement + Styled + ParentElement + Element {
    let button = div().id(id).test_support().role(Role::Button);
    of_chrome(button.aria_label(says), colors)
        .focus_visible(move |s| s.shadow(ring(colors)))
        .h_full()
        .flex()
        .items_center()
        .rounded_full()
        .when(!on, |d| d.hover(move |s| s.bg(colors.line)))
}

/// What the browser says in words.
pub(super) fn line(
    id: impl Into<gpui_kit::ElementId>,
    says: impl Into<SharedString>,
    color: Rgba,
) -> impl Styled + IntoElement {
    let says = says.into();
    let line = told(div().id(id).test_support(), says.clone());
    line.text_color(color).child(says)
}
