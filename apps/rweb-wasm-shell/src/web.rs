//! The entry point in the browser (wasm32 only): reads the page's boot data, starts the shell
//! on the runtime's `fetch` fetcher, and shows interactive pages in the page's `<main>`.
//!
//! Every DOM change goes through [`DomMount`], which builds exactly what [`crate::dom`]
//! describes with `createElement`, `setAttribute` and `createTextNode`: page text never
//! becomes markup. Clicks are delegated: one listener on `<main>` finds the nearest element
//! with a `data-rweb-id` and `role="button"`, and Enter or Space on a focused one clicks it
//! too.

use std::rc::Rc;

use rweb_runtime::web::WebFetcher;
use rweb_runtime::{DefaultEmbedder, Runtime, RuntimeLimits};
use wasm_bindgen::JsCast;
use wasm_bindgen::prelude::*;
use web_sys::{Document, Element, Event, HtmlElement, KeyboardEvent, Node};

use crate::dom::{self, DomNode};
use crate::mount::Mount;
use crate::shell::{Next, Shell};

/// Runs when the module is instantiated (`boot.js` calls the generated `init`).
#[wasm_bindgen(start)]
pub fn start() {
    std::panic::set_hook(Box::new(|info| {
        web_sys::console::error_1(&JsValue::from_str(&format!("rweb shell: {info}")));
    }));
    if let Err(message) = run() {
        web_sys::console::error_1(&JsValue::from_str(&format!("rweb shell: {message}")));
    }
}

fn run() -> Result<(), String> {
    let window = web_sys::window().ok_or("no window")?;
    let document = window.document().ok_or("no document")?;
    let location = window.location();
    let origin = location.origin().map_err(|_| "no origin")?;
    let path = location.pathname().map_err(|_| "no path")?;
    let boot = document
        .get_element_by_id("rweb-boot")
        .and_then(|e| e.text_content());
    let root = document
        .query_selector("main")
        .ok()
        .flatten()
        .or_else(|| document.body().map(Element::from))
        .ok_or("no <main> or <body>")?;
    let runtime = Runtime::new(
        Rc::new(WebFetcher::new()),
        Rc::new(DefaultEmbedder),
        RuntimeLimits::DEFAULT,
    );
    let mount = DomMount {
        document,
        root: root.clone(),
        notice: None,
    };
    let shell = Rc::new(Shell::new(runtime, &origin, mount).map_err(|e| e.to_string())?);
    listen(&root, &shell)?;
    wasm_bindgen_futures::spawn_local(async move {
        shell.boot(boot.as_deref(), &path).await;
    });
    Ok(())
}

/// The delegated click and key listeners on `root`. They live as long as the page.
fn listen(root: &Element, shell: &Rc<Shell<DomMount>>) -> Result<(), String> {
    let on_click = {
        let shell = shell.clone();
        Closure::<dyn FnMut(Event)>::new(move |event: Event| {
            if let Some(id) = button_id(&event) {
                event.prevent_default();
                let next = shell.click(&id);
                follow(&shell, next);
            }
        })
    };
    let on_key = {
        let shell = shell.clone();
        Closure::<dyn FnMut(KeyboardEvent)>::new(move |event: KeyboardEvent| {
            if !matches!(event.key().as_str(), "Enter" | " ") || event.repeat() {
                return;
            }
            if let Some(id) = button_id(&event) {
                event.prevent_default();
                let next = shell.click(&id);
                follow(&shell, next);
            }
        })
    };
    root.add_event_listener_with_callback("click", on_click.as_ref().unchecked_ref())
        .map_err(|_| "cannot listen for clicks")?;
    root.add_event_listener_with_callback("keydown", on_key.as_ref().unchecked_ref())
        .map_err(|_| "cannot listen for keys")?;
    on_click.forget();
    on_key.forget();
    Ok(())
}

/// The `data-rweb-id` of the button the event happened in.
fn button_id(event: &Event) -> Option<String> {
    let target = event.target()?.dyn_into::<Element>().ok()?;
    let button = target
        .closest("[data-rweb-id][role=button]")
        .ok()
        .flatten()?;
    button.get_attribute("data-rweb-id")
}

/// Does what the shell asked: a full page load to a path, and tasks run on the event loop.
fn follow(shell: &Rc<Shell<DomMount>>, next: Next) {
    if let Some(path) = next.navigate
        && let Some(window) = web_sys::window()
        && window.location().assign(&path).is_ok()
    {
        return;
    }
    if let Some(tasks) = next.tasks {
        let shell = shell.clone();
        wasm_bindgen_futures::spawn_local(async move {
            let diagnostics = tasks.await;
            let next = shell.tasks_finished(diagnostics);
            follow(&shell, next);
        });
    }
}

/// The page's `<main>` as the shell's [`Mount`].
pub struct DomMount {
    document: Document,
    root: Element,
    notice: Option<Element>,
}

impl DomMount {
    fn build(
        &self,
        node: &DomNode,
        focus: Option<&str>,
        focused: &mut Option<Element>,
    ) -> Option<Node> {
        match node {
            DomNode::Text(t) => Some(self.document.create_text_node(t).into()),
            DomNode::Element(e) => {
                let el = self.document.create_element(e.tag).ok()?;
                for (name, value) in &e.attrs {
                    let _ = el.set_attribute(name, value);
                }
                if focus.is_some() && e.attr("data-rweb-id") == focus && focused.is_none() {
                    *focused = Some(el.clone());
                }
                for child in &e.children {
                    if let Some(c) = self.build(child, focus, focused) {
                        let _ = el.append_child(&c);
                    }
                }
                Some(el.into())
            }
        }
    }

    fn replace(&self, node: &DomNode) {
        // Keep keyboard focus on the element with the same id across renders.
        let focus = self
            .document
            .active_element()
            .filter(|a| self.root.contains(Some(a)))
            .and_then(|a| a.get_attribute("data-rweb-id"));
        let mut focused = None;
        let built = self.build(node, focus.as_deref(), &mut focused);
        self.root.set_text_content(None);
        if let Some(built) = built {
            let _ = self.root.append_child(&built);
        }
        if let Some(el) = focused.and_then(|e| e.dyn_into::<HtmlElement>().ok()) {
            let _ = el.focus();
        }
    }
}

impl Mount for DomMount {
    fn show_page(&mut self, page: &DomNode) {
        self.replace(page);
    }

    fn show_error(&mut self, message: &str) {
        self.replace(&dom::alert(message));
    }

    fn show_notice(&mut self, notice: Option<&str>) {
        match notice {
            None => {
                if let Some(n) = self.notice.take() {
                    n.remove();
                }
            }
            Some(text) => {
                if self.notice.is_none() {
                    let Ok(n) = self.document.create_element("div") else {
                        return;
                    };
                    let _ = n.set_attribute("class", "rweb-notice");
                    let _ = n.set_attribute("role", "status");
                    if let Some(parent) = self.root.parent_node() {
                        let _ = parent.insert_before(&n, Some(&self.root));
                    }
                    self.notice = Some(n);
                }
                if let Some(n) = &self.notice {
                    n.set_text_content(Some(text));
                }
            }
        }
    }
}
