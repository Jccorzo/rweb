//! The host side of the sandbox: the one table of host functions every backend registers, and
//! the trait a backend implements to tell host functions which tab a run belongs to.
//!
//! [`install`] is the only place host functions are registered. It is generic over the backend
//! and captures nothing, so the same builder fills the generic [`crate::tree`] backend's table
//! and the GPUI backend's (through hot-ui's host setup hook). What it registers is the whole
//! of what page code reaches beyond the interpreter's own built-ins; `docs/RUNTIME.md` lists it:
//!
//! - the document model and the 3D scene description, as builders over the SDK's own types
//!   (held as opaque values, so a page's `Document` reaches the embedder as the SDK value);
//! - server function calls (`::rweb::rpc::call`, which projected stubs make);
//! - the methods of capability values, each re-checking its grant at the call.
//!
//! It also holds the two allow-lists every engine the runtime makes is given, so that what page
//! code reaches does not depend on what a backend would answer: the `window` and `cx` methods
//! ([`context_method_allowed`]), and everything else outside the interpreter
//! ([`outside_item_allowed`]): the items [`install`] registers, the element constructors
//! ([`ELEMENT_CONSTRUCTORS`]) and the element methods ([`ELEMENT_METHODS`],
//! [`STYLE_METHODS`]).

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::{Rc, Weak};

use hot_ui::{
    ContextKind, Ctx, EnumFields, HostTable, HotVal, OutsideItem, RtVal, UiBackend, host_future,
};
use rweb::doc::{
    Alignment, CodeBlock, DocBlock, Document, ImageBlock, InlineSpan, ListBlock, TableBlock,
};
use rweb::scene::{
    Camera3d, Color, Light3d, Model3d, OrbitControls, Scene3dDesc, ShaderCanvas, shader_canvas_3d,
};
use rweb_protocol::Capability;
use rweb_protocol::cookie::SiteContext;

use crate::caps::{CapError, CapabilityHandle, Embedder, GrantTable, Use};
use crate::console::Console;
use crate::limits::RuntimeLimits;
use crate::nav::NavigationRequest;
use crate::transport::{
    Credentials, Fetcher, LocalFuture, Method, Request, TransferStats, read_body,
};

/// A tab's id, unique in its runtime.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct TabId(pub u64);

/// A page instance's id, unique in its tab.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct PageId(pub u64);

/// What every tab of a runtime shares: bounds, the network, the embedder, the grants and the
/// per-origin key-value stores.
pub struct Shared {
    /// The bounds.
    pub limits: RuntimeLimits,
    /// The network.
    pub fetcher: Rc<dyn Fetcher>,
    /// The embedder.
    pub embedder: Rc<dyn Embedder>,
    /// Every grant.
    pub grants: RefCell<GrantTable>,
    /// Key-value stores by origin.
    pub kv: RefCell<HashMap<String, KvStore>>,
}

impl Shared {
    /// Runs `f` on the grant table, then tells the embedder if the prompts changed (after the
    /// borrow ended, so the embedder may read the table).
    pub fn grants_do<R>(&self, f: impl FnOnce(&mut GrantTable) -> R) -> R {
        let (out, changed) = {
            let mut g = self.grants.borrow_mut();
            let out = f(&mut g);
            (out, g.take_changed())
        };
        if changed {
            self.embedder.prompts_changed();
        }
        out
    }
}

impl std::fmt::Debug for Shared {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Shared")
            .field("limits", &self.limits)
            .field("grants", &self.grants)
            .finish_non_exhaustive()
    }
}

/// One origin's key-value store, bounded in bytes.
#[derive(Clone, Debug, Default)]
pub struct KvStore {
    items: HashMap<String, String>,
    bytes: usize,
}

impl KvStore {
    /// The value of `key`.
    pub fn get(&self, key: &str) -> Option<&str> {
        self.items.get(key).map(String::as_str)
    }

    /// Sets `key`, failing when the store would go over `limit` bytes.
    pub fn set(&mut self, key: &str, value: &str, limit: usize) -> Result<(), String> {
        let old = self.items.get(key).map_or(0, |v| key.len() + v.len());
        let new = self.bytes - old + key.len() + value.len();
        if new > limit {
            return Err(format!("the store is limited to {limit} bytes"));
        }
        self.items.insert(key.to_owned(), value.to_owned());
        self.bytes = new;
        Ok(())
    }

    /// Removes `key`.
    pub fn remove(&mut self, key: &str) {
        if let Some(v) = self.items.remove(key) {
            self.bytes -= key.len() + v.len();
        }
    }
}

/// What the runtime offers host functions for server function calls: implemented by a tab, so
/// the call is encoded, sent, decoded and (on a `409`) upgraded against that tab's code.
pub trait RpcHost {
    /// Calls server function `name` from page `page` with argument tuple `args`; resolves to
    /// the value the stub returns (`Ok(..)` or `Err(RpcError)`), or to a message that fails
    /// the awaiting task.
    fn rpc_call(
        self: Rc<Self>,
        page: PageId,
        name: String,
        args: HotVal,
    ) -> LocalFuture<Result<HotVal, String>>;
}

/// A tab as host functions see it.
pub struct TabContext {
    /// The tab.
    pub tab: TabId,
    /// Its origin (`http://127.0.0.1:8080`).
    pub origin: String,
    /// What the runtime shares.
    pub shared: Rc<Shared>,
    /// The tab's transfer counters.
    pub stats: TransferStats,
    /// The page whose code is running (set by the tab around each run).
    pub page: Cell<Option<PageId>>,
    /// The tab, for server function calls.
    pub rpc: RefCell<Option<Weak<dyn RpcHost>>>,
    /// Navigations page code asked for with its `Navigator`, oldest first (at most
    /// [`MAX_NAVIGATION_REQUESTS`]; see [`crate::tab::TabHandle::take_navigation_requests`]).
    pub navigation_requests: RefCell<Vec<NavigationRequest>>,
    /// The tab's share of its origin's GPU memory budget (closed when the tab closes).
    pub gpu: rweb_3d::quota::GpuAccount,
    /// What page code printed (see [`crate::console`]).
    pub console: Rc<RefCell<Console>>,
}

impl std::fmt::Debug for TabContext {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TabContext")
            .field("tab", &self.tab)
            .field("origin", &self.origin)
            .finish_non_exhaustive()
    }
}

/// The most navigation requests a tab keeps until the embedder takes them (older ones go).
pub const MAX_NAVIGATION_REQUESTS: usize = 16;

/// A backend the runtime can run tabs on: it can say which tab a run belongs to.
pub trait TabBackend: UiBackend {
    /// The tab of the run `ctx` is part of, if any.
    fn tab_context(ctx: &mut Ctx<'_, Self>) -> Option<Rc<TabContext>>;
}

/// The methods of the app context (`cx`) page code may call: `cx.notify()`, `cx.spawn(..)` and,
/// in a task, `cx.update(..)`. Everything else a backend's context offers (executors and
/// timers, the clipboard, URL opening, file dialogs, windows, quitting) is refused at the call;
/// what page code may do beyond these goes through capabilities.
pub const APP_CONTEXT_METHODS: &[&str] = &["notify", "spawn", "update"];

/// The methods of the window (`window`) page code may call: `window.use_keyed_state(..)`.
pub const WINDOW_CONTEXT_METHODS: &[&str] = &["use_keyed_state"];

/// Whether page code may call `method` on the context `kind`: an allow-list
/// ([`APP_CONTEXT_METHODS`], [`WINDOW_CONTEXT_METHODS`]), the filter every engine of a tab has.
pub fn context_method_allowed(kind: ContextKind, method: &str) -> bool {
    match kind {
        ContextKind::App => APP_CONTEXT_METHODS.contains(&method),
        ContextKind::Window => WINDOW_CONTEXT_METHODS.contains(&method),
        _ => false,
    }
}

/// The path an SDK item stands for in page code, and the only path the host answers it at:
/// `rweb_sdk::<module>::<item>`, where `item` is a function (`shader_canvas_3d`), an
/// associated function (`Document::new`) or a constant (`Color::WHITE`). Page code reaches it
/// through the SDK's modules ([`crate::program::sdk_modules`]), which re-export the item's
/// first segment from there; so an item written under another module, another qualifier, or
/// with no import at all, names nothing.
pub fn host_path(module: &str, item: &str) -> String {
    debug_assert!(
        crate::program::SDK_MODULES
            .iter()
            .any(|m| m.name == module && m.host.contains(&item.split("::").next().unwrap_or(item))),
        "`{module}::{item}` is not in the SDK module table"
    );
    format!("{}::{module}::{item}", crate::program::HOST_CRATE)
}

/// Registers the function `item` of SDK module `module`, at [`host_path`] only.
fn sdk_fn<B: TabBackend>(
    t: &mut HostTable<B>,
    module: &str,
    item: &str,
    f: impl Fn(Vec<RtVal<B>>, &mut Ctx<'_, B>) -> Result<RtVal<B>, String> + 'static,
) {
    t.register_fn_exact(&host_path(module, item), f);
}

/// Registers the constant `item` of SDK module `module`, at [`host_path`] only.
fn sdk_const<B: TabBackend>(t: &mut HostTable<B>, module: &str, item: &str, value: HotVal) {
    t.register_const_exact(&host_path(module, item), value);
}

/// The element constructors every backend answers itself.
pub const ELEMENT_CONSTRUCTORS: &[&str] = &["div", "h_flex", "v_flex"];

/// The element constructor `path` names: one of [`ELEMENT_CONSTRUCTORS`] by its last segment,
/// whatever comes before it (`div`, `ui::div`), as the GPUI backend's own constructors
/// answer. The engine asks a backend only for a path nothing in it names.
pub fn element_constructor(path: &[String]) -> Option<&'static str> {
    let name = path.last()?;
    ELEMENT_CONSTRUCTORS.iter().copied().find(|c| c == name)
}

/// The element methods page code may call, besides the styles ([`STYLE_METHODS`]).
pub const ELEMENT_METHODS: &[&str] = &["id", "aria_label", "child", "children", "on_click"];

/// The style methods page code may call on an element. `bg`, `text_color` and `border_color`
/// take a color.
pub const STYLE_METHODS: &[&str] = &[
    "p_1",
    "p_2",
    "p_4",
    "px_2",
    "py_1",
    "gap_1",
    "gap_2",
    "gap_4",
    "flex",
    "flex_col",
    "flex_row",
    "flex_1",
    "size_full",
    "w_full",
    "h_full",
    "items_center",
    "justify_between",
    "justify_center",
    "text_sm",
    "text_lg",
    "text_xl",
    "font_bold",
    "border_1",
    "rounded_md",
    "bg",
    "text_color",
    "border_color",
    "cursor_pointer",
];

/// The element methods of headless test builds only: `.test_support()`, which makes an
/// element findable by the GPUI test harness.
#[cfg(feature = "gpui-test")]
const TEST_ELEMENT_METHODS: &[&str] = &["test_support"];
#[cfg(not(feature = "gpui-test"))]
const TEST_ELEMENT_METHODS: &[&str] = &[];

/// The methods the host answers on its own values, by the value's type: the builders of the
/// document model and of the scene description, and the methods of a capability (each checked
/// against the capability's own list, [`CAPABILITY_METHODS`], and its grant at the call).
pub const HOST_METHODS: &[(&str, &[&str])] = &[
    ("Document", &["title", "block", "blocks"]),
    ("CodeBlock", &["language"]),
    ("TableBlock", &["align", "row", "row_spans"]),
    ("ListBlock", &["item"]),
    ("ImageBlock", &["caption"]),
    ("Scene3dDesc", &["light", "model", "background", "shader"]),
    ("Camera3d", &["eye", "target", "up", "orbit"]),
    ("OrbitControls", &["distance", "pan", "auto_rotate"]),
    ("ShaderCanvas", &["param"]),
    (
        "Model3d",
        &[
            "translation",
            "rotation",
            "scale",
            "pickable",
            "cast_shadows",
        ],
    ),
    (
        "CapabilityHandle",
        &["get", "set", "remove", "go", "read", "write", "pick"],
    ),
];

/// The methods of [`HOST_METHODS`] for `type_name`.
fn host_methods(type_name: &str) -> Option<&'static [&'static str]> {
    HOST_METHODS
        .iter()
        .find(|(t, _)| *t == type_name)
        .map(|(_, methods)| *methods)
}

/// Registers the methods [`HOST_METHODS`] lists for `type_name`.
fn sdk_methods<B: TabBackend>(
    t: &mut HostTable<B>,
    type_name: &'static str,
    f: impl Fn(&HotVal, &str, Vec<RtVal<B>>, &mut Ctx<'_, B>) -> Result<Option<RtVal<B>>, String>
    + 'static,
) {
    let methods = host_methods(type_name)
        .unwrap_or_else(|| panic!("`{type_name}` is not in the host method table"));
    t.register_methods(type_name, methods, f);
}

/// Whether page code may reach `item`, something outside the interpreter that a backend or
/// its host table would answer: the filter every engine of a tab has. It is the sandbox
/// profile's one definition, the same on every backend:
///
/// - host functions and constants: the ones [`install`] registers, all under [`host_path`];
/// - host methods: [`HOST_METHODS`];
/// - backend functions: the element constructors ([`element_constructor`]);
/// - element methods: [`ELEMENT_METHODS`] and [`STYLE_METHODS`].
///
/// Nothing else: no other function, value, method, field or operator of the backend (GPUI's
/// bridge has styles, mouse, key and scroll handlers, lengths, durations and more) and nothing
/// else a host table holds (a widget kit's constructors and methods).
pub fn outside_item_allowed(item: OutsideItem<'_>) -> bool {
    let ours = |path: &[String]| {
        path.len() > 1
            && path
                .first()
                .is_some_and(|c| c == crate::program::HOST_CRATE)
    };
    match item {
        OutsideItem::Function {
            path,
            host_table: true,
        }
        | OutsideItem::Value {
            path,
            host_table: true,
        } => ours(path),
        OutsideItem::Function {
            path,
            host_table: false,
        } => element_constructor(path).is_some(),
        OutsideItem::ElementMethod(method) => {
            ELEMENT_METHODS.contains(&method)
                || STYLE_METHODS.contains(&method)
                || TEST_ELEMENT_METHODS.contains(&method)
        }
        OutsideItem::HostMethod { type_name, method } => {
            host_methods(type_name).is_some_and(|methods| methods.contains(&method))
        }
        _ => false,
    }
}

/// Registers every host function, constant and method page code may reach. The one table
/// builder; see the module documentation.
pub fn install<B: TabBackend>(table: &mut HostTable<B>) {
    install_doc(table);
    install_scene(table);
    install_caps(table);
    sdk_fn(table, "rpc", "call", |mut args, ctx| {
        if args.len() != 4 {
            return Err(
                "`rweb::rpc::call` takes a name, a schema, idempotence and arguments".into(),
            );
        }
        let tuple = data(
            args.pop().unwrap_or(RtVal::Data(HotVal::Unit)),
            "the arguments",
        )?;
        let name = string(&args[0], "the function name")?;
        let tab = B::tab_context(ctx).ok_or("server functions can only be called from a tab")?;
        let page = tab.page.get().ok_or("no page is running")?;
        let host = tab
            .rpc
            .borrow()
            .as_ref()
            .and_then(Weak::upgrade)
            .ok_or("the tab is closed")?;
        Ok(RtVal::Data(host_future(host.rpc_call(page, name, tuple))))
    });
}

fn install_doc<B: TabBackend>(t: &mut HostTable<B>) {
    sdk_fn(t, "doc", "Document::new", |_, _| Ok(op(Document::new())));
    sdk_fn(t, "doc", "DocBlock::heading", |a, _| {
        let level = int(arg(&a, 0)?, "the level")?.clamp(1, 6) as u8;
        Ok(op(DocBlock::heading(
            level,
            string(arg(&a, 1)?, "the text")?,
        )))
    });
    sdk_fn(t, "doc", "DocBlock::paragraph", |a, _| {
        Ok(op(DocBlock::paragraph(spans(arg(&a, 0)?)?)))
    });
    sdk_fn(t, "doc", "DocBlock::text", |a, _| {
        Ok(op(DocBlock::text(string(arg(&a, 0)?, "the text")?)))
    });
    sdk_fn(t, "doc", "DocBlock::quote", |a, _| {
        let blocks = list(arg(&a, 0)?, "the blocks")?
            .iter()
            .map(block)
            .collect::<Result<Vec<_>, _>>()?;
        Ok(op(DocBlock::quote(blocks)))
    });
    sdk_const(t, "doc", "DocBlock::Rule", HotVal::opaque(DocBlock::Rule));
    type SpanFn = fn(String) -> InlineSpan;
    let span_fns: [(&str, SpanFn); 4] = [
        ("InlineSpan::text", |s| InlineSpan::text(s)),
        ("InlineSpan::strong", |s| InlineSpan::strong(s)),
        ("InlineSpan::emphasis", |s| InlineSpan::emphasis(s)),
        ("InlineSpan::code", |s| InlineSpan::code(s)),
    ];
    for (name, f) in span_fns {
        sdk_fn(t, "doc", name, move |a, _| {
            Ok(op(f(string(arg(&a, 0)?, "the text")?)))
        });
    }
    sdk_fn(t, "doc", "InlineSpan::link", |a, _| {
        Ok(op(InlineSpan::link(
            string(arg(&a, 0)?, "the link target")?,
            string(arg(&a, 1)?, "the text")?,
        )))
    });
    sdk_const(
        t,
        "doc",
        "InlineSpan::LineBreak",
        HotVal::opaque(InlineSpan::LineBreak),
    );
    sdk_fn(t, "doc", "CodeBlock::new", |a, _| {
        Ok(op(CodeBlock::new(string(arg(&a, 0)?, "the code")?)))
    });
    sdk_fn(t, "doc", "TableBlock::new", |a, _| {
        Ok(op(TableBlock::new(strings(arg(&a, 0)?, "the header")?)))
    });
    sdk_fn(t, "doc", "ListBlock::bulleted", |a, _| {
        Ok(op(ListBlock::bulleted(strings(arg(&a, 0)?, "the items")?)))
    });
    sdk_fn(t, "doc", "ListBlock::numbered", |a, _| {
        Ok(op(ListBlock::numbered(strings(arg(&a, 0)?, "the items")?)))
    });
    sdk_fn(t, "doc", "ImageBlock::new", |a, _| {
        Ok(op(ImageBlock::new(
            string(arg(&a, 0)?, "the source")?,
            string(arg(&a, 1)?, "the alternative text")?,
        )))
    });
    for (name, value) in [
        ("Alignment::None", Alignment::None),
        ("Alignment::Left", Alignment::Left),
        ("Alignment::Center", Alignment::Center),
        ("Alignment::Right", Alignment::Right),
    ] {
        sdk_const(t, "doc", name, HotVal::opaque(value));
    }

    sdk_methods(t, "Document", |recv, m, a, _| {
        let Some(doc) = recv.downcast_opaque::<Document>() else {
            return Ok(None);
        };
        let doc = doc.clone();
        Ok(Some(op(match m {
            "title" => doc.title(string(arg(&a, 0)?, "the title")?),
            "block" => doc.block(block(&data_ref(arg(&a, 0)?, "the block")?)?),
            "blocks" => {
                let blocks = list(arg(&a, 0)?, "the blocks")?
                    .iter()
                    .map(block)
                    .collect::<Result<Vec<_>, _>>()?;
                doc.blocks(blocks)
            }
            _ => return Ok(None),
        })))
    });
    sdk_methods(t, "CodeBlock", |recv, m, a, _| {
        let Some(b) = recv.downcast_opaque::<CodeBlock>() else {
            return Ok(None);
        };
        match m {
            "language" => Ok(Some(op(b
                .clone()
                .language(string(arg(&a, 0)?, "the language")?)))),
            _ => Ok(None),
        }
    });
    sdk_methods(t, "TableBlock", |recv, m, a, _| {
        let Some(b) = recv.downcast_opaque::<TableBlock>() else {
            return Ok(None);
        };
        let b = b.clone();
        Ok(Some(op(match m {
            "align" => {
                let al = list(arg(&a, 0)?, "the alignments")?
                    .iter()
                    .map(|v| {
                        v.downcast_opaque::<Alignment>()
                            .copied()
                            .ok_or_else(|| format!("{} is not an `Alignment`", v.type_name()))
                    })
                    .collect::<Result<Vec<_>, _>>()?;
                b.align(al)
            }
            "row" => b.row(strings(arg(&a, 0)?, "the cells")?),
            "row_spans" => {
                let cells = list(arg(&a, 0)?, "the cells")?
                    .iter()
                    .map(spans_of)
                    .collect::<Result<Vec<_>, _>>()?;
                b.row_spans(cells)
            }
            _ => return Ok(None),
        })))
    });
    sdk_methods(t, "ListBlock", |recv, m, a, _| {
        let Some(b) = recv.downcast_opaque::<ListBlock>() else {
            return Ok(None);
        };
        match m {
            "item" => {
                let blocks = list(arg(&a, 0)?, "the blocks")?
                    .iter()
                    .map(block)
                    .collect::<Result<Vec<_>, _>>()?;
                Ok(Some(op(b.clone().item(blocks))))
            }
            _ => Ok(None),
        }
    });
    sdk_methods(t, "ImageBlock", |recv, m, a, _| {
        let Some(b) = recv.downcast_opaque::<ImageBlock>() else {
            return Ok(None);
        };
        match m {
            "caption" => Ok(Some(op(b
                .clone()
                .caption(string(arg(&a, 0)?, "the caption")?)))),
            _ => Ok(None),
        }
    });
}

fn install_scene<B: TabBackend>(t: &mut HostTable<B>) {
    sdk_fn(t, "scene", "Scene3dDesc::new", |a, _| {
        let camera = opaque::<Camera3d>(arg(&a, 0)?, "a `Camera3d`")?;
        Ok(op(Scene3dDesc::new(camera)))
    });
    sdk_fn(t, "scene", "Camera3d::perspective", |a, _| {
        Ok(op(Camera3d::perspective(float(
            arg(&a, 0)?,
            "the field of view",
        )?)))
    });
    sdk_fn(t, "scene", "Camera3d::orthographic", |a, _| {
        Ok(op(Camera3d::orthographic(float(
            arg(&a, 0)?,
            "the height",
        )?)))
    });
    sdk_fn(t, "scene", "Light3d::ambient", |a, _| {
        Ok(op(Light3d::ambient(
            opaque::<Color>(arg(&a, 0)?, "a `Color`")?,
            float(arg(&a, 1)?, "the intensity")?,
        )))
    });
    sdk_fn(t, "scene", "Light3d::directional", |a, _| {
        Ok(op(Light3d::directional(
            vec3(arg(&a, 0)?)?,
            opaque::<Color>(arg(&a, 1)?, "a `Color`")?,
            float(arg(&a, 2)?, "the intensity")?,
        )))
    });
    sdk_fn(t, "scene", "Light3d::point", |a, _| {
        Ok(op(Light3d::point(
            vec3(arg(&a, 0)?)?,
            opaque::<Color>(arg(&a, 1)?, "a `Color`")?,
            float(arg(&a, 2)?, "the intensity")?,
        )))
    });
    sdk_fn(t, "scene", "Model3d::new", |a, _| {
        Ok(op(Model3d::new(
            string(arg(&a, 0)?, "the id")?,
            string(arg(&a, 1)?, "the source")?,
        )))
    });
    sdk_fn(t, "scene", "Color::rgb", |a, _| {
        Ok(op(Color::rgb(
            float(arg(&a, 0)?, "red")?,
            float(arg(&a, 1)?, "green")?,
            float(arg(&a, 2)?, "blue")?,
        )))
    });
    sdk_fn(t, "scene", "Color::rgba", |a, _| {
        Ok(op(Color::rgba(
            float(arg(&a, 0)?, "red")?,
            float(arg(&a, 1)?, "green")?,
            float(arg(&a, 2)?, "blue")?,
            float(arg(&a, 3)?, "alpha")?,
        )))
    });
    sdk_fn(t, "scene", "OrbitControls::new", |_, _| {
        Ok(op(OrbitControls::default()))
    });
    sdk_fn(t, "scene", "OrbitControls::default", |_, _| {
        Ok(op(OrbitControls::default()))
    });
    sdk_fn(t, "scene", "ShaderCanvas::new", |a, _| {
        Ok(op(ShaderCanvas::new(string(
            arg(&a, 0)?,
            "the shader source",
        )?)))
    });
    sdk_fn(t, "scene", "shader_canvas_3d", |a, _| {
        Ok(op(shader_canvas_3d(string(
            arg(&a, 0)?,
            "the shader source",
        )?)))
    });
    sdk_const(t, "scene", "Color::WHITE", HotVal::opaque(Color::WHITE));
    sdk_const(t, "scene", "Color::BLACK", HotVal::opaque(Color::BLACK));

    sdk_methods(t, "Scene3dDesc", |recv, m, a, _| {
        let Some(s) = recv.downcast_opaque::<Scene3dDesc>() else {
            return Ok(None);
        };
        let s = s.clone();
        Ok(Some(op(match m {
            "light" => s.light(opaque::<Light3d>(arg(&a, 0)?, "a `Light3d`")?),
            "model" => s.model(opaque::<Model3d>(arg(&a, 0)?, "a `Model3d`")?),
            "background" => s.background(opaque::<Color>(arg(&a, 0)?, "a `Color`")?),
            "shader" => s.shader(opaque::<ShaderCanvas>(arg(&a, 0)?, "a `ShaderCanvas`")?),
            _ => return Ok(None),
        })))
    });
    sdk_methods(t, "Camera3d", |recv, m, a, _| {
        let Some(c) = recv.downcast_opaque::<Camera3d>() else {
            return Ok(None);
        };
        let c = *c;
        Ok(Some(op(match m {
            "eye" => c.eye(vec3(arg(&a, 0)?)?),
            "target" => c.target(vec3(arg(&a, 0)?)?),
            "up" => c.up(vec3(arg(&a, 0)?)?),
            "orbit" => c.orbit(opaque::<OrbitControls>(arg(&a, 0)?, "`OrbitControls`")?),
            _ => return Ok(None),
        })))
    });
    sdk_methods(t, "OrbitControls", |recv, m, a, _| {
        let Some(o) = recv.downcast_opaque::<OrbitControls>() else {
            return Ok(None);
        };
        let o = *o;
        Ok(Some(op(match m {
            "distance" => o.distance(
                float(arg(&a, 0)?, "the closest distance")?,
                float(arg(&a, 1)?, "the farthest distance")?,
            ),
            "pan" => o.pan(boolean(arg(&a, 0)?)?),
            "auto_rotate" => o.auto_rotate(float(arg(&a, 0)?, "the rotation speed")?),
            _ => return Ok(None),
        })))
    });
    sdk_methods(t, "ShaderCanvas", |recv, m, a, _| {
        let Some(c) = recv.downcast_opaque::<ShaderCanvas>() else {
            return Ok(None);
        };
        if m != "param" {
            return Ok(None);
        }
        let index = int(arg(&a, 0)?, "the parameter index")?;
        let index = usize::try_from(index)
            .ok()
            .filter(|i| *i < 4)
            .ok_or("a shader has parameters 0 to 3")?;
        let v = list(arg(&a, 1)?, "the parameter")?;
        let f: Vec<f32> = v
            .iter()
            .map(|x| {
                x.as_float()
                    .or_else(|| x.as_int().map(|i| i as f64))
                    .map(|f| f as f32)
                    .ok_or("a parameter holds numbers")
            })
            .collect::<Result<_, _>>()?;
        let value: [f32; 4] = f.try_into().map_err(|_| "a parameter is 4 numbers")?;
        Ok(Some(op(c.clone().param(index, value))))
    });
    sdk_methods(t, "Model3d", |recv, m, a, _| {
        let Some(md) = recv.downcast_opaque::<Model3d>() else {
            return Ok(None);
        };
        let md = md.clone();
        Ok(Some(op(match m {
            "translation" => md.translation(vec3(arg(&a, 0)?)?),
            "rotation" => {
                let v = list(arg(&a, 0)?, "the rotation")?;
                let q: Vec<f32> = v
                    .iter()
                    .map(|x| x.as_float().map(|f| f as f32).ok_or("a number"))
                    .collect::<Result<_, _>>()?;
                let q: [f32; 4] = q.try_into().map_err(|_| "a rotation is 4 numbers")?;
                md.rotation(q)
            }
            "scale" => md.scale(float(arg(&a, 0)?, "the scale")?),
            "pickable" => md.pickable(boolean(arg(&a, 0)?)?),
            "cast_shadows" => md.cast_shadows(boolean(arg(&a, 0)?)?),
            _ => return Ok(None),
        })))
    });
}

/// Method names of capability values, by capability.
pub const CAPABILITY_METHODS: &[(Capability, &[&str])] = &[
    (Capability::OriginHttp, &["get"]),
    (Capability::OriginKvStore, &["get", "set", "remove"]),
    (Capability::Navigator, &["go"]),
    (Capability::ClipboardRead, &["read"]),
    (Capability::ClipboardWrite, &["write"]),
    (Capability::FilePickerRead, &["pick"]),
    (Capability::CrossOriginHttp, &["get"]),
];

fn install_caps<B: TabBackend>(t: &mut HostTable<B>) {
    sdk_methods(t, "CapabilityHandle", |recv, m, a, ctx| {
        let Some(handle) = recv.downcast_opaque::<CapabilityHandle>() else {
            // A value of a page-declared type that happens to share the name.
            return Err(CapError::NotACapability(format!("a `{}`", recv.type_name())).to_string());
        };
        let cap = handle.capability();
        let known = CAPABILITY_METHODS
            .iter()
            .find(|(c, _)| *c == cap)
            .is_some_and(|(_, ms)| ms.contains(&m));
        if !known {
            return Err(format!("unknown method `.{m}()` on `{cap}`"));
        }
        let tab = B::tab_context(ctx).ok_or("capabilities can only be used in a tab")?;
        let op = CapOp::parse(cap, m, &a)?;
        // A request that is malformed (a URL that is not an allowed origin) fails as a
        // value before anything is asked.
        let target = match op.target() {
            Ok(t) => t,
            Err(e) => {
                let err = result_val(Err(HotVal::str(e)));
                return Ok(Some(RtVal::Data(host_future(async move { Ok(err) }))));
            }
        };
        let shared = tab.shared.clone();
        let check = shared.grants_do(|g| {
            g.check_use(
                &*shared.embedder,
                handle,
                cap,
                &tab.origin,
                tab.tab,
                target.as_deref(),
            )
        });
        let out = match check {
            Use::Allowed => op.run(&tab),
            Use::Refused(e) => refused(cap, e).map(|m| {
                let err = result_val(Err(HotVal::str(m)));
                if op.is_async() {
                    host_future(async move { Ok(err) })
                } else {
                    err
                }
            }),
            Use::Wait { prompt, grant } => {
                if !op.is_async() {
                    // `ClipboardWrite.write` returns at once: it cannot wait for the user.
                    return Ok(Some(RtVal::Data(result_val(Err(HotVal::str(
                        CapError::Pending(cap).to_string(),
                    ))))));
                }
                let handle = handle.clone();
                let tab = tab.clone();
                Ok(host_future(async move {
                    let answered = std::future::poll_fn(|cx| {
                        tab.shared
                            .grants
                            .borrow_mut()
                            .poll_answer(prompt, grant, cx)
                    })
                    .await;
                    if let Err(e) = answered {
                        return refused(cap, e).map(|m| result_val(Err(HotVal::str(m))));
                    }
                    // Checked again at the use: it may have been revoked meanwhile.
                    let shared = tab.shared.clone();
                    let again = shared.grants_do(|g| {
                        g.check_use(
                            &*shared.embedder,
                            &handle,
                            cap,
                            &tab.origin,
                            tab.tab,
                            target.as_deref(),
                        )
                    });
                    match again {
                        Use::Allowed => op.run_async(&tab).await,
                        Use::Refused(e) => refused(cap, e).map(|m| result_val(Err(HotVal::str(m)))),
                        Use::Wait { .. } => Ok(result_val(Err(HotVal::str(
                            CapError::Pending(cap).to_string(),
                        )))),
                    }
                }))
            }
        };
        out.map(|v| Some(RtVal::Data(v)))
    });
}

/// How a refusal reaches page code: a token that is not one, or of another kind, tab or
/// origin, fails the run (a diagnostic), and so does an ordinary capability revoked; a decision
/// of the user's (denied, revoked, not answered, dismissed, too many prompts) is the method's
/// `Err(..)` value, which page code handles.
fn refused(cap: Capability, e: CapError) -> Result<String, String> {
    match e {
        CapError::Revoked(_) if cap.is_elevated() => Ok(e.to_string()),
        CapError::Denied(_)
        | CapError::Pending(_)
        | CapError::Dismissed(_)
        | CapError::TooManyPrompts
        | CapError::BadRequest(_) => Ok(e.to_string()),
        other => Err(other.to_string()),
    }
}

/// One capability method call, with its arguments read (so it can wait for a prompt).
enum CapOp {
    OriginGet(String),
    CrossGet(String, Result<String, String>),
    KvGet(String),
    KvSet(String, String),
    KvRemove(String),
    Go(String),
    ClipboardRead,
    ClipboardWrite(String),
    Pick,
}

impl CapOp {
    fn parse<B: UiBackend>(cap: Capability, method: &str, a: &[RtVal<B>]) -> Result<Self, String> {
        Ok(match (cap, method) {
            (Capability::OriginHttp, "get") => Self::OriginGet(string(arg(a, 0)?, "the path")?),
            (Capability::CrossOriginHttp, "get") => {
                let url = string(arg(a, 0)?, "the URL")?;
                let origin = crate::nav::parse_url(&url)
                    .map_err(|e| e.to_string())
                    .and_then(|u| {
                        if u.scheme == "http" && !u.is_loopback() {
                            Err(format!(
                                "`{url}` is plain HTTP; cross-origin requests need https (or http to this machine)"
                            ))
                        } else {
                            Ok(u.origin())
                        }
                    });
                Self::CrossGet(url, origin)
            }
            (Capability::OriginKvStore, "get") => Self::KvGet(string(arg(a, 0)?, "the key")?),
            (Capability::OriginKvStore, "set") => Self::KvSet(
                string(arg(a, 0)?, "the key")?,
                string(arg(a, 1)?, "the value")?,
            ),
            (Capability::OriginKvStore, "remove") => Self::KvRemove(string(arg(a, 0)?, "the key")?),
            (Capability::Navigator, "go") => Self::Go(string(arg(a, 0)?, "the target")?),
            (Capability::ClipboardRead, "read") => Self::ClipboardRead,
            (Capability::ClipboardWrite, "write") => {
                Self::ClipboardWrite(string(arg(a, 0)?, "the text")?)
            }
            (Capability::FilePickerRead, "pick") => Self::Pick,
            _ => return Err(format!("unknown method `.{method}()` on `{cap}`")),
        })
    }

    /// The other origin a cross-origin request reaches, or why its URL is refused.
    fn target(&self) -> Result<Option<String>, String> {
        match self {
            Self::CrossGet(_, origin) => origin.clone().map(Some),
            _ => Ok(None),
        }
    }

    fn is_async(&self) -> bool {
        matches!(
            self,
            Self::OriginGet(_) | Self::CrossGet(..) | Self::ClipboardRead | Self::Pick
        )
    }

    /// Runs it now: synchronous methods return their value, asynchronous ones a host future.
    fn run(self, tab: &Rc<TabContext>) -> Result<HotVal, String> {
        if self.is_async() {
            let tab = tab.clone();
            return Ok(host_future(async move { self.run_async(&tab).await }));
        }
        let shared = &tab.shared;
        Ok(match self {
            Self::KvGet(key) => {
                let kv = shared.kv.borrow();
                match kv.get(&tab.origin).and_then(|s| s.get(&key)) {
                    Some(v) => HotVal::some(HotVal::str(v)),
                    None => HotVal::none(),
                }
            }
            Self::KvSet(key, value) => {
                let mut kv = shared.kv.borrow_mut();
                let store = kv.entry(tab.origin.clone()).or_default();
                result_val(
                    store
                        .set(&key, &value, shared.limits.max_kv_bytes)
                        .map(|_| HotVal::Unit)
                        .map_err(HotVal::str),
                )
            }
            Self::KvRemove(key) => {
                if let Some(s) = shared.kv.borrow_mut().get_mut(&tab.origin) {
                    s.remove(&key);
                }
                HotVal::Unit
            }
            Self::Go(target) => {
                // Checked now (scheme, host, hostile text); resolved against the page when the
                // embedder takes it, and dropped if the page is no longer shown by then.
                if let Err(e) = crate::nav::resolve(&tab.origin, "/", &target) {
                    return Ok(result_val(Err(HotVal::str(e.to_string()))));
                }
                let mut q = tab.navigation_requests.borrow_mut();
                if q.len() >= MAX_NAVIGATION_REQUESTS {
                    q.remove(0);
                }
                q.push(NavigationRequest {
                    page: tab.page.get(),
                    target,
                });
                result_val(Ok(HotVal::Unit))
            }
            Self::ClipboardWrite(text) => result_val(
                shared
                    .embedder
                    .clipboard_write(&text)
                    .map(|_| HotVal::Unit)
                    .map_err(HotVal::str),
            ),
            Self::OriginGet(_) | Self::CrossGet(..) | Self::ClipboardRead | Self::Pick => {
                unreachable!("asynchronous methods return above")
            }
        })
    }

    /// Runs an asynchronous method to its value.
    async fn run_async(self, tab: &Rc<TabContext>) -> Result<HotVal, String> {
        let shared = tab.shared.clone();
        match self {
            Self::OriginGet(target) => {
                if !target.starts_with('/') || target.starts_with("//") {
                    return Ok(result_val(Err(HotVal::str(format!(
                        "`{target}` is not a path on this page's origin"
                    )))));
                }
                let url = format!("{}{target}", tab.origin);
                let credentials = Credentials::Include(SiteContext::SameSite);
                Ok(http_get(&shared, tab, url, credentials).await)
            }
            // Another origin's requests carry no cookies, and its cookies are not kept.
            Self::CrossGet(url, _) => Ok(http_get(&shared, tab, url, Credentials::Omit).await),
            Self::ClipboardRead => {
                let out = shared.embedder.clipboard_read().await;
                Ok(result_val(out.map(HotVal::str).map_err(HotVal::str)))
            }
            Self::Pick => {
                let out = shared.embedder.pick_file().await;
                Ok(result_val(
                    out.map(|f| match f {
                        Some((name, text)) => {
                            HotVal::some(HotVal::tuple(vec![HotVal::str(name), HotVal::str(text)]))
                        }
                        None => HotVal::none(),
                    })
                    .map_err(HotVal::str),
                ))
            }
            other => other.run(tab),
        }
    }
}

/// A `GET` for a capability: `200` only, the body as UTF-8 text within the response bound. The
/// page gets the body and nothing else: no status line, no headers, no cookies.
async fn http_get(
    shared: &Rc<Shared>,
    tab: &Rc<TabContext>,
    url: String,
    credentials: Credentials,
) -> HotVal {
    let stats = tab.stats.clone();
    let response = shared
        .fetcher
        .fetch(Request {
            method: Method::Get,
            url,
            headers: Vec::new(),
            body: Vec::new(),
            credentials,
        })
        .await;
    let out = match response {
        Err(e) => Err(e.0),
        Ok(mut r) if r.status == 200 => {
            match read_body(
                &mut r.body,
                shared.limits.max_rpc_response_bytes,
                "a response",
                &stats,
            )
            .await
            {
                Ok(b) => String::from_utf8(b).map_err(|_| "the body is not UTF-8".into()),
                Err(e) => Err(e.to_string()),
            }
        }
        Ok(r) => Err(format!("the server answered {}", r.status)),
    };
    result_val(out.map(HotVal::str).map_err(HotVal::str))
}

/// `Ok(v)` or `Err(e)` as the interpreter represents a `Result`.
pub fn result_val(r: Result<HotVal, HotVal>) -> HotVal {
    let (variant, v) = match r {
        Ok(v) => ("Ok", v),
        Err(e) => ("Err", e),
    };
    HotVal::Enum {
        ty: Rc::from("Result"),
        variant: Rc::from(variant),
        fields: EnumFields::Tuple(vec![v]),
    }
}

fn op<B: UiBackend, T: Clone + 'static>(v: T) -> RtVal<B> {
    RtVal::Data(HotVal::opaque(v))
}

fn arg<B: UiBackend>(a: &[RtVal<B>], i: usize) -> Result<&RtVal<B>, String> {
    a.get(i)
        .ok_or_else(|| format!("argument {} is missing", i + 1))
}

fn data<B: UiBackend>(v: RtVal<B>, what: &str) -> Result<HotVal, String> {
    v.into_hot()
        .map_err(|o| format!("{what} must be plain data, not {}", o.kind_name()))
}

fn data_ref<B: UiBackend>(v: &RtVal<B>, what: &str) -> Result<HotVal, String> {
    v.as_hot()
        .cloned()
        .ok_or_else(|| format!("{what} must be plain data, not {}", v.kind_name()))
}

fn string<B: UiBackend>(v: &RtVal<B>, what: &str) -> Result<String, String> {
    match v.as_hot() {
        Some(HotVal::Str(s)) => Ok(s.to_string()),
        Some(other) => Err(format!("{what} must be text, not {}", other.type_name())),
        None => Err(format!("{what} must be text, not {}", v.kind_name())),
    }
}

fn int<B: UiBackend>(v: &RtVal<B>, what: &str) -> Result<i64, String> {
    v.as_hot()
        .and_then(HotVal::as_int)
        .ok_or_else(|| format!("{what} must be an integer"))
}

fn float<B: UiBackend>(v: &RtVal<B>, what: &str) -> Result<f32, String> {
    v.as_hot()
        .and_then(|h| h.as_float().or_else(|| h.as_int().map(|i| i as f64)))
        .map(|f| f as f32)
        .ok_or_else(|| format!("{what} must be a number"))
}

fn boolean<B: UiBackend>(v: &RtVal<B>) -> Result<bool, String> {
    v.as_hot()
        .and_then(HotVal::as_bool)
        .ok_or_else(|| "expected a `bool`".to_owned())
}

fn vec3<B: UiBackend>(v: &RtVal<B>) -> Result<[f32; 3], String> {
    let items = list(v, "a vector")?;
    let f: Vec<f32> = items
        .iter()
        .map(|x| {
            x.as_float()
                .or_else(|| x.as_int().map(|i| i as f64))
                .map(|f| f as f32)
                .ok_or("a vector holds numbers")
        })
        .collect::<Result<_, _>>()?;
    f.try_into().map_err(|_| "a vector is 3 numbers".to_owned())
}

fn list<B: UiBackend>(v: &RtVal<B>, what: &str) -> Result<Vec<HotVal>, String> {
    match v.as_hot() {
        Some(HotVal::List(items)) => Ok(items.to_vec()),
        Some(HotVal::Tuple(items)) => Ok(items.to_vec()),
        _ => Err(format!("{what} must be a list")),
    }
}

fn strings<B: UiBackend>(v: &RtVal<B>, what: &str) -> Result<Vec<String>, String> {
    list(v, what)?
        .into_iter()
        .map(|i| match i {
            HotVal::Str(s) => Ok(s.to_string()),
            other => Err(format!("{what} must be text, not {}", other.type_name())),
        })
        .collect()
}

fn opaque<T: Clone + 'static>(v: &RtVal<impl UiBackend>, what: &str) -> Result<T, String> {
    v.as_hot()
        .and_then(|h| h.downcast_opaque::<T>())
        .cloned()
        .ok_or_else(|| format!("expected {what}"))
}

fn span_of(v: &HotVal) -> Result<InlineSpan, String> {
    match v {
        HotVal::Str(s) => Ok(InlineSpan::text(s.to_string())),
        other => other
            .downcast_opaque::<InlineSpan>()
            .cloned()
            .ok_or_else(|| format!("{} is not an `InlineSpan`", other.type_name())),
    }
}

fn spans_of(v: &HotVal) -> Result<Vec<InlineSpan>, String> {
    match v {
        HotVal::List(items) => items.iter().map(span_of).collect(),
        other => Err(format!("{} is not a list of spans", other.type_name())),
    }
}

fn spans<B: UiBackend>(v: &RtVal<B>) -> Result<Vec<InlineSpan>, String> {
    list(v, "the spans")?.iter().map(span_of).collect()
}

/// A block from any value `.block(..)` accepts: a `DocBlock`, or a code, table, list or image
/// block (what `From` converts natively; the interpreter's `.into()` keeps the value as is).
fn block(v: &HotVal) -> Result<DocBlock, String> {
    if let Some(b) = v.downcast_opaque::<DocBlock>() {
        return Ok(b.clone());
    }
    if let Some(b) = v.downcast_opaque::<TableBlock>() {
        return Ok(b.clone().into());
    }
    if let Some(b) = v.downcast_opaque::<CodeBlock>() {
        return Ok(b.clone().into());
    }
    if let Some(b) = v.downcast_opaque::<ListBlock>() {
        return Ok(b.clone().into());
    }
    if let Some(b) = v.downcast_opaque::<ImageBlock>() {
        return Ok(b.clone().into());
    }
    Err(format!("{} is not a document block", v.type_name()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tree::TreeBackend;

    fn segments(path: &str) -> Vec<String> {
        path.split("::").map(str::to_owned).collect()
    }

    /// What [`install`] registers and what the profile allows are the same set: a function
    /// registered outside [`host_path`], or a method outside [`HOST_METHODS`], would be in the
    /// table and refused to every page.
    #[test]
    fn the_profile_allows_what_the_table_holds_and_no_other_host_item() {
        let backend = TreeBackend::new();
        let table = backend.host();
        let functions = table.function_names();
        assert!(!functions.is_empty());
        for path in &functions {
            assert!(
                outside_item_allowed(OutsideItem::Function {
                    path: &segments(path),
                    host_table: true,
                }),
                "`{path}` is registered and not in the profile"
            );
        }
        let mut listed: Vec<&str> = HOST_METHODS
            .iter()
            .flat_map(|(_, methods)| methods.iter().copied())
            .collect();
        listed.sort_unstable();
        listed.dedup();
        let mut registered = table.method_names().to_vec();
        registered.sort_unstable();
        registered.dedup();
        assert_eq!(registered, listed);

        // A host table can hold more than the runtime's items (a widget kit's, on the GPUI
        // backend): none of it is in the profile.
        for path in [
            "Button::new",
            "kit::Button::new",
            "rweb_sdk",
            "rweb::doc::Document::new",
        ] {
            for host_table in [true, false] {
                assert!(
                    !outside_item_allowed(OutsideItem::Function {
                        path: &segments(path),
                        host_table,
                    }),
                    "{path}"
                );
                assert!(
                    !outside_item_allowed(OutsideItem::Value {
                        path: &segments(path),
                        host_table,
                    }),
                    "{path}"
                );
            }
        }
        assert!(!outside_item_allowed(OutsideItem::HostMethod {
            type_name: "Button",
            method: "label",
        }));
        assert!(!outside_item_allowed(OutsideItem::HostMethod {
            type_name: "Document",
            method: "language",
        }));
        assert!(!outside_item_allowed(OutsideItem::ValueMethod {
            type_name: "Pixels",
            method: "as_f32",
        }));
        assert!(!outside_item_allowed(OutsideItem::Field {
            type_name: "ClickEvent",
            field: "position",
        }));
    }

    /// The element methods the profile allows are the ones the tree backend answers, so a page
    /// that renders on one backend renders on the other.
    #[test]
    fn the_profile_allows_the_element_methods_the_tree_backend_answers() {
        let backend = TreeBackend::new();
        let known = backend.known_methods();
        assert!(known.len() > ELEMENT_METHODS.len());
        for method in &known {
            assert!(
                outside_item_allowed(OutsideItem::ElementMethod(method)),
                "{method}"
            );
        }
        for method in ["hover", "occlude", "on_mouse_down", "absolute", "tooltip"] {
            assert!(!known.contains(&method));
            assert!(!outside_item_allowed(OutsideItem::ElementMethod(method)));
        }
        for constructor in ELEMENT_CONSTRUCTORS {
            assert!(outside_item_allowed(OutsideItem::Function {
                path: &segments(constructor),
                host_table: false,
            }));
        }
        for function in ["px", "rems", "Duration::from_secs", "SharedString::from"] {
            assert!(!outside_item_allowed(OutsideItem::Function {
                path: &segments(function),
                host_table: false,
            }));
        }
    }
}
