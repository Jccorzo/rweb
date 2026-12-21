//! The entry point in the browser (wasm32 only): reads the page's boot data, starts the shell
//! on the runtime's `fetch` fetcher, and shows interactive pages in the page's `<main>`.
//!
//! Every DOM change goes through [`DomMount`], one call per change an accepted view batch makes
//! ([`crate::dom::replay`]), with `createElement`, `setAttribute`, `createTextNode`,
//! `insertBefore` and `remove`: page text never becomes markup, and elements keep their
//! identity (and focus) across renders. Clicks are delegated: one listener on `<main>` finds
//! the nearest element with a `data-rweb-node` and `role="button"` and sends its node id, and
//! Enter or Space on a focused one clicks it too.

use std::collections::HashMap;
use std::rc::Rc;

use rweb_runtime::web::WebFetcher;
use rweb_runtime::{DefaultEmbedder, Runtime, RuntimeLimits};
use rweb_view::NodeId;
use rweb_view::html;
use wasm_bindgen::JsCast;
use wasm_bindgen::prelude::*;
use web_sys::{Document, Element, Event, KeyboardEvent, Node};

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
        nodes: HashMap::new(),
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
            if let Some(node) = button_node(&event) {
                event.prevent_default();
                let next = shell.click_node(node);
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
            if let Some(node) = button_node(&event) {
                event.prevent_default();
                let next = shell.click_node(node);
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

/// The node of the button the event happened in (its `data-rweb-node`).
fn button_node(event: &Event) -> Option<NodeId> {
    let target = event.target()?.dyn_into::<Element>().ok()?;
    let button = target
        .closest("[data-rweb-node][role=button]")
        .ok()
        .flatten()?;
    NodeId::new(button.get_attribute("data-rweb-node")?.parse().ok()?)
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

/// The page's `<main>` as the shell's [`Mount`]: a map from node id to the DOM node built for
/// it.
pub struct DomMount {
    document: Document,
    root: Element,
    nodes: HashMap<NodeId, Node>,
    notice: Option<Element>,
}

impl DomMount {
    fn element(&self, node: NodeId) -> Option<&Element> {
        self.nodes.get(&node)?.dyn_ref::<Element>()
    }

    fn build(&self, node: &DomNode) -> Option<Node> {
        match node {
            DomNode::Text(t) => Some(self.document.create_text_node(t).into()),
            DomNode::Element(e) => {
                let el = self.document.create_element(e.tag).ok()?;
                for (name, value) in &e.attrs {
                    let _ = el.set_attribute(name, value);
                }
                for child in &e.children {
                    if let Some(c) = self.build(child) {
                        let _ = el.append_child(&c);
                    }
                }
                Some(el.into())
            }
        }
    }
}

impl Mount for DomMount {
    fn reset(&mut self) {
        self.nodes.clear();
        self.root.set_text_content(None);
    }

    fn create_element(&mut self, node: NodeId) {
        if let Ok(el) = self.document.create_element(html::TAG) {
            let _ = el.set_attribute(html::NODE_ATTRIBUTE, &node.to_string());
            self.nodes.insert(node, el.into());
        }
    }

    fn create_text(&mut self, node: NodeId, text: &str) {
        self.nodes
            .insert(node, self.document.create_text_node(text).into());
    }

    fn set_attribute(&mut self, node: NodeId, name: &'static str, value: &str) {
        if let Some(el) = self.element(node) {
            let _ = el.set_attribute(name, value);
        }
    }

    fn remove_attribute(&mut self, node: NodeId, name: &'static str) {
        if let Some(el) = self.element(node) {
            let _ = el.remove_attribute(name);
        }
    }

    fn set_text(&mut self, node: NodeId, text: &str) {
        if let Some(n) = self.nodes.get(&node) {
            n.set_text_content(Some(text));
        }
    }

    fn insert(&mut self, parent: NodeId, index: usize, child: NodeId) {
        let (Some(p), Some(c)) = (self.nodes.get(&parent), self.nodes.get(&child)) else {
            return;
        };
        if let Some(old) = c.parent_node() {
            let _ = old.remove_child(c);
        }
        let before = u32::try_from(index)
            .ok()
            .and_then(|i| p.child_nodes().item(i));
        let _ = p.insert_before(c, before.as_ref());
    }

    fn remove(&mut self, node: NodeId) {
        if let Some(n) = self.nodes.get(&node)
            && let Some(parent) = n.parent_node()
        {
            let _ = parent.remove_child(n);
        }
    }

    fn forget(&mut self, nodes: &[NodeId]) {
        for n in nodes {
            self.nodes.remove(n);
        }
    }

    fn set_root(&mut self, node: NodeId) {
        let Some(n) = self.nodes.get(&node) else {
            return;
        };
        self.root.set_text_content(None);
        let _ = self.root.append_child(n);
    }

    fn show_error(&mut self, message: &str) {
        self.nodes.clear();
        self.root.set_text_content(None);
        if let Some(built) = self.build(&dom::alert(message)) {
            let _ = self.root.append_child(&built);
        }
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
