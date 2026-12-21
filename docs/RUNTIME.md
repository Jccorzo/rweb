# The client runtime

`crates/rweb-runtime` is a browser tab without a window: it fetches a page's frame stream,
assembles and verifies its code, compiles it on a sandboxed `hot-ui` engine, decodes its props,
runs it, and carries its server function calls. A runtime made `without_interpreter` (the
desktop browser's) does none of the code's part: it draws document and scene pages from their
data and holds an interactive page for the embedder's guest (below). It is generic over the `hot-ui` backend trait
and has no GPUI, tokio, threads or clocks in its core, so it builds for
`wasm32-unknown-unknown`. Everything outside the computation comes in through small traits:

| Trait | What it provides | Implementations |
|---|---|---|
| `transport::Fetcher` | one HTTP exchange, the body as a stream of chunks | `native::NativeFetcher` (feature `native`: hyper, tokio and rustls; HTTPS over HTTP/2 or HTTP/1.1, plain HTTP to loopback only, an optional cookie jar; see below), `web::WebFetcher` (feature `web`, wasm32 only: the browser's `fetch`), test fetchers |
| `cache::CacheStore` | persistence for verified items and their order of use | `cache::MemoryStore`, `cache::disk::DiskStore` (not on wasm32) |
| `caps::Embedder` | permission decisions, the clipboard, the file picker | `caps::DefaultEmbedder` (ordinary capabilities allowed, elevated denied without a prompt, services unavailable) |
| `bridge::TabBackend` | which tab a running call belongs to | `tree::TreeBackend` (headless), `gpui::GpuiBackend` (feature `gpui`) |
| `guest::GuestEngine` (with `GuestModule`, `GuestInstance`; defined in `rweb-host` and re-exported) | compiling and running a guest page's WebAssembly module | `rweb_guest::WasmtimeEngine` (crate `rweb-guest`, native only), the wasm shell's web engine (the browser's WebAssembly in a worker), test engines |

Futures are plain `Future`s polled by whatever executor the embedder has; nothing in the core
spawns.

## Loading a page

`TabHandle::navigate(path)` sends `GET path` with `Accept: application/x-rweb-frame`,
`X-Rweb-Mode: full` and the cache digest of the origin's symbol cache in `X-Rweb-Cache`, then
decodes the stream as it arrives:

1. The route header. If the stream bundles no code, compilation starts at once.
2. The code bundle: decompressed with a pure-Rust zstd decoder to exactly its declared length,
   each item checked against its hash, inserted into the cache. Every item the header lists that
   neither the bundle nor the cache holds is fetched from `/_rweb/sym/<hash>` (deduplicated, at
   most `max_symbol_fetches` items of at most `max_symbol_bytes` each, each verified and UTF-8).
   The modules are assembled in manifest order and compiled while the props are still on their
   way.
3. The props, decoded against the page's props type; route values converted to their parameter
   types; capabilities obtained (see below).

A `GUEST_MODULE` frame at the head of the stream (`docs/PROTOCOL.md`, section 4.7) is kept
for the load in flight and handed to the embedder as soon as it arrives
(`TabHandle::announced_module`, `TabInstance::announced_module`), so it can fetch and compile
the module while the rest of the stream arrives; the tab never runs it. In a runtime without a
guest engine, the frame changes nothing: the page loads and runs interpreted exactly as
without it, with the module kept on the page (`LoadedPage::guest`).

In a runtime with a guest engine, a load whose stream announced a module does not compile the
code (in a runtime that interprets, its items still go into the symbol cache, verified, so the
next request's digest lists them). When the `GUEST_INPUT` frame and the props have arrived, the
tab moves to `Held` (`TabState::Held`, a `HeldPage`: the path, the route header, the module,
its input and the page's first frame; neither the code nor the props), with a page id reserved
and a history entry recorded: the embedder's guest draws the page, and the tab's own part of
it ends there. A stream that announced a module but sent no input is compiled at once in a
runtime that interprets. Going back to a held page loads it again. `TabHandle::announced_module`
also resolves with the held page's module, for an embedder that comes to it after the whole
stream arrived.

**Without an interpreter.** `Runtime::without_interpreter` makes a runtime that never
interprets a page's code. A full stream's code bundle (and any deferred code) is dropped as it
comes (`StreamItem::CodeDropped`): never decompressed, verified, cached, completed from the
symbol endpoint or compiled, and not counted in the tab's memory; no symbol cache store is
opened. A page whose stream announces a module, with its input, to a runtime with a guest
engine is held as above. Every other interactive page fails with `TabError::NoGuest`: the
stream announced no module (`NotOffered`), announced it without its input (`NoInput`), or the
runtime has no engine (`NoEngine`); nothing of its code is fetched or held. Document and scene
pages come as their data (`with_page_data`). The skew upgrade below never happens in such a
runtime: its pages call server functions only from a guest, whose `409` is answered `stale`.
`TabHandle::open_with_props` (a code-only request with the caller's props) still interprets
what it asks for.

A runtime with a guest engine lists, on every full page request, the guest modules of the
tab's origin it holds (`X-Rweb-Guests`, `docs/PROTOCOL.md` section 2; `cache::kept`, below).
When the announcement says the module's bytes follow (`GuestBytes::Stream`), the tab goes on
reading the stream after it held the page, for the `GUEST_BYTES_ZSTD` frame, its last. Where
those bytes stand is one record of the navigation that brought them, moved in one place
(`TabInstance::move_bytes`): expected, arrived, handed out once (`TabHandle::streamed_module`,
still compressed and unchecked), or gone when the stream ended, failed or was cut without
them, a newer navigation began or the tab closed. A newer navigation's announcement replaces
the record, so an older stream's bytes never land on a newer one, and its reader is told
`None`. The bytes are checked by `Runtime::accept_streamed_module` as a fetch checks a module:
the announced size within the module limit, a payload that decompresses to exactly that size,
bytes that hash to the announced hash; then they are held as a fetched module is.

A `FIRST_FRAME_ZSTD` frame (`docs/PROTOCOL.md`, section 4.8) after the code is decompressed
under the reader's limits and, in a runtime with a guest engine and a stream that announced a
module, kept for the load in flight with the page id reserved then (`tab::FirstFrame`; the
held page keeps that id and the frame, `HeldPage::frame`). The embedder gets it as soon as it
arrives (`TabHandle::first_frame`, which is about the navigation in flight when first polled
and resolves `None` once that one is overtaken; `TabInstance::first_frame`). The tab never
applies it. Any other tab ignores it.

A wrong hash, a malformed stream, a non-UTF-8 item or a server error never puts anything in the
cache that was not verified; a server error after the code keeps the verified code cached.

The fetcher follows redirects to the same origin and says where they ended
(`Response::url`). The page is kept under that path: its route values, its history entry and
the base its links resolve against come from where the redirects ended, not from what was
requested. An answer from another origin is an error.

Two answers are not the tab's to show, and fail the navigation with a typed error the embedder
acts on: an answer that is not a frame stream (`TabError::NotFrames`, with the URL and the
`Content-Type`; nothing of the body is read), which a browser may show some other way (an HTML
page in a web surface), and a redirect to another origin (`TabError::Redirected`, with the
status and the `Location`), which a browser may follow by opening the tab on that origin.
`TabHandle::withdraw` takes such a failure back when the embedder took the answer elsewhere:
the tab shows its last good page again.

`TabHandle::navigate_as(path, site)` says who started the navigation (see
[Cookies](#cookies)); `navigate`, `reload`, `back` and `forward` are the user's or the same
site's.

Each loaded page records where its code items came from (`LoadedPage::cache`, a
`cache::CacheStats`): items the cache held (`hits`, and their source bytes `hit_bytes`), items
the stream bundled and items fetched from `/_rweb/sym/`, each distinct item counted once.

## The symbol cache

The runtime keeps one `SymbolCache` per origin (`Runtime::cache`), made at the origin's first
use. `SymbolCache::insert` is the only way in and verifies every item's hash; the cache digest
of a request is built from what the cache holds, most recently used first. The cache alone
decides eviction: least recently used unpinned items go when an insert passes the budget or
tab memory pressure trims it, and the items of a live page are pinned.

By default the caches live in memory. `Runtime::with_cache_dir(root)` keeps them on disk
(`Runtime::with_cache_stores` takes any `cache::StoreFactory`); `Runtime::cache_persistence`
says, per origin, whether its cache is in memory, persistent, set by the embedder, or in memory
because its directory could not be created or read (with the reason, for the embedder to
show). The store on disk (`cache::disk::DiskStore`):

- **Layout**: `<root>/v1/<partition>/<hh>/<hash>`, one file per item holding exactly its UTF-8
  source, named by its 64-hex hash and fanned out by the hash's first two digits. `v1` names
  the layout, so a later one never misreads it. Other files are ignored.
- **Reads** check the size first (nothing over the cache budget is read), then that the bytes
  are UTF-8 and hash to the name. A corrupt, truncated, oversized, non-UTF-8 or misnamed file is
  a miss and is removed; a directory or link in its place is a miss and left alone. No file on
  disk makes the runtime fail or panic. The cache verifies every loaded item again.
- **Writes** go to a temporary file in the same directory, renamed over the name: a reader sees
  a whole file or none. Temporary files a crash left are removed when they are a minute old.
- **The order of use** is each file's modification time: set when the item is written and on
  every use, from the system clock made strictly increasing within a process. A cache over the
  store loads its items least recently used first, so its order in memory is the order on
  disk; whatever the cache evicts, the store removes. The store never decides what to keep.
- **The budget**: each process keeps at most the budget per origin. Two processes sharing the
  directory may leave up to the sum of theirs on disk; the next cache opened over the partition
  loads it oldest first and evicts back to the budget as it loads, by the same decision.
- **Two processes** are safe: writers of the same item write the same bytes, a file the other
  process removed is a miss (and is written again at this process's next use of the item, if
  it still holds it), and there is no shared mutable file, so no lock and no lost update.
- **Partitions**: each origin's cache reads and writes only its own partition, so the digest
  sent to an origin is built from that origin's items alone and cannot tell it what other sites
  the user visited; an item two origins use is fetched and stored once per origin. The
  partition name is 32 hex digits of a BLAKE3 key derivation of the origin under a fixed
  context, so the directory does not show the origins in clear text.

**Pages drawn from data.** A runtime built with `Runtime::with_page_data(kinds)` (the desktop
browser passes `DataKinds::ALL`) says in every full page request which kinds of page it draws
from their value (`X-Rweb-Data: document, scene`, `docs/PROTOCOL.md` section 4.9). A server
that answers with a `PAGE_DATA` stream sends the route header and then the page's `Document`
or `Scene3dDesc`: the tab keeps the decoded value as the page (`tab::DataPage`, next to loaded
pages in the tab's pages) and shows it as `PageOutput::Document` or `PageOutput::Scene`, as a
page that ran would. Nothing is fetched from the symbol endpoint, nothing enters the cache,
nothing is compiled or run, and a data page has no engine, props or capabilities. Its encoded
size counts as the shown page's props in the memory account, and as history when it is not
shown. Back, forward and reload work as for any page; a server that does not know the header
sends the code as before, and the page runs. The value is decoded with the SDK's bounded
decoder (`rweb::data`); a frame that does not decode, a data frame outside a page-data stream,
a page-data header that bundles code, and a page-data answer to a code-only request are load
errors. Without `with_page_data` the runtime sends no header and loads every page as before.

`TabHandle::open_with_props(path, props)` starts a page from props the embedder already has
(the wasm shell used to start pages this way; it now runs guest modules, `docs/WEB.md`). It sends
`X-Rweb-Mode: code`, so the stream carries the route header and code but no props, and the
load goes through the same states and navigation guard as `navigate`, with `props` decoded at
the end exactly as a stream's props would be: props that do not decode are a props error, a
stream that carries props anyway is a load error, and a newer navigation drops it.

`web::WebFetcher` (feature `web`; on other targets the feature adds nothing) sends each request
with the global `fetch` of the page or worker it runs in, and reads the body through the
response's stream reader one chunk at a time, so the frame decoder sees the code before the
loader on the server has finished. A rejected `fetch`, a failed read or a missing global is a
`FetchError`; dropping the body cancels the reader.

## The tab state machine

One enum (`tab::TabState`) and one transition function (`TabInstance::apply`), the only place
the state changes. Every navigation gets a new `NavId`; an event from any other navigation is
dropped, so a late response of an older navigation never replaces a newer page.

```text
             Navigate                Header              Compiled
  (any) ─────────────────▶ Fetching ────────▶ Compiling ─────────▶ AwaitingProps
                              │                   │                     │ PropsReady
                              │ LoadFailed / Cancel                     ▼
                              └──────────────────┴──────────▶ Failed / Ready ◀── Restore (back, forward)
                                                                        │  ▲
                                         RenderStarted                  ▼  │ RenderFinished(Ok)
                                                                    Rendering
                                                                        │ RenderFinished(Err)
                                                                        ▼
                                                                      Failed
          Ready / Failed(with a page) ── UpgradeStarted ──▶ Upgrading ── UpgradeFinished ──▶ Ready / Failed
          Fetching ── DataHeader ──▶ AwaitingData ── DataReady ──▶ Ready (a page drawn from data;
                                          LoadFailed / Cancel ──▶ Failed / the last good page)
          (any) ── OutOfMemory ──▶ Failed (no page)          (any) ── Close ──▶ Closed (drops every event)
          Failed(NotFrames | Redirected) ── Withdraw ──▶ Ready (the last good page) / Idle
```

Every state but `Idle` and `Closed` carries the last page that rendered (`last_good`). A failed
load, compile or render shows that page with a banner and the diagnostic; a failure with no
earlier page is an error page. `Cancel` returns to the last good page. History keeps at most
`max_history` entries; back and forward restore a kept page without a request, or load it again
if memory pressure dropped it.

## The sandbox profile

Page code reaches exactly this, and nothing else:

- **The language as the VM runs it**: values, control flow, closures, `async`/`.await`,
  `format!` and the formatting macros, `String`, `Vec`, `Option`, `Result`, maps, and the
  methods the VM implements on them. All computation; no I/O.
- **The page's own modules**, as the server projected them.
- **The SDK by its own paths** (see [SDK modules](#sdk-modules)): `rweb::prelude`, and
  `rweb::{caps, doc, rpc, scene, ui}` for the names listed below.
- **The document model**: `Document::new`; `DocBlock::{heading, paragraph, text, quote}`,
  `DocBlock::Rule`; `InlineSpan::{text, strong, emphasis, code, link}`, `InlineSpan::LineBreak`;
  `CodeBlock::new`, `TableBlock::new`, `ListBlock::{bulleted, numbered}`, `ImageBlock::new`;
  `Alignment::{None, Left, Center, Right}`; methods `Document.{title, block, blocks}`,
  `CodeBlock.language`, `TableBlock.{align, row, row_spans}`, `ListBlock.item`,
  `ImageBlock.caption`; `.into()` from a block kind to `DocBlock`.
- **The 3D scene description**: `Scene3dDesc::new`, `Camera3d::{perspective, orthographic}`,
  `Light3d::{ambient, directional, point}`, `Model3d::new`, `Color::{rgb, rgba}`,
  `Color::{WHITE, BLACK}`, `OrbitControls::{new, default}`, `ShaderCanvas::new`,
  `shader_canvas_3d`; methods `Scene3dDesc.{light, model, background, shader}`,
  `Camera3d.{eye, target, up, orbit}`, `OrbitControls.{distance, pan, auto_rotate}`,
  `ShaderCanvas.param`, `Model3d.{translation, rotation, scale, pickable, cast_shadows}`.
- **Server function stubs**: `::rweb::rpc::call(name, schema, idempotent, args)`, only as the
  projected stub body.
- **Capability methods**, on a capability the runtime granted: `OriginHttp.get(path)` (same
  origin), `OriginKvStore.{get, set, remove}`, `Navigator.go(target)` (a path or an https URL,
  recorded for the embedder; see below), `ClipboardRead.read()`,
  `ClipboardWrite.write(text)`, `FilePickerRead.pick()`, `CrossOriginHttp.get(url)`.
- **Elements and state** (the backend's): `div`, `h_flex`, `v_flex`; `.id`, `.aria_label`,
  `.child`, `.children`, `.on_click` and the style methods `p_1 p_2 p_4 px_2 py_1 gap_1 gap_2
  gap_4 flex flex_col flex_row flex_1 size_full w_full h_full items_center justify_between
  justify_center text_sm text_lg text_xl font_bold border_1 rounded_md cursor_pointer` and
  `bg text_color border_color` (with a color); `window.use_keyed_state(key, cx, init)`,
  `Entity.read`/`update`, `cx.notify()`, `cx.spawn(async move |cx| ..).detach()`,
  `cx.update(..)` in a task. The SDK's `rweb::ui` has the same names natively, so an
  interactive page's source compiles in the app crate.
- **Output**: `println!`, `print!`, `eprintln!`, `eprint!` and `dbg!` write to the tab's
  console (below), never to the host's stdout or stderr.

Refused before anything runs, each with a diagnostic at file:line:col, by the engine's sandbox
(`CompileConfig::sandboxed`): `env!`, `option_env!`, `include!`, `include_str!`,
`include_bytes!`, `unsafe`, `extern`, raw pointers, and paths into `std::fs`, `std::process`,
`std::env`, `std::net`, `std::io`, `std::os`, `std::thread` and `std::time` (except
`Duration`), however they are named; and, by the runtime, a module named `rweb`, `rweb::..`,
`rweb_sdk` or `rweb_sdk::..` (the runtime's SDK modules live there).

The window and the app context are filtered by an allow-list
(`bridge::context_method_allowed`, set on every engine with `HotEngine::set_context_filter`):
page code may call `cx.notify()`, `cx.spawn(..)`, `cx.update(..)` and
`window.use_keyed_state(..)`, and any other method on a context fails where it is called,
whichever backend would answer it (GPUI's answers `cx.background_executor()`, the clipboard,
URL opening and more). The filter holds for every value that is a context: an alias, the async
context of a task, the context a state update passes. A path call such as
`App::background_executor(cx)` is not a method on a context; nothing answers it, so it fails as
an unknown function. The clipboard, URL opening, file dialogs and quitting are not registered
as functions anywhere either.

Everything else outside the interpreter is filtered by a second allow-list
(`bridge::outside_item_allowed`, set on every engine with `HotEngine::set_outside_filter`), so
the profile above is the same on every backend, whatever the backend and its host table would
answer:

- host functions and constants: the ones `bridge::install` registers, each at its
  `rweb_sdk::<module>::<item>` path;
- methods on host values: `bridge::HOST_METHODS` (the document and scene builders, the
  capability methods);
- backend functions: `div`, `h_flex`, `v_flex` (`bridge::ELEMENT_CONSTRUCTORS`);
- element methods: `bridge::ELEMENT_METHODS` and `bridge::STYLE_METHODS`.

Any other function, value, method, field or operator of a backend is absent to page code: it
fails where it is used, with the diagnostic an unknown name gets, in a render, a handler and a
task alike. GPUI's bridge answers a great deal more (every style, hover and active styles,
mouse, key and scroll handlers, roles, `px`, `rems`, `Duration::from_secs`, `FontWeight::BOLD`),
and a host table can hold a widget kit's constructors and methods; page code reaches none of
it. A capitalized path to such a value (`FontWeight::BOLD`) reads as any unknown capitalized
path does, a plain variant, never as the backend's value. The headless test builds (feature
`gpui-test`) add one element method, `.test_support()`, which makes an element findable by
GPUI's test harness.

On the GPUI backend the color styles (`bg`, `text_color`, `border_color`) take a GPUI color,
and nothing in the profile makes one: they are usable on the tree backend only, for now.

## Console

What page code prints goes to its tab's `console::Console` (`TabContext::console`), with the
stream and the page that printed it. The console holds at most
`RuntimeLimits::max_console_bytes` (64 KiB, each line counted with 32 bytes of overhead): the
oldest lines go first and are counted (`Console::dropped`), and a line longer than the whole
bound is cut. A page that prints without end spends its evaluation budget and never more
memory than that. The browser's devtools drawer shows it.

## Capabilities

A capability value exists in page code only as an opaque host value (a token) the runtime makes
when the route header asks for it (the page's signature declared the parameter). The token wraps
the SDK's own type, made through its runtime-only constructor, around a grant in the runtime's
`GrantTable`, minted for that page load in that tab. A struct literal, a `Default`, a
constructor, a decoded value (from props or a server function's result) or a page type with the
same name is never a capability; a copy of a token is the same grant.

A grant's life is one `GrantState` (`NotAsked`, `Pending(prompt)`, `Granted(scope)`, `Denied`,
`Revoked`), and the table is the only place it changes (the `caps` module documentation draws
the machine):

- Ordinary capabilities (`OriginHttp`, `OriginKvStore`, `Navigator`) are granted or not by
  `Embedder::decide` when minted; refused, the page's render fails with a banner.
- Elevated ones (`ClipboardRead`, `ClipboardWrite`, `FilePickerRead`, `CrossOriginHttp`) start
  from `Embedder::elevated_policy`: allow, deny, or ask (`DefaultEmbedder` denies). Asking queues
  a `Prompt` naming the origin and exactly what is asked (`Ask`); the embedder shows
  `GrantTable::visible` (or `visible_for(tab)`), is told of changes through
  `Embedder::prompts_changed`, and reports the user's `Answer` with `Runtime::answer_prompt`:
  for this page, for the origin for the session, or deny. The clipboard and file picker prompt
  when the page loads; `CrossOriginHttp` is a right to ask, per other origin, at the first
  request to it.
- Every use re-checks (`GrantTable::check_use`): the token must be the runtime's, of the method's
  kind, of the calling tab and origin, and granted. An asynchronous use of an undecided grant
  waits for the answer; `ClipboardWrite.write`, the one synchronous use, answers that the user is
  being asked. A decision of the user's (denied, revoked, unanswered) is the method's `Err`
  value; a token that is not one fails the run with a diagnostic.
- Revocation is final for a grant: `Runtime::revoke_grant` (the user, from the chrome),
  `TabHandle::revoke`, `GrantTable::revoke_origin`, and closing a tab (which a browser does when
  the tab leaves the origin). A token handed out earlier fails at its next use.
- Prompts queue (at most four per tab); a new one never replaces the visible one. When a tab shows
  another page, the prompts of the page it left are dropped and an answer to them is ignored.

`OriginHttp.get(path)` takes a path on the page's origin. `CrossOriginHttp.get(url)` takes an
`https://` URL (`http://` only to a loopback host). `Navigator.go(target)` takes a path
(absolute, or relative to the page) or such a URL; requests are recorded with the page that made
them, and `TabHandle::take_navigation_requests` hands the embedder only those of the page still
shown, resolved by `nav::resolve` (the same resolver as `TabHandle::resolve_link` for document
links) into a path on the origin or another origin.

## Limits

Always on, configurable through `RuntimeLimits` (`with_*` builders). Every limit hit is a
diagnostic with a location; the tab and the runtime stay usable.

| Limit | Default |
|---|---|
| operations per render / per event callback | 100 000 / 250 000 |
| call depth | 64 |
| collection length | 16 384 items |
| string length | 256 KiB |
| VM heap per run | the smaller of 64 MiB and what the tab's hard memory bound leaves (at least 64 KiB) |
| tasks alive per page (`EvalLimits::max_live_tasks`) | 64 |
| tasks spawned one from another without waiting for the host (`EvalLimits::max_task_chain`) | 10 000 |
| console per tab | 64 KiB |
| symbol fetches per load / size of one item | 256 / 1 MiB |
| server function response | 16 MiB |
| key-value store per origin | 1 MiB |
| a guest page (`GuestLimits`): module size, time per call, memory, output per call, requests per call and in flight, queued events | 16 MiB, 1 s, 64 MiB, 16 MiB + 64 KiB, 64, 64, 64 (`docs/GUEST.md`, section 6) |
| history entries | 50 |
| symbol cache per origin | 32 MiB, in memory and per process on disk (least recently used unpinned items go first) |
| tab memory, soft / hard | 48 MiB / 96 MiB |
| pages fetched ahead (`AheadLimits`): in flight per tab / in all; held per tab / in all, by count and by bytes; how long one is held; how soon a target is fetched again; targets tracked | 2 / 6; 8 and 1 MiB / 32 and 4 MiB; 30 s; 10 s; 256 (see Fetching ahead below) |
| frame stream and wire decoding | `FrameLimits::DEFAULT`, `WireLimits::DEFAULT` |
| GPU memory per origin (all its tabs' 3D views) | 64 MiB |
| one 3D model file | 32 MiB |

The task bounds are the engine's (`RuntimeLimits::eval`), checked at the `spawn` on every
backend, GPUI's executor included: a spawn past either is a diagnostic in the page's file, the
task that made it fails, and the tab keeps rendering. A chain counts only tasks that spawn their
successor without waiting; a task that waits on the network or a capability before spawning
again starts a new chain, so a loop paced by the host is bounded by its evaluation limits per
step, not by a step count. The live bound is per page: a tab's pages kept in history may each
have tasks of their own alive.

Tab memory counts the code and props of every page the tab keeps, its history, its share of
the symbol cache and the answers it holds fetched ahead (`MemoryUse::ahead`). Over the soft
bound the tab first drops what it fetched ahead (the oldest first), then the pages of history
entries it is not showing (back loads them again), then trims the cache; over the hard bound
the page fails with an out-of-memory error page.

GPU memory is a separate class. The runtime keeps one `rweb_3d::quota::VramLedger` per origin
(`Runtime::gpu_ledger`) and gives each tab an account on it (`TabContext::gpu`); the 3D view
charges every model, image, buffer and texture to it before creating them, and a refusal is
shown in the view, not an error page. `MemoryUse::gpu` reports a tab's bytes; they are not
part of the soft and hard bounds above. Closing a tab closes its account. See
[`THREE_D.md`](THREE_D.md).

The native fetcher (`native::NativeFetcher`, feature `native`) has its own bounds, in
`native::NativeLimits` (`with_*` builders), set with `NativeFetcher::new(NativeConfig)`; each is
an error value naming the URL:

| Native fetcher limit | Default |
|---|---|
| response body (enforced while streaming) | 64 MiB |
| response head: header bytes / header fields | 64 KiB / 100 |
| same-origin redirects followed by a `GET` | 5 (a URL seen twice is a loop error) |
| connect (name resolution and TCP) | 15 s |
| TLS handshake | 10 s |
| from sending the request to the response head | 60 s |
| idle time between body chunks | 60 s |
| connections kept open: per origin / in all | 6 / 32 |
| how long an unused connection stays open | 30 s |

It speaks HTTPS (rustls on aws-lc-rs, TLS 1.2 and 1.3, post-quantum key exchange first; ALPN
`h2` then `http/1.1`) and keeps connections open per origin: one HTTP/2 connection that carries
every request to it, or HTTP/1.1 connections (one request at a time each) that go back to the
pool once an answer is read to its end. Page loads, fetches ahead, module and asset fetches and
server calls to an origin share them; a request without credentials never does. A request that
fails on a kept connection before any byte of its answer came is sent once more on a new
connection when nothing of it was sent or it is repeatable (a `GET`, or a server call marked
`#[server(idempotent)]`); never after a timeout or a partial answer. `NativeFetcher::pool`
counts the connections, and each `Response::reused` says whether it came on a kept one (the
transfer log shows it). The module documentation of `native` has the states. Certificates are checked by the operating system's verifier and trust store
(`TrustRoots::Platform`); `TrustRoots::PlatformAnd` adds roots and `TrustRoots::Only` replaces
them. Plain `http://` is allowed only to `localhost`, `127.0.0.0/8` and `[::1]`; any other
scheme or host is refused before connecting, and a malformed URL is an error. Redirects are
followed only for `GET` and only within the origin; a redirect to another origin comes back as
the `3xx` response, `location` included, for the embedder to decide (a top-level navigation may
follow it by switching the tab to that origin). The runtime's own limits above still apply to
what it reads from a body.

## Cookies

A native client keeps HTTP cookies in a `cookies::CookieJar` (feature `native`), which the
native fetcher applies once it is given one (`NativeFetcher::with_cookies`). On the web the
host browser keeps the cookies: `web::WebFetcher` sends its defaults (cookies to the page's own
origin only), and nothing here is built for wasm32.

**What is stored.** The rules are `rweb_protocol::cookie` (RFC 6265, with the stricter storage
rules of RFC 6265bis): `Cookie::parse` reads one `Set-Cookie` value into a record (name, value,
the host that set it, host-only or a domain, path, `Secure`, `HttpOnly`, `SameSite`, expiry,
creation time) or refuses it with a `SetCookieError` saying why; `Cookie::matches` decides
whether a request carries it; `cookie_header` orders and joins the matches. The jar holds the
records in memory (nothing is written to disk) behind a lock, so clones share it across
threads, and reads one injected clock (`CookieClock`, seconds since the Unix epoch) at every
access: an expiry is evaluated when the jar is read, and what has expired is removed then. A
cookie with the same name, domain field and path replaces the stored one (keeping its creation
time); an expired one deletes it. `CookieJar::clear` and `clear_origin` remove cookies;
`cookies_for_host` lists them without counting as a use.

| Cookie limit | Default |
|---|---|
| cookies per domain field (`CookieLimits::max_per_domain`) | 50 |
| cookies in the jar (`CookieLimits::max_total`) | 3000 |
| one `Set-Cookie` value / name and value / an attribute value | 8 KiB / 4 KiB / 1 KiB |
| expiry | at most 400 days from when it was set |

Past a bound the jar evicts the least recently used cookie of the domain, then of the whole
jar (a cookie is used when stored and when a request carries it).

**Where it applies.** Every `transport::Request` says whether cookies go with it
(`Credentials`):

| Request | `credentials` |
|---|---|
| a navigation's frame stream (`open_page`) | `Navigation(site)`: `SameSite`, or `CrossSiteNavigation` when another site started it |
| a symbol fetch, an asset fetch | `Include(SiteContext::SameSite)` |
| a server function call (`rpc_exchange`, `ServerRpc`) | `Include(SiteContext::SameSite)` |
| `OriginHttp.get` | `Include(SiteContext::SameSite)` |
| `CrossOriginHttp.get` | `Omit`: no cookie goes, none is stored |

Every request the runtime makes with cookies goes to the tab's own origin. A navigation says
who started it: the embedder passes `SiteContext::CrossSiteNavigation` to
`TabHandle::navigate_as` for a link or a redirect on another site's page, and that request
carries the origin's `Lax` and `None` cookies but not its `Strict` ones; everything else is
same-site. A navigation's request (`Credentials::Navigation`) sends cookies as `Include` does,
and stores those set by a redirect hop or a frame-stream answer, but none from a final answer
that is something else (an HTML page is not the runtime's to show; whatever shows it asks for it
with its own cookies). The native fetcher consults the jar at every hop: the hop's `Cookie` header comes from the jar for the hop's URL,
and its `Set-Cookie` headers are stored before the redirect is followed, so a cookie a redirect
sets goes with the next hop, and a cross-origin `3xx` comes back unfollowed with its cookies
already stored. With a jar the fetcher owns the `Cookie` header (one a request carries is
dropped) and removes `Set-Cookie` from every response it returns.

**What page code can and cannot do.** Nothing. No host function, SDK item or capability reads
or writes cookies, `HttpOnly` or not, and the runtime itself never holds one: requests leave it
without a `Cookie` header, and responses reach it without `Set-Cookie`. `OriginHttp.get` returns
the body only; like any request to the origin it carries the origin's cookies, so a server may
choose to echo what it receives. `CrossOriginHttp.get` carries none.

## Server function calls and skew upgrade

A call from page code is encoded against the stub's argument types, sent with its schema hash
and the cache digest, and decoded against its return type. A transport failure, a refused
request or a server status is the function's `Err(RpcError::..)`, never a failed task.

On `409` the response carries the code the function's stub needs. The runtime installs it into
the calling page as a new version of its modules: each item the update sends replaces the item
of the same module that declares the same name, new items are added, and every other item stays
(the update holds only what the stub needs, not the whole page). A `use` item of the update
replaces the module's `use` items whose names it covers, so no name is imported twice. The new code is compiled on a
scratch engine first; if it does not compile, the old code stays live and the tab shows the
diagnostic. Keyed state migrates through the engine's type registry at its next read: added
fields take their defaults, removed fields are dropped, and a value that cannot migrate is reset
to its initializer with a `Notice::StateReset` diagnostic. A call already in flight keeps the
code version it started in.

Then, if the function is idempotent, the call is sent again with the new schema; otherwise it
resolves to `Err(RpcError::SchemaConflict { current })` and the tab records
`Notice::UpdatedNotRetried`. An installed update records `Notice::Updated`. Two calls that get
the same update install it once; the second finds the page already current.

Compiled (native) client code calls through `transport::ServerRpc`, the SDK's `RpcTransport`
over a fetcher: it cannot take new code, so a `409` is `RpcError::SchemaConflict`.

## Fetching ahead

A tab can fetch the page a link of the page shown points to before the user follows it
(`TabHandle::fetch_ahead(href)`), and hold the answer so that following the link draws at once
(`TabHandle::take_ahead(path)`). What is fetched is the page's frame-only answer
(`X-Rweb-Mode: frame`, PROTOCOL section 4.8), marked `X-Rweb-Purpose: ahead`: an interactive
page's first frame, or a document or scene page's data, and nothing else. No code, module or
server call is fetched ahead, and nothing held runs, compiles, prompts, changes the history or
the URL bar, or prints to the console.

It is refused (`ahead::NotFetched`, with why) when fetching ahead is off
(`Runtime::with_fetch_ahead(false)`, `Runtime::set_fetch_ahead`), when the runtime has no clock
to bound it by (`Runtime::with_clock`), when the tab shows no page or is loading one, when the
link leaves the page's origin, is to the page shown or is not a link, and when a bound or the
target's state says no. The request carries what a navigation by that link would carry: the
same headers but for the cache digest and data kinds it leaves out, plus the marker, and the
same cookies (`Credentials::Ahead`: the jar's cookies as for a navigation; whatever its answer
sets is not stored). A server may decline it with `503`; the tab drops that quietly.

Each target of a tab is in one state, kept in one store (`ahead::AheadStore`) and moved in one
place keyed by tab and path, with the tab's generation: `fetching`, `held`, `used`, `dropped`
(failed, too large, expired, displaced by a newer one, dropped for memory, abandoned) or
`declined`. An answer that lands after its tab left the page lands nowhere. A held answer is
never authority: it lives in memory only, is never written to disk, never answers a reload or a
typed address, is dropped when the tab leaves the page it was fetched from (any navigation,
close or failure), when the switch goes off, once older than its lifetime, and first when the
tab is over its soft memory bound. Limits are always on (see Limits above): over the held
bounds the oldest held answer goes first; past the in-flight bounds a fetch is refused; a target
fetched lately is not fetched again before the refetch interval.

`TabHandle::ahead()` lists a tab's targets and their states, for devtools.

## Devtools support

`Runtime::with_clock(clock)` stamps each tab's transfer log (`TransferStats::log()`: requests,
answers (their status, and whether they came on a kept connection) and frames with their wire
sizes, at most 256 events). Fetches ahead are not in it: `TabHandle::ahead()` lists them. `TabHandle::edit_locally(page, module,
source)` recompiles one module of the shown page from edited text in that tab only: nothing is
sent, a compile error leaves the tab untouched, keyed state is kept, the page is marked
`locally_modified`, and a reload drops the edit. `TabContext::console` holds what the tab's
pages printed (see Console above).

## Backends

- `tree::TreeBackend`: a headless element tree (`TreeTab` renders, clicks, runs tasks). Always
  built; used by the tests and the desktop browser. `TreeTab::run_tasks` drives
  the queued tasks while borrowing the tab; `TreeTab::tasks_detached` returns the same work as a
  future that does not, so an embedder with an event loop spawns it and keeps rendering and
  clicking while the tasks wait on the network.

## Interactive pages as the view format

A drawing side does not walk the runtime's tree: it reads an interactive page in the view format
(`docs/VIEW.md`), the same bytes it could receive from another process.

- `TreeTab::render_view` renders the page and turns its tree into a batch
  (`view::ViewBatch`): `view::describe` maps each element with `rweb_view::style::element_props`
  (`div`, `h_flex` and `v_flex` are boxes; `.id` is the `key`, `.aria_label` the `label`; a click
  handler makes the node `clickable` with the `button` role, with or without an id; text is a
  text node; a failure in place is a box with the `alert` role and its text; empty elements are
  left out), and a `rweb_view::Producer` that lives as long as the page instance makes the
  first render a snapshot and later ones patches.
- One state says which page instance the producer belongs to. A new page instance (a
  navigation, a reload, back or forward, a page shown again after an error) starts a new
  producer, so a render of another instance is always a snapshot, never a patch of the old tree.
  A render that is not an interactive page ends it.
- The conversion is bounded while it walks: a page nested deeper than 128 levels (a text node
  counts as one) or with more than 20,000 nodes is a diagnostic, and no batch is made.
- `view::ViewReader` is the drawing side's tree and the one place that decides what shows: a
  snapshot replaces the tree; a patch applies only to the tree of the same page instance and the
  batch just before it; a batch the tree refuses changes nothing. When a render cannot be shown,
  the last good frame of the same page stays (`Shown::Kept`, shown with a banner); a page with no
  good frame has none (`Shown::Failed`). After a refused batch the producer resyncs
  (`TreeTab::resync_view`): the next batch is a whole snapshot in which the nodes that stayed
  keep their ids.
- Clicks come back by node id: `TreeTab::click_node`, or `TreeTab::dispatch_events` with the
  format's event bytes. The handlers are kept by node id for the tree last produced; a node
  that is not in it (a click that raced a render) or has no handler is a diagnostic and runs
  nothing. `TreeTab::click(view, id)` still clicks by author id, resolved to the first node with
  that key.
- `rweb::view` in the SDK does the same for a page compiled natively (`NativeView`), with the
  same mapping, so a page gives the same bytes compiled and interpreted. The SDK records a
  color style natively in a form the mapping does not read (`bg(r, g, b, a)` with float
  components), and the interpreter shows the same call as a value it does not read either, so
  `bg(Color::rgb(..))` draws no color in either. A color written `bg("#rrggbb")` or
  `bg(0xRRGGBB)` applies, but only the interpreter accepts that form.
- `gpui::GpuiBackend` (feature `gpui`, `gpui-kit = "=0.10.0"`): the
  backend `hot-ui`'s bridge macro generates, with the runtime's host table added once
  (`gpui::backend`). `Runtime::open_gpui_tab` ties a tab to its window. Tested headlessly with
  feature `gpui-test`. GPUI runs the tasks on its executor; failures of handlers and tasks are
  read with `TabInstance::take_page_errors`.

Every backend gets the same host table from one builder (`bridge::install`). Document and scene
pages produce the SDK's `Document` and `Scene3dDesc` values on every backend; drawing them is
the embedder's. With feature `gpui`, `gpui::TabView` draws both: documents with `rweb-flow`'s
`DocumentFlow`, scenes with `rweb-3d`'s `Scene3dView` (options through
`TabView::with_scene_options`), which fetches models through the tab's transport and emits
`TabViewEvent::ScenePicked` for clicks on pickable models. A model's source must be a path on
the page's own origin (`transport::asset_url`); `transport::fetch_asset` fetches it with a GET,
accepts only `200`, and stops reading at the size limit.

## Guest pages

A guest page's logic is a core WebAssembly module that follows the guest contract
(`docs/GUEST.md`), not Rust source the runtime interprets. `guest` holds everything about one
except running its code, which is an engine's (`GuestEngine`). The embedder gives the runtime
its engine (`Runtime::with_guest_engine`; one for every tab), has an announced module from what
the runtime holds (`Runtime::kept_guest_module`), from the page's stream
(`Runtime::accept_streamed_module`), or fetched with `Runtime::fetch_guest_module` (from the
origin's `/_rweb/guest/<hash>`, at most the announced size, verified; it looks in what the
runtime holds first), and opens the page with `Runtime::open_guest_page(origin, engine, module,
info)`, in a tab context of its own, or compiles the module itself while the stream arrives
and opens the page with `Runtime::open_compiled_guest_page`, which starts at `Compiled`. The
desktop browser does the latter for a page whose stream announced a module
(`docs/BROWSER.md`, guest pages).

- **Module bytes on disk.** A runtime with a cache directory (`Runtime::with_cache_dir`) keeps
  each module it fetched and verified under `<root>/modules/v1/<partition>/<hash>`
  (`cache::modules::ModuleStore`): per origin, in the partition the symbol cache uses, written
  whole (a temporary file, then a rename), at most `GuestLimits::max_stored_module_bytes`
  across every origin, the least recently used dropped first. `fetch_guest_module` reads a
  kept module back through the fetch's check (at most the announced size, then
  `VerifiedModule::verify`), removes a file that fails it and fetches the module instead.
  Compiled code is never written. Without a cache directory, nothing is kept on disk.
- **Modules held.** `cache::kept::ModuleKeep` is the one home of the module bytes a runtime
  has: verified modules per origin in memory (at most 16, and 32 MiB, the least recently used
  out first) over the disk store. A lookup tries memory, then disk (a module read back is held
  in memory too); every module had by any way is held in both. What it holds for an origin is
  what that origin's page requests list: memory's first, then the disk's by name (newest
  first), at most 16 hash prefixes. A module listed by name whose file then fails its check is
  fetched from its address, as without the list. Each module had is logged in the tab's
  transfer log with where it came from (`TransferKind::Module`, `guest::ModuleFrom`: in the
  stream, from memory, from disk, fetched).

- **Identity.** A module is its BLAKE3 hash (`ModuleHash`). `VerifiedModule::verify` checks the
  bytes against the announced hash and the size limit; an engine is only ever given a
  `VerifiedModule`.
- **One state, one place that moves it.** `GuestState` (`Verified`, `Compiling`, `Compiled`,
  `Starting`, `Idle`, `Handling`, `Stopped(reason)`) changes only in `GuestState::apply`; a
  stopped guest is never called again. Stopping bumps a generation: a call or a request begun
  before the stop brings its result back to a page that drops it. The driver
  (`GuestPage::settle`) carries a mark cleared on every outcome; dropping it in the middle of a
  step stops the guest (`StopReason::Abandoned`), since what that step did is lost.
- **Calls.** `settle` compiles, instantiates and starts the guest the first time, then delivers
  queued input (events, answers, a resync) in one `rweb_input` call while the guest is idle,
  and waits for its requests' answers. `click`, `queue_events`, `stop` and `close` change what
  it does next. Events queue up to a bound while the guest is busy.
- **Output.** Each call's output is checked whole before any of it takes effect
  (`check_output`): the export's result, the size, the records, a snapshot where one is due,
  increasing request numbers, only capabilities the page was granted, and the bounds on
  requests per call and in flight. Then the batch goes to the page's `ViewReader`, and the
  requests begin.
- **The view.** A patch the reader refuses keeps the last good frame, and the guest is sent
  `resync`; a refused snapshot stops it. `GuestPage::tree` is the frame to draw and
  `GuestPage::banner` (one function, from the state) what to show over it.
- **Log lines.** The `log` records of every call's output (also of a call that failed, which
  is how a panic's message survives the trap that follows it) go to the page's console: lines
  of output to `out`, lines of error output and panic messages (`panicked: …`) to `err`, at
  most 64 per call, each cut at 4096 bytes.
- **What the embedder reads.** `GuestPage::started` (its start call returned: it ran),
  `GuestPage::has_work` (input or answers wait and nothing drives it: call `settle`), and
  `GuestPage::stale_answers` (server function calls answered `stale`: the server runs another
  build, and the page should be loaded again).
- **Requests** are carried out by the code interpreted pages use too: a `call` by the same
  server function exchange (a `409` is answered `stale` with the server's schema, and no upgrade
  happens); the capability commands by the same checks and work as the capability methods
  (`capuse`, shared with `bridge`): the grant table, the store, the navigation queue
  (`GuestPage::take_navigation_requests`), the embedder. The page's grants are minted when it
  opens, from the capabilities `GuestPageInfo` lists; the start record lists those granted. A
  request for a capability the guest was not granted stops it; a use the user refused, revoked
  or has not answered is answered `refused`.
- **Engines** compile, instantiate and call, each returning a future, moving bytes only, so an
  engine may run the guest on another thread or on the web platform's own WebAssembly. The
  engine enforces the time of each call and the guest's memory (`InstanceLimits`); the core
  reads no clock and starts no thread, and keeps building for `wasm32-unknown-unknown` without
  any engine. `check_interface` is the contract's import and export check every engine runs.

`rweb-guest` is the native engine: Wasmtime with Cranelift, default features off (no WASI, no
component model, no async, no code cache on disk, no loading of precompiled code). Compiling
runs on a thread of its own and each instance on a thread that owns its store, answering
futures, so nothing blocks the thread that drives the page. Every WebAssembly feature switch is
set explicitly to the contract's set (`rweb_guest::FEATURES`), so a module using anything else
is invalid. Each call (and instantiation) has an epoch deadline; a ticker thread advances the
epoch while any deadline runs and sleeps without waking while none does (one count of running
deadlines, behind the lock the thread waits on, `WasmtimeEngine::running_deadlines`). A
resource limiter bounds the whole instance: one memory, growing no further than the limit; at
most four tables, with at most 100,000 elements between them; one instance per store. Every
length the guest gives is checked before anything is copied, and compiled modules are kept by
hash, at most 16. Cranelift compiles a module's functions in parallel on the engine's own
thread pool (one thread fewer than the machine's cores), at optimisation level `none`
(`OPT_LEVEL`), which compiles faster than `speed` and runs compute-heavy code slower. One module
compiles at a time per engine (`MAX_CONCURRENT_COMPILES`, `CompileGate`), since each already
uses the whole pool: the others wait their turn in the order they asked, a compile whose caller
went away while it waited never starts, and one that started keeps its turn until its thread
ends.
A call that fails hands back what the guest wrote before the failure (`CallFailed`), so its
log lines are not lost.

## SDK modules

Page code names the SDK as Rust code does. The interpreter holds a module for the crate
(`rweb`), one for each SDK module page code can use, and the prelude
(`program::sdk_modules`, built from the one table `program::SDK_MODULES`):

| Module | Names |
| --- | --- |
| `rweb::caps` | `ClipboardRead`, `ClipboardWrite`, `CrossOriginHttp`, `FilePickerRead`, `Navigator`, `OriginHttp`, `OriginKvStore` |
| `rweb::doc` | `Alignment`, `CodeBlock`, `DocBlock`, `Document`, `ImageBlock`, `InlineSpan`, `ListBlock`, `TableBlock`, `TableCell` |
| `rweb::rpc` | `RpcError`, `call` |
| `rweb::scene` | `Camera3d`, `Color`, `Light3d`, `Model3d`, `OrbitControls`, `Projection`, `Scene3dDesc`, `ShaderCanvas`, `Transform3d`, `shader_canvas_3d` |
| `rweb::ui` | `AnyElement`, `App`, `AppContext`, `AsyncApp`, `ClickEvent`, `Context`, `Div`, `Entity`, `IntoElement`, `Task`, `Window`, `div`, `h_flex`, `v_flex` |
| `rweb::prelude` | what the SDK's prelude re-exports of the above, `page`, `server`, `hot_ui`, `HotAction`, `HotValue` |
| `rweb` | the modules, `page`, `server`, `serde`, `hot_ui` |

So `use rweb::prelude::*;`, `use rweb::scene::OrbitControls;`,
`use rweb::scene::{self, Camera3d as Camera};`, `use rweb::doc::*;` and a full path
(`rweb::doc::Document::new()`) all name the same items. Anything else under `rweb` is for
compiled code (`rweb::meta`, `rweb::doc::markdown`, the transport and grant plumbing): an
import of it, or of a name a module does not have, is a diagnostic at the import
(``module `rweb::scene` has no `Document` ``).

`RpcError` is declared by the interpreter, once, in `rweb::rpc`. Every other name is the
browser's own item: its module re-exports it from `rweb_sdk::<module>::<name>`, a crate name no
module has, and the host answers each function and constant at that path only
(`bridge::host_path`). So an item answers under its own module's path and no other:

- `rweb::scene::Document::new()` and `rweb::doc::Color::WHITE` are errors (the module has no
  such name);
- so are `other::Document::new()`, a bare `new()`, and `Document::new()` in a module that
  imports nothing;
- a capitalized path nothing names (`other::Color::WHITE`) reads as a unit variant of a type
  of the page's own: it is not the SDK's value, and no host function takes it.

A unit test compares the table with the SDK's source: a public item added to an SDK module
must be listed there, either as a name page code can use or as compiled-only. Registering a
host item whose name is not in the table fails in debug builds.

## Orbit controls

Page code builds orbit controls with `OrbitControls::new()` or `OrbitControls::default()`;
both give the same defaults. `default` is the only `default` the host has, and like every
host function it answers only under the SDK's `OrbitControls`: `default()` alone, or
`default` under another type's name (`OriginHttp::default()`), is an unknown function. A
page's own types' `default` resolve in the engine first.
