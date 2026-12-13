//! The GPUI binding (feature `gpui`, built on `cargo +stable` only): tabs whose interactive
//! pages render as GPUI elements.
//!
//! [`GpuiBackend`] is the backend hot-ui's bridge macro generates for `gpui-kit`. The runtime
//! adds its host table (the same [`bridge::install`] every backend gets) through the bridge's
//! host setup, once, in [`backend`]. A tab is tied to the window that shows it with [`attach`],
//! so server function calls made from that window's handlers and tasks reach that tab.
//!
//! Document and scene pages come out of [`TabInstance::render`](crate::tab::TabInstance::render)
//! as [`PageOutput::Document`](crate::tab::PageOutput::Document) and
//! [`PageOutput::Scene`](crate::tab::PageOutput::Scene), the same values on every backend: the
//! embedder draws them.
//!
//! Known gap: the generated backend runs spawned tasks on GPUI's executor without the
//! runtime's task count and step bounds (each step still runs under the evaluation limits).
//! See [`crate::workaround`].

use std::collections::HashMap;
use std::rc::Rc;
use std::sync::Once;

use gpui_kit::{App, Global, Window, WindowId};
use hot_ui::Ctx;

use crate::bridge::{self, TabBackend, TabContext};
use crate::tab::TabHandle;
use crate::{BadOrigin, Runtime};

#[allow(missing_docs, unreachable_pub, clippy::all)]
mod bound {
    hot_ui::bind_gpui!(gpui_kit);
    // The kit's widgets, for `.test_support()` in headless tests only: they are not part of
    // the sandbox profile.
    #[cfg(feature = "gpui-test")]
    hot_ui::bind_gpui_kit!(gpui_kit);
}

pub use bound::GpuiBackend;

/// The backend with the runtime's host table installed.
pub fn backend() -> GpuiBackend {
    static INSTALL: Once = Once::new();
    INSTALL.call_once(|| {
        bound::register_host_setup(bridge::install::<GpuiBackend>);
        #[cfg(feature = "gpui-test")]
        bound::install_gpui_kit_extensions();
    });
    GpuiBackend::current()
}

/// Which tab each window shows.
#[derive(Default)]
struct Tabs(HashMap<WindowId, Rc<TabContext>>);

impl Global for Tabs {}

impl TabBackend for GpuiBackend {
    fn tab_context(ctx: &mut Ctx<'_, Self>) -> Option<Rc<TabContext>> {
        let window = ctx.window.as_deref().map(|w| w.window_handle().window_id());
        let tabs = ctx.cx.try_global::<Tabs>()?;
        match window {
            Some(id) => tabs.0.get(&id).cloned(),
            // An app task (no window): the tab, when there is only one.
            None if tabs.0.len() == 1 => tabs.0.values().next().cloned(),
            None => None,
        }
    }
}

/// Ties `tab` to `window`: calls from the window's handlers and tasks go to it.
pub fn attach(window: &Window, tab: &TabHandle<GpuiBackend>, cx: &mut App) {
    let id = window.window_handle().window_id();
    cx.default_global::<Tabs>().0.insert(id, tab.context());
}

/// Unties whatever tab `window` showed.
pub fn detach(window: &Window, cx: &mut App) {
    let id = window.window_handle().window_id();
    if cx.has_global::<Tabs>() {
        cx.global_mut::<Tabs>().0.remove(&id);
    }
}

impl Runtime {
    /// A new tab for `origin` on the GPUI backend, shown in `window`.
    pub fn open_gpui_tab(
        &self,
        origin: &str,
        window: &Window,
        cx: &mut App,
    ) -> Result<TabHandle<GpuiBackend>, BadOrigin> {
        let tab = self.open_tab(origin, backend())?;
        attach(window, &tab, cx);
        Ok(tab)
    }
}
