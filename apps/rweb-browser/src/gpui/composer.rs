//! The searches and AI services the user can ask from the window ([`Services`]), and what opens for
//! what they ask ([`BrowserWindow::launch`]).
//!
//! What opens where is [`crate::tabs::Tabs`]' to say; the window loads the results and sends the
//! questions.

use std::cell::OnceCell;
use std::rc::Rc;

use gpui_kit::Context;
use rweb_runtime::transport::Fetcher;

use super::BrowserWindow;
use super::stage::Before;
use crate::ai::{self, AiPrompt};
use crate::flight::FlightDir;
use crate::providers::{
    LaunchRefused, LaunchTarget, ProviderId, ProviderLaunch, ProviderRegistry, Secret, SecretLookup,
};
use crate::tabs::{Launched, NotLaunched, Place};
use crate::web::TabKey;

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

impl BrowserWindow {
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
