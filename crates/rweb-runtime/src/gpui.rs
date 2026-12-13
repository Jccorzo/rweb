//! The GPUI binding (feature `gpui`, built on `cargo +stable` only): tabs whose interactive
//! pages render as GPUI elements.
//!
//! [`GpuiBackend`] is the backend hot-ui's bridge macro generates for `gpui-kit`. The runtime
//! adds its host table (the same [`bridge::install`] every backend gets) through the bridge's
//! host setup, once, in [`backend`]. A tab is tied to the window that shows it with [`attach`],
//! so server function calls made from that window's handlers and tasks reach that tab.
//!
//! Document and scene pages come out of [`TabInstance::render`](crate::tab::TabInstance::render)
//! as [`PageOutput::Document`] and
//! [`PageOutput::Scene`], the same values on every backend.
//! [`TabView`] is a ready-made GPUI view of a tab: interactive pages as their elements,
//! documents in a retained [`DocumentFlow`] (so scrolling, selection and find survive
//! re-renders, and an updated document re-lays out only the blocks that changed), scenes in a
//! retained [`Scene3dView`] (models already loaded stay loaded when the page renders a new
//! scene; models are fetched from the tab's origin through the runtime's fetcher, charged to
//! the tab's share of the origin's GPU budget, and released when the page stops showing a
//! scene or the tab closes).
//!
//! Known gap: the generated backend runs spawned tasks on GPUI's executor without the
//! runtime's task count and step bounds (each step still runs under the evaluation limits).

use std::collections::HashMap;
use std::rc::Rc;
use std::sync::Once;

use gpui_kit::{
    AnyElement, App, AppContext as _, Context, Entity, EventEmitter, Global, IntoElement,
    ParentElement as _, Render, Styled as _, Window, WindowId, div,
};
use hot_ui::Ctx;
use rweb_3d::gpui::{FetchFuture, ModelSource, Scene3dEvent, Scene3dOptions, Scene3dView};
use rweb_flow::gpui::{DocumentFlow, DocumentFlowEvent};

use crate::bridge::{self, TabBackend, TabContext};
use crate::tab::{PageOutput, TabHandle, View};
use crate::{BadOrigin, Runtime};

#[allow(missing_docs, unreachable_pub, clippy::all)]
mod bound {
    hot_ui::bind_gpui!(gpui_kit);
    // The kit's bindings, in headless test builds only, for `.test_support()`: the one name of
    // theirs the profile lets through there (`bridge::outside_item_allowed`). Page code
    // reaches none of the kit's widgets.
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

/// What a [`TabView`] tells its embedder.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TabViewEvent {
    /// A link in a document page was clicked. The view does not navigate: the embedder decides
    /// (resolve it against the page, then `navigate` the tab or open it elsewhere).
    LinkClicked {
        /// The link's target, as written in the document.
        href: String,
    },
    /// A click in a scene page picked a model (its id), or nothing.
    ScenePicked {
        /// The model's id in the scene, if one was hit.
        model: Option<String>,
    },
}

/// Fetches a tab's models from its origin.
struct TabModels(Rc<TabContext>);

impl ModelSource for TabModels {
    fn fetch(&self, src: &str) -> FetchFuture {
        let ctx = self.0.clone();
        let src = src.to_owned();
        Box::pin(async move {
            let shared = ctx.shared.clone();
            crate::transport::fetch_asset(
                &*shared.fetcher,
                &ctx.origin,
                &src,
                shared.limits.max_model_bytes,
                &ctx.stats,
            )
            .await
            .map_err(|e| e.to_string())
        })
    }
}

/// A GPUI view of a tab. See the module documentation.
pub struct TabView {
    tab: TabHandle<GpuiBackend>,
    document: Entity<DocumentFlow>,
    /// Some while the page shows a scene.
    scene: Option<Entity<Scene3dView>>,
    scene_options: Scene3dOptions,
}

impl EventEmitter<TabViewEvent> for TabView {}

impl TabView {
    /// A view of `tab`. Call [`rweb_flow::gpui::init`] once to bind the document keys.
    pub fn new(tab: TabHandle<GpuiBackend>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let document = cx.new(|cx| DocumentFlow::new(window, cx));
        cx.subscribe(&document, |_, _, ev: &DocumentFlowEvent, cx| {
            if let DocumentFlowEvent::LinkClicked { href } = ev {
                cx.emit(TabViewEvent::LinkClicked { href: href.clone() });
            }
        })
        .detach();
        Self {
            tab,
            document,
            scene: None,
            scene_options: Scene3dOptions::default(),
        }
    }

    /// With different options for scene pages (from the next scene view on).
    #[must_use]
    pub fn with_scene_options(mut self, options: Scene3dOptions) -> Self {
        self.scene_options = options;
        self
    }

    /// The scene view, while the page shows a scene.
    pub fn scene_view(&self) -> Option<&Entity<Scene3dView>> {
        self.scene.as_ref()
    }

    fn scene(&mut self, cx: &mut Context<Self>) -> Entity<Scene3dView> {
        if let Some(s) = &self.scene {
            return s.clone();
        }
        let ctx = self.tab.context();
        let mut options = self.scene_options;
        options.limits = options
            .limits
            .with_max_file_bytes(ctx.shared.limits.max_model_bytes);
        let account = ctx.gpu.clone();
        let source: Rc<dyn ModelSource> = Rc::new(TabModels(ctx));
        let view = cx.new(|_| Scene3dView::new(account, source, options));
        cx.subscribe(&view, |_, _, ev: &Scene3dEvent, cx| {
            let Scene3dEvent::Picked(hit) = ev;
            cx.emit(TabViewEvent::ScenePicked {
                model: hit.as_ref().map(|h| h.model.clone()),
            });
        })
        .detach();
        self.scene = Some(view.clone());
        view
    }

    /// The tab.
    pub fn tab(&self) -> &TabHandle<GpuiBackend> {
        &self.tab
    }

    /// The document view (for find, copy and theming).
    pub fn document_view(&self) -> &Entity<DocumentFlow> {
        &self.document
    }
}

impl Render for TabView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let view: View<AnyElement> = self.tab.borrow_mut().render(Some(window), cx);
        let (output, banner) = match view {
            View::Blank => {
                self.scene = None;
                return div().size_full();
            }
            View::Error(e) => {
                self.scene = None;
                return div().size_full().child(e.to_string());
            }
            View::Page { output, banner, .. } => (output, banner),
        };
        if !matches!(output, PageOutput::Scene(_)) {
            // The page stopped showing a scene: its models and frames are released.
            self.scene = None;
        }
        let body: AnyElement = match output {
            PageOutput::Element(el) => el,
            PageOutput::Document(doc) => {
                self.document.update(cx, |d, cx| {
                    d.set_document(doc, cx);
                });
                self.document.clone().into_any_element()
            }
            PageOutput::Scene(desc) => {
                let scene = self.scene(cx);
                scene.update(cx, |s, cx| s.set_scene(&desc, cx));
                scene.into_any_element()
            }
        };
        div()
            .size_full()
            .flex()
            .flex_col()
            .children(banner.map(|b| div().child(b.to_string())))
            .child(div().flex_1().min_h_0().child(body))
    }
}
