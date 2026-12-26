# Changelog

## 0.1.0 (not published)

The first complete version: every crate and both applications exist and are tested on macOS.
Nothing is on crates.io; every crate has `publish = false`.

### Added

- The workspace: `rweb-protocol`, `rweb-sdk` (library `rweb`) and `rweb-macros`, dual-licensed
  MIT or Apache-2.0, Rust 1.100 or later, with a CI workflow.
- `rweb-protocol`:
  - frame streams (`RWEB`, protocol major 1): stream flags, six frame kinds, 16 MiB frame cap,
    skippable extension kinds `0x40..=0x7E`; `FrameDecoder` (incremental, any chunking,
    `FrameLimits`, memory grows only with bytes received, errors are values and sticky);
    `FrameEncoder`; `StreamPhase`, the one frame order both use;
  - payloads: `RouteHeader` with `ModuleManifest`s (every item of every module, in order,
    marked bundled or not), `CodeBundle` (hash-checked items), `ServerError`;
    `ModuleManifest::assemble` builds a module's source in manifest order;
  - `SymbolHash` (BLAKE3 of an item's source) and `SchemaHash` (`0x` + 16 hex digits);
  - `CacheDigest`: the 256-byte cuckoo filter of the `X-Rweb-Cache` header, deterministic,
    no false negatives, about 0.01% false positives at 100 items;
  - `Capability` and `CapabilityMask` with fixed bit positions;
  - header names, `RequestMode`, media types, `Representation::negotiate`, `Vary` value, the
    `/_rweb/sym/` and `/_rweb/rpc/` paths, `RpcName`;
  - `RoutePattern`: parsing, validation with byte offsets, matching;
  - feature `syntax` (default): `schema::schema_hash` over parsed declarations (resolution
    across modules, `use` and registered external types; fails closed), and `page::analyze`,
    the page signature rules.
- `rweb-macros`: `#[page("/route/{id}", loader = path)]`, `#[server]`, `#[server(idempotent)]`
  and `manifest!`, with compile-time route and signature checks.
- `rweb-sdk`: the prelude; opaque capability types (`OriginHttp`, `OriginKvStore`, `Navigator`,
  `ClipboardRead`, `ClipboardWrite`, `FilePickerRead`, `CrossOriginHttp`); the document model
  (`Document`, `DocBlock`, `InlineSpan`, `CodeBlock`, `TableBlock`, `ListBlock`, `ImageBlock`);
  3D scene descriptions (`Scene3dDesc`, `Camera3d`, `Light3d`, `Model3d`, `Transform3d`,
  `Color`); the RPC client side (`rpc::call`, `RpcTransport`, `RpcError`); `meta::AppManifest`,
  `PageMeta`, `ServerFnMeta`.
- `rweb-server`:
  - the projector: the client's view of an app's sources. `#[server]` bodies become one-call
    stubs; only what pages and stubs reach is kept; `#[cfg]` is evaluated for clients;
    comments and documentation never reach clients; anything it cannot see through
    (unknown macros, `include!`/`env!`, item macros, undecidable `#[cfg]`, unknown attributes)
    and any client item naming something server-only is an error at file:line:col naming both;
  - the slicer: per-route slices of whole items, each printed in one normalized form and named
    by its BLAKE3 hash, with deterministic manifests;
  - the build step: `build::prepare` for build scripts (fails `cargo build` on any problem and
    embeds the sources), `ClientBuild` and the immutable `AppBundle`, built in explicit stages
    and bound to the binary's `manifest!` in both directions; one schema computation for stubs
    and the server's table;
  - the HTTP server (feature `http`, axum, HTTP/1.1 and HTTP/2): pages in three
    representations from one loader result, frame streams whose code goes out before the loader
    finishes, code-only mode, the cache digest, the symbol endpoint, server functions with the
    schema checked before the body is read, `409` with the new code, body and decode limits,
    graceful shutdown;
  - rendering: semantic HTML5 with OpenGraph tags and the boot hook, and Markdown, through one
    escaping module.
- `examples/orders`: a complete app with end-to-end tests over loopback.
- `rweb-protocol`: `page::PageArgs`, `server::check_signature` and `manifest::ManifestArgs`, so
  the macros and the server read attributes with one definition; `base64::encode`;
  `HEADER_IDEMPOTENT`, `MEDIA_SYMBOL`, `CACHE_IMMUTABLE`.
- `rweb-sdk`: `meta::Wants`, `Loaded`, `LoadFn` (a page's load returns its props and, when
  asked, its document); `LoadError::Loader` with the loader's status (a loader's
  `RpcError::Server` with a `4xx` keeps its status and message); `HandlerError`;
  `rpc::DecodeLimits` (depth and value count) for server function arguments;
  `Document::describe`.
- `rweb-runtime`, the client runtime (core generic over the `hot-ui` backend trait, no GPUI,
  tokio, threads or clocks; builds for `wasm32-unknown-unknown`):
  - transport: the `Fetcher` trait, page requests with the cache digest, incremental decoding,
    compilation as soon as the code is in while the props are on their way, verified and
    bounded symbol fetches, server function exchanges with typed errors;
  - the symbol cache: content-addressed, verified on insert and on load from a `CacheStore`,
    byte budget with least-recently-used eviction of unpinned items, the digest built from it;
  - tabs: one state enum and one transition function, a navigation generation that drops late
    responses, history with back, forward, reload and cancel, failures that keep the last good
    page with a banner, an error page for a failed first load;
  - the sandbox: one host table builder shared by every backend, ambient APIs refused with
    located diagnostics, evaluation limits always on, bounded tasks and task chains;
  - capabilities: granted only for what the route header asks and the embedder allows, elevated
    ones only through an explicit callback, per origin, revocable, re-checked at every use;
  - per-tab memory accounting with a soft bound (drop history pages, trim the cache) and a hard
    bound (out-of-memory error page);
  - skew upgrade on `409`: the update's items merged into the page's modules, compiled on a
    scratch engine first, keyed state migrated through the type registry, idempotent calls
    repeated, others resolved to `SchemaConflict` with a notice;
  - `tree::TreeBackend`, a headless backend; `transport::ServerRpc`, the SDK's `RpcTransport`
    for compiled client code; feature `native`: `native::NativeFetcher` (hyper over tokio);
    feature `gpui`: `gpui::GpuiBackend` from `hot-ui`'s bridge macro on `gpui-kit` 0.10.0
    with a headless test under feature `gpui-test`.
- `rweb-sdk`: `ui`, the element types interactive pages are written against (`div`, `h_flex`,
  `v_flex`, `Div`, `Window::use_keyed_state`, `Entity`, `App::spawn`, `Task`, `Context::notify`),
  in the prelude, so an interactive page's source compiles natively.
- `examples/orders`: an interactive page (`/orders/{id}/actions`) that calls both server
  functions from click handlers, with a busy guard on the one that is not idempotent; client
  tests that run the runtime against the server over loopback.
- `docs/RUNTIME.md`: the runtime's state machine, sandbox profile, capability model, limits and
  skew upgrade.
- `docs/PROTOCOL.md`: the protocol, byte by byte; page, symbol and RPC responses and status
  codes, the HTML boot hook, `X-Rweb-Idempotent`.
- `docs/SERVER.md`: projection, slicing, negotiation, schema skew, and what the projector
  refuses.
- `rweb-flow`, the document view:
  - `fenwick`: block heights in a Fenwick tree in 1/64 px (O(N) build, O(log N) update,
    prefix sum and `find_block_at_offset` by binary descent, splices), and a virtualizer whose
    scroll state is only an anchor block and offset;
  - `shaper`: the `Shaper` trait, `HarfRustShaper` (pure Rust, feature `harfrust`, default), and
    `ShapeCache`, two tiers (paragraph content and styles; plus the quantized width) in one
    least-recently-used list under a 16 MiB byte budget;
  - `paragraph`: UAX #14 line breaking (`icu_segmenter`), mandatory breaks, grapheme fallback
    for long words, tabs, hanging white space, UAX #9 levels and reordering (`unicode-bidi`),
    inline style runs;
  - `layout`: every `DocBlock` kind, laid out lazily near the viewport, estimated elsewhere,
    from a `Theme` input struct;
  - `selection`: `DocPos` on grapheme boundaries, `SelectionRange` with derived ordering,
    character/word/paragraph granularity, copy as plain text and Markdown from the model,
    autoscroll as a pure function;
  - `find`: `memchr::memmem` search with three documented case modes, overlapping matches,
    refinement as the query grows, and a generation guard;
  - `flow::Flow`, the state that ties them together, with block-hash diffing on document
    updates;
  - feature `gpui`: `GpuiShaper` over GPUI's text system and the `DocumentFlow` element
    (input, drag autoscroll per frame, clipboard, find actions, link events, images supplied by
    the embedder, accessibility text for the visible blocks), with headless tests under
    `gpui-test`;
  - feature `testing`: the bundled Fira Mono font (SIL OFL 1.1) and a generated article for
    tests and benches; `benches/flow.rs`.
- `rweb-runtime`: feature `gpui` shows document pages with `rweb-flow`'s `DocumentFlow` through
  `gpui::TabView`, which re-emits link clicks as `TabViewEvent::LinkClicked`.
- `examples/orders`: `/handbook`, a generated page of about 25,000 words.
- `docs/FLOW.md`: the virtualizer and anchoring rule, the cache tiers, the shapers,
  selection, copy and find semantics, and known limits.
- `rweb-3d`, the 3D view:
  - `wgsl_guard`: the gate for page-written WGSL: bounded text scan, naga parse and validation
    (on a large-stack thread natively, panics caught), a fixed interface (one fragment entry
    point, one uniform block `rweb`), and a policy with a static per-invocation cost bound
    (constant-bound `for` loops only); diagnostics with line and column;
  - `quota`: `VramLedger` per origin, `GpuAccount` per tab, `Reservation`s released on drop,
    `QuotaAllocator` (every GPU object is charged before it is created), `FakeGpu` for tests;
  - `loader`: glTF 2.0 (`.glb`, `.gltf` with `data:` URIs) for hostile input with its own
    checked document model, `GltfLimits`, PNG and JPEG images decoded one at a time under
    bounds; `glb`: a GLB writer with a cube and a sphere;
  - `camera` (orbit camera with easing, pan, zoom, auto-rotate), `bvh` and `draw` (clean
    scenes, instanced draw lists, picking), `loading` (`ModelStore`, generations for late
    answers) and `view` (`Viewport`: one state for device, targets, shader and models);
  - feature `wgpu`: `GpuContext`, `Renderer` (forward PBR with metallic-roughness, normal,
    occlusion and emissive textures, MSAA dropping to one sample when it would not fit the
    quota, instancing, the shader canvas) and `ReadbackSurface` behind `WgpuSurface`;
  - feature `gpui`: `Scene3dView`, with orbit and pinch input, click picking
    (`Scene3dEvent::Picked`), model fetching through the embedder (`ModelSource`) and a status
    overlay; headless tests under `gpui-test`; GPU tests and `benches/three_d.rs`.
- `rweb-sdk`: `ShaderCanvas`, `Scene3dDesc::shader`, `shader_canvas_3d`, and `OrbitControls::new`
  with builder methods (`distance`, `pan`, `auto_rotate`).
- `rweb-runtime`: a GPU memory ledger per origin (`Runtime::gpu_ledger`, `TabContext::gpu`,
  `RuntimeLimits::gpu_budget_bytes` and `max_model_bytes`, `MemoryUse::gpu`);
  `transport::asset_url` and `fetch_asset` for same-origin models; host functions for orbit
  controls and shader canvases; feature `gpui` shows scene pages in `TabView` through
  `Scene3dView` and emits `TabViewEvent::ScenePicked`.
- `examples/orders`: `/showroom`, a 3D page with models the server generates at start.
- `docs/THREE_D.md`: the presentation paths and where each is available, the shader policy
  and its limits, the quota, glTF support and limits, measurements and known gaps.

- `rweb-runtime`, permissions: one grant state machine (`GrantState`: not asked, pending,
  granted for the page, for the session or by policy, denied, revoked) in `GrantTable`, with
  prompts (`Prompt`, `Ask`, `Answer`) queued per tab, dropped with the page that raised them, and
  answered through `Runtime::answer_prompt`; `Runtime::revoke_grant` and `GrantTable::granted`
  for the chrome; `Embedder::elevated_policy` and `prompts_changed`; every capability use checked
  at the moment of use (`GrantTable::check_use`), asynchronous uses waiting for the answer;
  `CrossOriginHttp` asks per other origin and needs `https://` (or loopback `http://`).
- `rweb-runtime`: `nav`, one resolver for links and `Navigator.go` (paths, relative paths, https
  URLs, loopback http; everything else refused); navigation requests recorded with the page that
  made them and taken with `TabHandle::take_navigation_requests` (requests of a page no longer
  shown are dropped); `TabHandle::resolve_link`.
- `rweb-runtime`, feature `native`: TLS (rustls with platform roots), HTTP/2 with one pooled
  connection per origin, plain HTTP only to loopback, same-origin redirects, `NativeLimits` and
  `NativeConfig` bounding every phase in time and size.
- `rweb-runtime`: a persistent symbol cache (`cache::disk::DiskStore`, one partition per origin
  named by a keyed hash, files written whole, verified on load), `Runtime::with_cache_dir`,
  `with_cache_stores`, `cache_persistence`, and per-load `CacheStats`.
- `rweb-runtime`, feature `web`: `web::WebFetcher` over the browser's `fetch`;
  `TabHandle::open_with_props` (a page whose props came inline in HTML);
  `TreeTab::tasks_detached`.
- `rweb-runtime`: `Runtime::with_clock` and a per-tab transfer log (`TransferStats::log`);
  `TabHandle::edit_locally` for devtools.
- `rweb-3d`: presentation to a canvas or window surface (`GpuContext::request_presenting`,
  `PresentSurface`).
- `rweb-server`: serving the wasm shell (`ShellAssets`, `ServerConfig::with_shell`, immutable
  `/_rweb/shell/<hash>/` files) and referencing it from HTML.
- `apps/rweb-wasm-shell` and `tools/rweb-shell-build`: rweb pages in ordinary browsers.
- `apps/rweb-browser`: the desktop browser on GPUI (tabs, history across origins with scroll
  restore, URL bar with security state and retry, prompts in the chrome with revocable pills,
  find and copy, devtools with local hot edit, `--smoke`).
- The end-to-end gate `crates/rweb-server/tests/e2e_fullstack_negotiation.rs`; the orders
  example gains order 42.
- `docs/BROWSER.md`, `docs/WEB.md`, `docs/SECURITY.md`.
- HTTP cookies for native clients. `rweb-protocol`: `cookie`, the record (`Cookie`, read only
  by `Cookie::parse`), `Set-Cookie` parsing with the RFC 6265 storage rules and RFC 6265bis's
  stricter ones (`Domain` matching and single-label and IP-address domains refused, `Secure`
  only from secure requests, `SameSite=None` only with `Secure`, the `__Secure-` and `__Host-`
  prefixes, size bounds, a 400-day expiry cap), typed refusals (`SetCookieError`), the cookie
  date formats, request matching with `SameSite` (`SiteContext`) and the `Cookie` header;
  no new dependency, still builds for wasm32. `rweb-runtime`, feature `native`:
  `cookies::CookieJar` (in memory, shared across threads, an injected clock read at every
  access, per-domain and total bounds with least-recently-used eviction, `clear`,
  `clear_origin`) and `NativeFetcher::with_cookies`, which applies the jar at every redirect
  hop and keeps `Cookie` and `Set-Cookie` away from the runtime. `apps/rweb-browser`: one jar
  per process given to the network thread, and a Cookies section in devtools (no `HttpOnly`
  values).
- `rweb-webview`, the rules of an HTML fallback without a window or a web view (no backend
  yet): `WebFallbackPolicy` with three modes
  (`UnrestrictedPublic`, `BrandedAppShell`, `EnterpriseZeroTrust`), validated host patterns
  (exact or `*.domain`), downgrade protection for Rust-only addresses and one decision
  function; `KnownRustOrigins` (policy-listed origins and a bounded set of origins that served
  frames); the engine seam (`WebSurface`, `WebSurfaceFactory`, `SurfaceListener`,
  `SurfaceEvent` with generations, `LoadMark`); `judge_navigation`, the rule every backend's
  navigation handler applies (go ahead, hand back to the Rust engine, open in the system
  browser, block); `cookie_bridge`, which cookies may cross between a web surface and the jar
  in both directions, re-validated by the storage rules; `SurfacePool`, the live, hibernated
  and closed surfaces of a window with visibility computed from the active tab and the overlay
  count; and, behind `test-support`, `ScriptedSurface`. `docs/WEBVIEW.md`.
- `apps/rweb-browser`: the tab router. Every navigation goes to the Rust engine first; a frame
  stream stays there and makes its origin a known Rust origin, an HTML answer goes through the
  fallback policy to a web surface of the window's pool, the system browser (the tab stays
  where it was) or a blocked page (`tab::Slot::{Web, Blocked}`, `tab::NotShown`), and without
  a web view backend it is a page saying this build cannot show it. Redirects to other origins
  are followed as new navigations, cross-site from the first change of site on, at most 10,
  loops refused. `BrowserTab::finished` returns `tab::Finished` (overtaken, taken, or the next
  navigation to run). A surface's navigations are answered by the navigation rule at once and
  acted on by the tab on the window's next turn (`BrowserTab::serve_web`, `Tabs::serve_web`),
  dropped when an older web view sent them: a page handed back to the Rust engine brings that
  origin's cookies into the jar through the cookie bridge (and an ephemeral surface forgets the
  rest), loads, titles, scrolling, new windows (same tab, outside or refused) and an ended
  content process (reload recovers). History entries remember their engine and scroll offset
  (`history::{Engine, Shown}`); back, forward and reload decide the engine again. The tab list
  tells the window's surfaces which tab is in front. New module `web` (`WebProfile`, one per
  process: the policy, the known Rust origins, the jar; `WebSurfaces`, one per window: the
  pool and the surfaces, effects carried out in one place). The command line sets the policy
  (`--web-policy`, `--primary-origin`, `--allow-html`, `--rust-only`, `--rust-origin`,
  `--unlisted-html`, `--web-ephemeral`), checked before the window opens. The window shows a
  placeholder naming an HTML page's address and a blocked page's reason, opens addresses in
  the system browser (`ServiceRequest::OpenExternally`), and devtools show the engine, the
  policy's mode and the number of known Rust origins. Tests over real HTTP:
  `tests/router.rs`, `tests/surfaces.rs` and the headless sign-in
  `tests/e2e_dual_engine_oauth_handoff.rs`.
- `rweb-runtime`: `Response::url` (where the fetcher's redirects ended);
  `Credentials::Navigation(site)` for a navigation's request, which stores no cookie from a
  final answer that is neither a redirect nor a frame stream; `TabError::NotFrames` and
  `TabError::Redirected` for answers that are not the tab's to show, with
  `TabHandle::withdraw`; `TabHandle::navigate_as(path, site)`; `CookieJar::now`.
- `rweb-webview`: `SurfaceConfig::cookies` (put in a surface's store before its first load);
  `SurfaceMove::Open` takes the scroll offset and whether the surface is the one shown.
- `rweb-protocol`: `url`, the absolute URL parser (`parse_url`, `ParsedUrl`,
  `is_loopback_host`) moved from `rweb-runtime`'s `nav` module, which re-exports it, so crates
  that do not depend on the runtime read origins and hosts the same way; `ParsedUrl::same_site`.
- `rweb-webview`: the macOS web view backend, feature `os-webview` (WebKit through wry 0.58,
  macOS only; nothing on other platforms): `os::MacWebViews`, a factory whose surfaces wait for
  their window and are built on the window's turn (`attach_pending`); navigations answered
  synchronously by the navigation rule; loads with their committed address, titles, the end
  of the content process, refused new windows and permission requests; cookies read, set and
  deleted in each web view's own store, non-persistent for an ephemeral profile; developer tools
  only where the config allows them; `Frame::Unknown` for every navigation (see
  `docs/WEBVIEW.md`). `handover`, the platform-free state of a surface handed to its window
  (`Attachment`: pending, built, failed, closed) with every call defined in every state, and
  `Callbacks` for what a platform reports. `SurfaceEvent::Failed` (a web view that could not be
  made), `Placement` and `SurfaceBounds::sanitized` (move a web view only when the page area or
  the scale changed).
- `apps/rweb-browser`: on macOS, HTML pages show in WebKit web views over the page area
  (`WebSurfaces::place` every frame), hidden while the URL bar's engine popover is open; an
  engine badge (`Rust` or `HTML`, `urlbar::EngineBadge`) whose popover names the engine and the
  policy's mode and, in debug builds, opens the web inspector; an application menu (rweb,
  File, Edit, View, History); shortcuts and edit keys keep working while a web page has the
  keyboard focus; a web view that cannot be made shows the page as not shown. The real-window
  test `tests/os_webview_window.rs` (macOS, `RWEB_WINDOW_TEST=1`).
- `rweb-view`, a byte format for UI trees (`docs/VIEW.md`): records of tag, length and payload (canonical LEB128, a skip bit for what a
  reader does not know), seven operations, snapshots and keyed patches told apart by the caller,
  click events in the same form; the vocabulary in `vocabulary.json` with generated Rust tables
  and a registry of assigned tags that tests keep append-only; a decoder bounded by `Limits`
  with typed errors at byte offsets; a retained `Tree` that applies a batch whole or not at all
  and keeps unknown elements with their fallback; a `Producer` that matches nodes by key and
  never reuses ids; `style::box_props`, the browser's style calls as properties; conformance
  vectors in `vectors/`. No dependencies; builds for wasm32. Also `style::element_props` and
  `style::failure` (the whole mapping of today's elements, shared by every producer),
  `style::Budget` (the depth and node bounds, checked while a producer converts its own tree),
  `Producer::resync` (a whole snapshot in which nodes that stay keep their ids), `Applied` (what
  an accepted batch did, with the ids it removed), and a `Desc` that drops without recursing.
- Interactive pages as view batches: `TreeTab::render_view` produces a snapshot, then patches,
  per page instance (`rweb_runtime::view`); `view::ViewReader` is a reader's tree and decides
  what shows when a batch cannot be; clicks come back by node id (`TreeTab::click_node`,
  `TreeTab::dispatch_events`). `rweb::view::NativeView` does the same for a page compiled
  natively; the orders example's actions page gives the same bytes both ways (a test).
- `tools/rweb-bench`: times page loads of the orders example behind a loopback delay proxy, in
  the desktop browser (its `--smoke` run) and, for reference, in headless Chrome on the server's
  HTML (over the DevTools protocol); Markdown tables and the raw runs as JSON. Reports only.
- Guest pages: a page's logic as a core WebAssembly module (`docs/GUEST.md`, the contract),
  announced by the server and run by the desktop browser, which falls back to the interpreted
  page when the module cannot run.
  - `rweb-view`: the vocabulary's commands (`call`, `origin_get`, `store_get`, `store_set`,
    `store_remove`, `navigate`, `clipboard_read`, `clipboard_write`, `pick_file`,
    `cross_origin_get`) with their answers' outcomes, at vocabulary level 2; `rweb_view::guest`,
    the codec of the records a guest and its host exchange (the start record's fields are
    records with odd tags, so later levels can add fields); `vectors/06-guest.json`.
  - `rweb-runtime`: `guest`, the host side: `GuestState` with one transition function,
    `GuestPage` (the driver, the view through a `ViewReader`, requests carried out by the
    server function exchange and the capability code interpreted pages use), `ModuleHash` and
    `VerifiedModule` (BLAKE3), the `GuestEngine` traits, `GuestLimits` in `RuntimeLimits`,
    `Runtime::open_guest_page`. The runtime still builds for `wasm32-unknown-unknown` and has
    no engine.
  - `rweb-guest`: the native engine on Wasmtime (Cranelift; no WASI, component model or disk
    cache) with the contract's WebAssembly feature set and no other (`FEATURES`), each call
    with an epoch deadline (the epoch advances only while a deadline runs), memory and tables
    bounded for the whole instance, output limits, compiled modules cached by hash; tested
    with hostile modules written in WebAssembly text.
  - `rweb-sdk`: `rweb::guest`, an app's client build as a guest (a small executor, server
    function calls and capability uses as requests, renders through `NativeView`);
    `guest_pages!`; `#[page]` writes each interactive page's guest adapter; capability values
    gained asynchronous methods a guest uses (`OriginHttp::get`, `OriginKvStore::get`/`set`/
    `remove`, `Navigator::go`, `ClipboardRead::read`, `ClipboardWrite::write`,
    `FilePickerRead::pick`, `CrossOriginHttp::get`).
  - `tools/rweb-guest-build`: builds an app's guest module and prints its hash and size.
  - `examples/orders-guest`: the actions page as a guest; the example's `tests/guest.rs` runs it
    interpreted and as a guest against one server and compares every step.
  - The module's self-description, a custom section `rweb.guest` that `guest_pages!` writes
    (contract level, vocabulary level, routes); `log` output records (lines, error lines, a
    panic's message, which the SDK writes from a panic hook), shown in the page's console and
    kept when the call then traps.
  - `rweb-protocol`: the `GUEST_MODULE` frame (`0x40`, an optional extension, the stream's
    first frame: the module's hash, size and levels) and the `GUEST_INPUT` frame (`0x41`, right
    before the props: the page's input), with their phases in `StreamPhase`; the
    `/_rweb/guest/<hash>` path. A reader that does not know the frames sees the same stream
    without them.
  - `rweb-server`: `ServerConfig::with_guest` and `guest::GuestModule` (loaded at startup from
    its self-description, refused when the server cannot offer it); the frame for each page the
    module serves; the module at `/_rweb/guest/<hash>`, immutable. The server links no engine
    (a `cargo tree` check in CI). The orders example offers the module the build tool wrote.
  - `rweb-runtime`: `LoadedPage::guest`, `Runtime::with_guest_engine`,
    `Runtime::fetch_guest_module`, `CallFailed` (a failed call's output), `GuestPage::started`,
    `has_work` and `stale_answers`; the announced module handed over as soon as it arrives
    (`TabHandle::announced_module`); with a guest engine, a page whose stream announced a module
    is held with its code uncompiled (`TabState::Held`) and compiled only if its guest cannot
    run (`TabHandle::compile_held`); `Runtime::open_compiled_guest_page`; verified module bytes
    kept on disk beside the symbol caches (`cache::modules::ModuleStore`, per origin, bounded
    by `GuestLimits::max_stored_module_bytes`, read back through the fetch's check).
  - `rweb-guest`: Cranelift compiles in parallel on the engine's own thread pool, at
    optimisation level `none`; one compile at a time per engine, the rest first come first
    served (`CompileGate`).
  - `apps/rweb-browser`: runs announced guest pages on one engine per process
    (`rweb_browser::guest`: one state per tab, one mover, an epoch per navigation); the module
    fetched and compiled while the rest of the page's stream arrives, the guest started once
    both the compiled module and the page are there; the interpreted code compiled only for a
    fallback; fallbacks to the interpreted page; a guest that stopped keeps its last frame; a
    `stale` answer reloads the page once; `--interpreted`; devtools show what produces the
    page.
- `apps/rweb-browser`: `--smoke` may be repeated; the URLs load one after another in one tab of
  one process, one line each (`cli::SmokeRun`).
- The server's first frame of an interactive page:
  - `rweb-protocol`: the `FIRST_FRAME_ZSTD` frame (`0x42`, an optional extension: a view
    snapshot batch, after the code and before the guest input and the props), the
    `FRAME_ONLY` stream flag (bit 4; refused together with `CODE_ONLY`) and
    `RequestMode::FrameOnly` (`X-Rweb-Mode: frame`), with their phases in `StreamPhase`. A
    reader that does not know the frame sees the same stream without it.
  - `rweb-sdk`/`rweb-macros`: `#[page]` writes the guest adapter of each interactive page in
    every build and lists it as `PageMeta::first_frame`; `rweb::guest::first_frame` renders a
    page's first frame from its route values and props, through `NativeView`, running no task
    and granting no capability (`FirstFrameError`).
  - `rweb-server`: renders the first frame of each page the guest module serves and sends it
    in the page's stream; a render that fails or panics sends none (logged once per route);
    the frame's size, raw and compressed, at debug level against a first-flight budget and in
    `Server::first_frame` (`first_frame::FrameSize`, `FirstFrameOutcome`); frame-only requests
    (the route header and the frame, nothing else).
  - `rweb-runtime`: `StreamItem::FirstFrame`; a tab that runs guests keeps the frame with the
    page's id (`tab::FirstFrame`, `HeldPage::frame`, `TabInstance::first_frame`,
    `TabHandle::first_frame`, which resolves for the navigation that brought the frame only).
  - `apps/rweb-browser`: draws the frame as soon as it arrives, before the module is fetched;
    clicks on it wait (at most the guest's event bound) and go to the guest, or the
    interpreted page after a fallback, when its first frame is the same, and are dropped when
    it differs (counted and shown in devtools); a navigation, stop or close drops it
    (`guest::Framing`, moved by `GuestCell::apply` with the rest of the run). The smoke line
    adds `first-frame <ms>`; `rweb-bench` reads it (`first_frame_ms`).
- Document and 3D pages as data:
  - `rweb-protocol`: the `X-Rweb-Data` request header (`http::DataKind`, `DataKinds`), the
    `PAGE_DATA` stream flag (bit 5; at most one of `CODE_ONLY`, `FRAME_ONLY` and `PAGE_DATA`),
    the `DOCUMENT_ZSTD` (`0x43`) and `SCENE_ZSTD` (`0x44`) frames, optional extensions, and
    their phases in `StreamPhase` (`AwaitingData`, `SequenceError::CodeInPageData`); `Vary`
    names `X-Rweb-Data`; `PageSignature::data_kind`.
  - `rweb-sdk`/`rweb-macros`: one render per page: `PageMeta::load` takes `Wants` and returns
    `Loaded { props, rendered }`, the page called natively (`Rendered`: a document, a scene,
    or a description of the props) with typed failures (`RenderError`); `PageMeta::data`
    replaces `renders_document`; `rweb::data` encodes and decodes a page's value (postcard,
    bounded decoder).
  - `rweb-server`: a full load that asks for page data gets the route header and the page's
    value, nothing else, once the loader and the render finish; a loader failure sends its
    error alone and a render failure the stream any other client gets; frame-only requests
    answer document and 3D pages with their value; data sizes are kept with the first frames'
    (`FrameSize::kind`). HTML, Markdown, streams and frame-only answers use the one render.
  - `rweb-runtime`: `Runtime::with_page_data` sends the header and keeps a page that came as
    data as its value (`TabState::AwaitingData`, `tab::DataPage`, `TabInstance::data_page`,
    `StreamItem::Data`): nothing fetched, cached, compiled or run for it.
  - `apps/rweb-browser`: asks for both kinds and draws them from data; devtools say so.
- An interactive page asked for as HTML has its first frame in `<main>`, written with the same
  definition the wasm shell builds its DOM from: `rweb_view::html` (moved from the shell's
  `dom` module, which re-exports it), with one escape for element text and one for attribute
  values, which the server's document HTML uses too. A page whose first render fails keeps
  the document HTML.
- Connections kept open, and pages fetched ahead of a link being followed:
  - `rweb-runtime`, feature `native`: the fetcher keeps HTTP/1.1 connections per origin and
    reuses them (as it did HTTP/2), within `NativeLimits::max_connections_per_origin`,
    `max_connections` and `idle_timeout`; one pool moves each connection (idle, in use,
    shared). Only credentialed requests to the same origin share a connection. A request that
    failed on a kept connection is sent once more only when no byte of its answer came and it
    was never sent or is repeatable (`GET`, or `transport::Request::idempotent`, set for
    `#[server(idempotent)]` calls). `NativeFetcher::pool` counts connections;
    `transport::Response::reused` says whether an answer came on a kept one, and the transfer
    log (`TransferKind::Answer`) and devtools show it.
  - `rweb-protocol`: `HEADER_PURPOSE` (`X-Rweb-Purpose`), `PURPOSE_AHEAD`,
    `STATUS_AHEAD_DECLINED`; the page `Vary` value names `X-Rweb-Purpose`.
  - `rweb-server`: a frame-only request marked as fetched ahead is served (default) or declined
    with `503` before its loader runs (`ServerConfig::with_fetch_ahead`, `FetchAhead`), and
    counted (`Server::fetch_ahead`); the marker on any other request is a `400`.
  - `rweb-runtime`: `TabHandle::fetch_ahead`, `take_ahead` and `ahead`, module `ahead`
    (`AheadLimits` in `RuntimeLimits::ahead`, one store and one mover per held target, keyed by
    tab and generation), `Credentials::Ahead`, `transport::ahead_request`,
    `Runtime::with_fetch_ahead` / `set_fetch_ahead`; held answers count in the tab's memory
    (`MemoryUse::ahead`) and are dropped first when it is over its soft bound.
  - `rweb-flow`: `DocumentFlowEvent::LinkHovered`, `DocumentFlow::visible_links`,
    `Flow::visible_links`, `FlatBlock::link_targets`.
  - `apps/rweb-browser`: the window fetches ahead the link the pointer rests on and the first
    links in view once a document loaded, in the tab in front only; following a held link
    draws it at once and the load takes over (`guest::FrameMove::Hold`,
    `FramePhase::Ahead`, `TakenBy::Load`); `--no-fetch-ahead`, `--smoke-links`; devtools list
    what is held. `tools/rweb-bench` times link navigation with and without fetching ahead.
- TLS sessions resumed per origin, and connections opened ahead of a navigation:
  - `rweb-runtime`, feature `native`: what a server leaves for resumption is kept in memory by
    origin, never used or left by a request without credentials, and bounded
    (`NativeLimits::max_sessions_per_origin`, `max_sessions`, `max_session_bytes`,
    `session_lifetime`); no early data. `NativeFetcher::sessions` counts it, and
    `NativeFetcher::clear_origin` and `clear` forget it and close the pooled connections, as
    `CookieJar::clear_origin` and `clear` do in the fetchers that apply the jar.
  - `rweb-runtime`: `Runtime::connect_ahead` and `Fetcher::connect_ahead` open a connection
    (name, TCP, TLS) that the next request to the origin takes or waits for; `NotConnected`
    says why one was not opened; `Runtime::with_connect_ahead` / `set_connect_ahead`,
    `NativeLimits::max_ahead`, `max_ahead_per_minute`.
  - `apps/rweb-browser`: `Tabs::may_go` (module `ahead`) is the one place that decides what is
    done ahead of a navigation: a link of another origin the pointer rests on, or a typed
    address on an origin already shown, gets a connection. `--no-connect-ahead`; devtools say
    when it is off.
  - `tools/rweb-bench` times a request over TLS on a new, a resumed and an already open
    connection (`--connect`, `--no-connect`).
- A first visit's guest module travels in the page's own stream, so the page is interactive
  without a request of its own for the module:
  - `rweb-protocol`: `HEADER_GUESTS` (`X-Rweb-Guests`) and `HeldGuests` (hash prefixes of the
    origin's modules a client holds, bounded, read leniently); frame kind `GUEST_BYTES_ZSTD`
    (`0x45`, `Frame::GuestBytes`), the stream's last frame after the props, only when the
    `GUEST_MODULE` announcement says the bytes follow (`GuestModule::bytes`, `GuestBytes`,
    written only when set); `StreamPhase` awaits it and a stream that promised it is truncated
    without it; the page `Vary` value names `X-Rweb-Guests`.
  - `rweb-server`: the guest module is compressed once at startup and sent in the stream of a
    full load whose client lists its held modules and not this one, when its compressed size is
    at most `ServerConfig::module_in_stream_limit` (`with_module_in_stream_limit`, default
    `DEFAULT_MODULE_IN_STREAM_LIMIT`); never otherwise; `Server::modules_in_stream`,
    `module_in_stream_size`.
  - `rweb-runtime`: `cache::kept::ModuleKeep` holds verified modules per origin in memory over
    the disk store and lists them on full loads; `ModuleStore::held`; `Runtime::kept_guest_module`,
    `accept_streamed_module`; `fetch_guest_module` also says where the module came from
    (`guest::ModuleFrom`); `TabHandle::streamed_module` hands out a navigation's streamed bytes
    once, never across navigations; `TabHandle::announced_module` also resolves for a held page;
    `TransferKind::Module` in the transfer log.
  - `apps/rweb-browser`: the guest run takes its module from what it holds, the stream or a
    fetch, fetches once when streamed bytes do not arrive or do not check, and shows where the
    module came from in devtools.
- The wasm shell runs guest modules:
  - `rweb-host`: the guest host's core, out of `rweb-runtime` (which re-exports it at the old
    paths): the lifecycle, the limits, the interface checks, `GuestDriver` (one guest page
    over any `GuestEngine` and a `GuestHost` that carries out its requests),
    `module::read_interface` (a module's imports, exports, memories and tables from its bytes)
    and the view reader;
  - `apps/rweb-wasm-shell`: a host that adopts the first frame in the server's HTML (its DOM
    nodes taken over by node id when they are the frame, built again from it when not), runs
    the page's guest module with the browser's WebAssembly (`compileStreaming`) in a dedicated
    worker (`js/worker.js`, written into the served loader by `tools/rweb-shell-build` and
    started from a `blob:` URL, so the shell makes no request the head did not name) under the
    contract's limits (a timer per call that ends the
    worker; memory checked after each call), keeps the clicks made before the guest is ready
    (at most 64) and delivers or drops them by the rweb browser's takeover rules, carries out
    server function calls, origin `GET`s, the store and navigations, answers the rest
    `unsupported`, loads the page again once on a `stale` answer, and keeps the last frame (or
    the server's HTML) with a notice when the guest stops; it sets the `rweb-interactive`
    performance mark when the guest takes the page over;
  - `rweb-server`: the guest module and the shell's files served zstd-compressed to a client
    that accepts it (compressed once at startup; a shell file only where that makes it
    smaller), through one function;
  - the workspace's `shell` profile, for a small shell;
  - `tools/rweb-bench`: Chrome's "interactive" clock (the shell's mark) and `--shell-check`,
    the shell in headless Chrome against the example server and a guest that loops forever,
    with a cold load's requests from Chrome's network log and the keyboard path.
- Forms and text input, in the view format, both browsers, the server's HTML and the SDK:
  - `rweb-view`, vocabulary level 3: the elements `form`, `button`, `text_input`, `text_area`,
    `checkbox`, `switch`, `radio_group`, `select` and `option`, each with a declared fallback
    an older reader shows; their properties and roles; the value type `count`; the events
    `value`, `change` and `submit`; the limits `max_input_bytes`, `max_options`,
    `max_form_controls` and `max_submit_bytes`, with typed errors;
  - `rweb-view::control`: the user's side of a page's controls (`Controls`), used by every
    reader: edit counts, focus, an input method's uncommitted text, what each user action
    sends, and the one rule for whether a page's write to a control applies. A late answer
    never overwrites what the user typed after it, nor an input the user is in
    (`docs/VIEW.md`, section 14);
  - `rweb-view`: `Producer::saw` takes what the user did into the producer's tree;
    `html::shape` is the one definition of an element's HTML tag, attributes and text, for the
    server's HTML and the shell's DOM;
  - `rweb-sdk`: `rweb::ui` builders `form`, `button`, `text_input`, `text_area`, `checkbox`,
    `switch`, `radio_group` and `select`, with `on_input`, `on_change` and `on_submit`;
  - `rweb-host`: `GuestDriver::act`, `shown`, `edits` and `focus`; what the user did in a
    page's first frame is kept when its guest takes over, and reported once;
  - `apps/rweb-browser`: draws the controls and edits text in them, with the platform's input
    methods, selection and clipboard, focus by keyboard, and the same takeover;
  - `apps/rweb-wasm-shell`: the browser's own `<input>`, `<textarea>`, `<select>`, `<button>`
    and `<form>`; `rweb-bench --shell-check` types in and submits a form in Chrome;
  - `sdk/typescript`: a builder for each, the form rules and limits, and the same HTML;
  - `sdk/zig`: the elements and properties, with the form rules and limits checked in the page's
    tree; a page written with it hears of no edit yet;
  - `examples/orders`: a delivery form (`/orders/{id}/delivery`) that a server function checks
    and saves.
- Server-driven pages: an interactive page may keep its logic on its server
  (`docs/PROTOCOL.md`, section 11). The browser gets its first frame as data and no module,
  sends the page's events up, and applies the batches the server answers with, in the guest
  contract's records.
  - `rweb-protocol`: the `SERVER_PAGE` frame (`0x46`), `server_page` (the path, the headers, the
    token); `rweb-view`: `guest::answer`, the records of an answer;
  - `rweb-macros` and `rweb-sdk`: `#[page(.., runs = guest | server)]`, `meta::Runs`, and
    `rweb::request`: the request a loader or a server function runs for (its headers and
    cookies) and `refuse`, answered `403`; `GuestRuntime::{with_pages, set_waker, busy}`;
  - `rweb-server`: `POST /_rweb/page` and the table of the pages it drives, bounded
    (`PageLimits`), with idle expiry on an injected clock; `ServerConfig::with_page_runs`
    overrides where a page runs; the missing-module check at startup is for guest-run pages
    only; a new dependency, `getrandom`, for the tokens;
  - `rweb-host`: `GuestInstance::{more, pending}` for an instance that answers in parts,
    `GuestDriver::revision`, and the stop reasons and notices of a page whose server
    ended, refused, lost or stopped answering it;
  - `rweb-runtime`: `server_page`, such a page as a `GuestPage` with a remote instance;
    `Runtime::{open_server_page, set_timer, take_departures}`;
    `RuntimeLimits::{server_answer_time, max_answer_outputs}`; `HeldPage::runs`;
  - `apps/rweb-browser` runs them: loading while an answer is on its way, one reload per
    navigation when the server no longer has the page, and what devtools say of them;
  - the orders example runs its actions page either way (`RWEB_SERVER_DRIVEN=1`);
  - an interactive page that comes with neither a guest module nor a server that drives it is a
    page without logic: the tab holds it with its first frame (`HeldRuns::Nothing`), and
    `apps/rweb-browser` shows that frame, not interactive, and says so, where it said the page
    cannot run (which is left for such a page without a first frame).
- `apps/rweb-browser`: `--smoke-click KEY` clicks an element of each page of a smoke run and times
  the click to the drawn answer; `tools/rweb-bench` times it for the actions page as a guest and
  driven by its server.
- Forms on server-driven pages, with the rule for who owns an input's value kept over a network:
  - `rweb-host`: one queue for what the user does while a page is busy (its guest in a call, or
    its server's answer on its way): a text input's newest value takes the place of the one that
    waits, and clicks, changes and submits are never merged or dropped (`docs/VIEW.md`,
    section 14); `GuestInstance::max_input_bytes`, the most one call takes, with the rest sent
    next; `guest::{started_again, not_started_again, entered}`, the notices' words;
  - `rweb-view`: `Controls::restarted` moves what the user entered to a fresh first frame, by
    form, kind and name, and says what has no place there (`Restarted`, `Left`);
    `Controls::without_page`; `Limits::max_events_bytes`, the largest events request, which
    `PageLimits::max_body_bytes` now follows;
  - `apps/rweb-browser`: a page whose server no longer had it keeps what the user typed when it is
    started again, with the focus and the caret; a page that cannot be started again keeps its
    last frame with it;
  - `examples/orders`: `RWEB_SERVER_DRIVEN=1` runs the delivery form on the server too, and the
    server then needs no module; `tools/rweb-bench` times a submit of it (`--click` repeats);
  - `docs/PROTOCOL.md`, section 11.8: what a server in any language does with edit counts;
  - `apps/rweb-wasm-shell`: the same queue and the same size of a request in an ordinary browser; a
    page started again there, which is a new document, says that what the user had entered is gone
    (`rweb_host::guest::STARTED_AGAIN_EMPTY`), and `rweb-bench --shell-check` drives the delivery
    form by its server in Chrome.
- A guest module carries the identity of the app build it belongs to, and the server refuses a
  module built from other source:
  - `rweb-macros`: `#[page]` computes the crate's build identity when the crate is compiled (a
    BLAKE3 hash of its `Cargo.toml` and the files under its `src/`, by relative path, in path
    order, line endings normalized; the same in the server and the guest build), once per
    compile, and makes the compiler track every file it covers; `guest_pages!` writes it into
    the self-description and refuses pages that carry different identities;
  - `rweb-sdk`: `meta::BuildIdentity`, `PageMeta::build`, `guest::GuestPageDef::build`;
  - `rweb-view`: the self-description's optional `build` field (tag 5, 1 to 64 opaque bytes,
    once, after the routes; `section::MAX_BUILD_BYTES`, `GuestErrorKind::BuildLength`), and a
    vector of it;
  - `rweb-server`: `StartError::OtherSource`, when the module carries no identity, or another
    than the interactive pages it serves;
  - `tools/rweb-guest-build`: prints the module's build identity (`Built::build`).
- A server SDK in TypeScript for Node (`sdk/typescript`, a private package with no runtime
  dependencies; Node 20 or later): the view format's producer side written a second time, its
  tables generated from `vocabulary.json` (`npm run generate`; `npm run check-generated`
  fails on stale ones), checked against the conformance vectors and, on generated trees,
  against the Rust producer (`crates/rweb-view/tests/typescript.rs`): elements to build a
  tree with, canonical snapshots, the producer's patches, the retained tree, the text forms
  and the same HTML; frame streams at protocol major 2 with the first frame as a zstd frame
  (Node's own zstd where it has one, raw blocks otherwise); negotiation, route patterns with
  checked parameters and every answer of a page without a guest module as the Rust server
  gives it, served by Node's `http` module. `examples/node-pages` is one page written with it;
  `apps/rweb-browser/tests/node_pages.rs` loads it in the client runtime next to the same page
  served by the Rust server. CI runs the package on Node 20 and 24.
- Pages whose logic is written in TypeScript and runs in Node (`sdk/typescript`), driven by the
  desktop browser as any server-driven page, with no change to it. The server's side of
  `docs/PROTOCOL.md`, section 11, written a second time from the documents:
  - `livePage`: a page as plain functions over a state (`start`, `render`, handlers of clicks,
    values, changes and submits by the node's key, `opened`), `async` handlers that draw on the
    way, `Refusal`, and the request that carried each event for checking who is asking;
  - the browser's store and navigation (`store_get`, `store_set`, `store_remove`, `navigate`)
    and its console; the other commands are not offered yet;
  - a table of open pages with one mover, bounded in number, in what waits and in the size of a
    request, with idle expiry on an injected clock (`ManualClock` for tests), and tokens from
    Node's `crypto`;
  - `examples/node-pages`: `/basket` and `/note`; `apps/rweb-browser/tests/node_driven.rs` takes
    the browser through `/basket` and the same page written in Rust, compares every tree and the
    bytes of the answers, and sends both servers hostile requests;
  - `docs/SERVER_DRIVEN.md`: how a server in any language drives a page;
  - `rweb-view`: `vectors/09-answers.json`, the conformance vectors of an answer.
- `docs/VIEW.md` defines a tree's HTML (section 13); `docs/PROTOCOL.md` says which of several
  equally specific media ranges counts, the qvalue forms `0.` and `1.`, how several `Accept`
  headers combine, and exactly what a page's HTML holds.
- Guests written in another language: `sdk/zig`, a Zig SDK written from `docs/GUEST.md` and
  `docs/VIEW.md` alone (record reader and writer with every length checked, a retained tree
  whose changes are the call's patch, the start record, requests and answers, the entry points,
  a build step writing the self-description, tables generated from the vocabulary file with a
  staleness check, tests against the shared conformance vectors), and `examples/zig-guest`, a
  counter with a reset kept in the origin's store and a list of keyed rows, written with it.
  The module is committed and `zig build check` fails when it is stale; the Rust app only
  declares the page (`#[page]` with an empty body) and registers it without a build identity,
  which would not cover the Zig source. Its tests run it on Wasmtime call by call
  and in the native runtime; the browser's window test and `rweb-bench --shell-check` run it
  too, and CI has a Zig job.
- The wasm shell drives a page whose logic stays on its server: such a page is interactive in an
  ordinary browser too, with no module and no worker (`docs/WEB.md`).
  - `rweb-host`: `server_page`, how such a page is driven, out of `rweb-runtime` (the exchange,
    its bounds, the retry, the leave, the opening of a page from its stream; `ServerLink` is what
    a client supplies), and `stream::decompress`, the bounded decompression of a stream's
    frames; `rweb-runtime` calls both and behaves as before;
  - `rweb-server`: the HTML of such a page loads the shell, and its boot data says
    `"runs":"server"` in place of a guest;
  - `apps/rweb-wasm-shell`: takes the HTML's first frame over, asks for the page's stream, and
    sends the page's events up with `fetch`; loads the page again once when its server no
    longer has it (`STARTED_AGAIN`, then `NOT_LIVE`); tells the server when the page is left, and
    loads a page that was left again when the browser shows it from memory, as it now does for
    any page left by a navigation of its own;
  - `rweb-bench --shell-check` checks it in headless Chrome, with every answer held, lost or
    replaced by the check.

- Text, links and images in interactive pages, in the view format, both browsers, the server's HTML
  and the SDKs:
  - `rweb-view`, vocabulary level 4: the elements `paragraph`, `heading`, `strong`, `emphasis`,
    `code`, `link`, `image` and `link_box`, each with a declared fallback; the properties `href`,
    `heading_level`, `src`, `image_width` and `image_height`; the value type `url`; the limits
    `max_runs`, `max_url_bytes`, `max_image_side` and `max_images`, with typed errors
    (`docs/VIEW.md`, section 15);
  - `rweb-view::url`: the one definition of the URLs a page or document may name, checked where a
    batch is read; the schemes and characters are in `vocabulary.json`, so the TypeScript and Zig
    packages have the same ones. A link is followed by the browser and is no event;
  - `rweb-sdk`: `rweb::ui` builders `paragraph`, `heading`, `strong`, `emphasis`, `code`, `link`,
    `image` and `link_box`;
  - `rweb-flow`: `text::{StyledText, TextFlow}` and the element `gpui::TextView`, one text laid
    out as a document's paragraph is; `DocumentFlow::{image_sources, set_images, has_image}`;
  - `rweb-3d`: `loader::ImageHead`, an image file's size read and bounded before it is decoded;
    `gpui::decode_for_window`; `glb::png`;
  - `rweb-runtime`: `RuntimeLimits::max_image_bytes`;
  - `apps/rweb-browser`: draws them; follows a page's links as a document's and fetches them ahead
    by the same rules; loads a page's images from its own origin, bounded, each in the box the
    page says;
  - `apps/rweb-wasm-shell`: `<p>`, `<h1>` to `<h6>`, `<strong>`, `<em>`, `<code>`, `<a href>` and
    `<img>`; `rweb-bench --shell-check` follows the links in Chrome, with scripts and without;
  - `sdk/typescript`: a builder for each, also for pages with logic, the rules and limits, and the
    same HTML; `/basket` in `examples/node-pages` has a heading and text with a link;
  - `sdk/zig`: the elements and properties, with the rules and limits checked in the page's tree;
  - `examples/orders`: a page about an order (`/orders/{id}/about`), with controls beside the text.
- Frame streams of plain frames, for a client that has no decompressor of its own: it asks with
  `Accept: application/x-rweb-frame;frames=plain`, and gets the first frame, document or scene in
  the kinds `FIRST_FRAME`, `DOCUMENT` and `SCENE`, never a module's bytes, in a response that HTTP's
  content coding may compress. Both servers do it; `crates/rweb-protocol/vectors/frames.json` holds
  the rows they and the readers share. A client that does not ask gets the bytes it always got.
- `rweb-view`: `Controls::entered` writes what the user entered in a page as a small snapshot, and
  `Controls::restarted_from` puts it in a fresh first frame by the rule of `Controls::restarted`, for
  a reader that starts a page again in another document.
- `rweb-protocol`: `vectors/server-driven.json`, what a server of server-driven pages answers to
  the requests a browser sends it and to those none does, as data for a server in any language
  (`docs/SERVER_DRIVEN.md`, section 7). `apps/rweb-browser/tests/node_driven.rs` holds the Rust
  server and the TypeScript one to it, in place of the table it had.
- `docs/PROTOCOL.md`, section 11, says what it left open: a server takes at least 2,048 events in
  one request (`sdk/typescript` took 256); what a page hears of a report with the edit count it
  knows and another value, and of one with a lower count; what a submit's handler reads; and that a
  page whose load was given up before it was named ends at once.
- `rweb-view`: `control::taken`, what a page's view takes of an event that came up.
  `rweb-sdk`: `ClickError::NotTaken`.
- `apps/rweb-browser`: an interactive page taller than the page area scrolls, with the keys a
  document scrolls with, the wheel and a trackpad. The browser keeps where it is scrolled to
  (`scroll::Scrolls`) and tells the page nothing of it; what gets the focus with the keyboard is
  brought into view, a link scrolled into view is fetched ahead like the first ones, and going
  back or forward to the page restores its place as a document's.
- Scroll containers and long lists in interactive pages, in the view format, both browsers, the
  server's HTML and the SDKs (`docs/VIEW.md`, section 16):
  - `rweb-view`, vocabulary level 5: the elements `scroll`, `list`, `row` and `list_rest`, each
    with a box for an older reader; the properties `scroll_axis`, `max_height`, `total_rows`,
    `row_height` and `row_index`; the event `viewport`; the limits `max_list_rows`,
    `max_total_rows`, `max_row_height`, `max_list_height` and `max_list_depth`, with typed errors;
  - `rweb-view::list`: the one definition of where a list's rows are, which of them are needed for
    what is in view, and what keeps its place when they change; both browsers use it;
  - `rweb-host`: `GuestDriver::viewport`; a viewport event that waits is replaced by a newer one
    of the same list;
  - `rweb-sdk`: `rweb::ui` builders `scroll`, `list`, `row` and `list_rest`, `.more(href, text)`,
    `.on_viewport` and `ViewportEvent`;
  - `apps/rweb-browser`: containers scroll with the wheel and the keyboard, the innermost first,
    then what is around it; a list has room for all its rows, draws those the page holds and asks
    for those near the view; what the user reads stays where it is when rows come, go or turn out
    higher, and going back to the page shows the same row;
  - `apps/rweb-wasm-shell`: containers are `overflow`, and lists follow the same rules in the DOM;
    without scripts a list shows the rows it holds, says how many there are, and links to the
    others; `rweb-bench --shell-check` scrolls one in Chrome, run by its guest and by its server;
  - `sdk/typescript`: a builder for each, the `viewport` handler of a page with logic, the rules
    and limits, and the same HTML;
  - `sdk/zig`: the elements and properties with their rules and limits, and `viewport` for a page;
  - `examples/orders`: an archive of 12,000 orders as one long list (`/archive`), each with a page
    of its own, and pages that list them all for a reader without scripts.
- `rweb-guest`, feature `test-support` (off by default): `WasmtimeEngine::with_time_held`,
  `hold_time` and `let_time_pass`, so a test holds the clock its guests' time budgets are on.
- Behaviours a page declares and the browser carries out with no page code and no request, on a page
  that runs in the browser and on one its server drives (`docs/VIEW.md`, section 17):
  - `rweb-view`, vocabulary level 5: styles of states (`hover_background` and fifteen more), the
    element `disclosure` with `toggles`, `quiet_time` and `shortcut`; `behaviour::{StateStyle,
    Shortcut}`, `Controls::{hidden, tick, next_report, shortcut}`; the limits `max_state_styles`,
    `max_disclosures` and `max_shortcuts`, with typed errors; the vocabulary's lists of states, of
    keys a page may bind and of keys it may not; `html::stylesheet`; `vectors/13-behaviours.json`;
  - `rweb-host`: `GuestHost::now`, the clock a quiet time is measured by, and `GuestDriver::{tick,
    next_report}`;
  - `rweb-sdk`: `rweb::ui` builders `disclosure`, `Div::{hover, focus, pressed, when_disabled}`,
    `quiet_time` and `shortcut`;
  - `apps/rweb-browser`: draws and carries out all four; its own shortcuts are bound from the
    vocabulary's list;
  - `apps/rweb-wasm-shell`: state styles are CSS of a style sheet in the page's head, disclosures
    set `aria-expanded`, `aria-controls` and `hidden`, and there is one `keydown` listener. What the
    user opened or closed stays so in a page that is loaded again (`Controls::entered`), and is no
    reason not to load it (`Controls::has_entries`);
  - `sdk/typescript` and `sdk/zig`: the elements, properties, rules and limits, and the HTML;
  - among scroll containers and long lists: a disclosure may toggle either, or a row; a list that is
    hidden is asked no rows for (`GuestDriver::viewport` refuses it), in both browsers;
    `behaviour::walk` gives the nodes of a tree with whether each shows, and `GuestHost::drawn` gets
    the page's controls;
  - `rweb-protocol`: `vectors/server-driven.json` has a disclosure whose page asks to hear of it
    once, as `/basket` in `examples/node-pages` does;
  - `examples/orders`: a page that finds the items of an order (`/orders/{id}/items`), with all four;
    `rweb-bench --shell-check` uses it in Chrome, run by its guest and driven by its server.
- Templates in the view format: a subtree is sent once, with holes for what differs, and each row that
  is like it as what fills them (`docs/VIEW.md`, section 20):
  - `rweb-view`, vocabulary level 7: the operations `template` and `use_template` (`Op::Template`,
    `Op::UseTemplate`), which a reader writes out as the plain operations they stand for before it
    checks them, so the tree, the controls and `Applied::ops` know nothing of them;
    `Tree::templates`, what the next patch may use; `Template::of` and `Template::values`, for a
    producer that is written by hand; `Attach`, `HoleValue`, `TemplateId` and
    `TemplateUse`; the limits `max_templates`, `max_template_bytes`, `max_template_nodes`,
    `max_template_holes` and `max_hole_bytes`, with typed errors, and no template in a content page
    (`Limits::CONTENT`); `vectors/17-templates.json`;
  - `rweb-view`: `Producer::for_level`, for a reader whose vocabulary level is known: from
    `template::LEVEL` on, rows of a list that have the same elements and properties in the same
    places go as uses of templates wherever that takes fewer bytes, and what a reader writes out is
    the batch of `Producer::new`, operation for operation; `vectors/18-rows.json`, what that makes of
    a few pages, for a producer in any language (steps with `produced`);
  - `rweb-sdk`: every page of `rweb::ui` sends its lists that way under a host that says it reads
    them, with nothing for its author to do: a guest is told the level in its start record;
    `NativeView::for_level` and `guest::first_frame_for_level`, `first_frame` being the one for a
    reader of any level; a module says it needs level 6 (`vocab::NEEDED_LEVEL`), so it runs in a host
    that knows no templates;
  - `rweb-server`: the rows of a page's lists go that way to a client whose `Accept` names level 7 or
    later, in the page's first frame and, when the server drives it, in everything it sends as long as
    it is open. Any other client gets what it did, and so does who asks for the HTML
    (`docs/PROTOCOL.md`, sections 1 and 11.1);
  - `rweb-protocol`: `http::accept_plain_level`, for a client that takes its frames plain and says
    which level it reads; `rweb-host`'s `stream_headers` and the wasm shell's loader say theirs, as
    the rweb browser does already;
  - `sdk/typescript`: the same for a page served from Node, by the same rule and with the same bytes, in
    its first frame and in every answer: `new Producer(limits, level)`, the option `level` of a `PageRun`,
    `Produced.plainLength`; `Template`, with `Template.of` and `values`; `Tree` reads both operations
    with the reader's limits and errors, and `CONTENT_LIMITS` allows no template;
  - `sdk/zig`: `Tree.template` and `Tree.use`, with which a page makes its rows by a template it
    declares. The host is sent uses of it when its start record names level 7 or later, else the plain
    nodes; `Batch.template` and `Batch.useTemplate` write the records. `examples/zig-guest` makes its
    rows that way;
  - `rweb-host`, `rweb-browser`: an answer of a page's server that holds many batches no longer keeps the
    window from drawing and from hearing the user until all of it is shown: each output is a turn of its
    own.
- Texts to read (articles, documentation, descriptions) as view trees, which any language can write,
  and sent a screen at a time (`docs/VIEW.md`, section 19; `docs/PROTOCOL.md`, section 4.12):
  - `rweb-view`, vocabulary level 6: the elements `article`, `item_list`, `item`, `quote`,
    `code_block`, `table`, `table_row`, `table_cell`, `rule`, `figure`, `picture` and `struck`, each
    with a fallback an older reader shows; the properties `title`, `list_start`, `language`,
    `header_row`, `text_align`, `as_written`, `italic`, `monospace` and `strikethrough`; the limits
    `max_block_depth`, `max_table_rows` and `max_table_columns`, with typed errors, and
    `Limits::CONTENT`; `text::runs` and `text::collapses`; HTML that is the real elements;
    `vectors/16-article.json`;
  - `rweb-protocol`: the frames `CONTENT_ZSTD`, `CONTENT` and `CONTENT_END`; the `level` parameter of
    the frame media type, with which a client says which vocabulary it reads (`http::asked_level`,
    `accept_level`);
  - `rweb-view`: `encode_sized` and `batches`, for a payload of several batches, and `Tree::images`;
  - `rweb-sdk`: `rweb::doc::content`: a `Document` as view trees, one for each block, cut between any
    two of them (`Content`), and the bounded reader of them (`ContentReader`);
    `Rendered::into_document`;
  - `rweb-server`: a document page goes in parts to a client that reads them, the first within the
    first flight and written before the rest is compressed, each after it larger than the one before
    up to a bound; any other client gets `DOCUMENT_ZSTD` as before;
  - `rweb-runtime`: a page that arrives in parts shows from its first (`tab::Growth`,
    `TabHandle::moved`), and what is there already is shown at once, up to a bound for each turn
    (`tab::TURN_BYTES`); `TabInstance::grown` gives whoever draws it only what is new; one whose rest
    does not come stays, with `TabError::Cut` as its banner;
  - `rweb-flow`: `Flow::append` and `DocumentFlow::append`: blocks after the ones there are, with the
    place, the selection and the matches kept;
  - `apps/rweb-browser`: draws a content page with the document view while it arrives, and an
    interactive page may hold the elements too, as the wasm shell's and the Zig package's may;
  - `sdk/typescript`: a builder for each element, `contentPage`, which serves an article to the rweb
    browser in parts, to an ordinary browser as HTML with no script, and as Markdown;
    `examples/node-pages` has a short article (`/guide`) and a long one (`/handbook/{chapters}`).
- A page driven by its server shows what changes there with no event of its user
  (`docs/PROTOCOL.md`, section 11.9). The client leaves one request with the server, which answers it
  once the page has drawn, over HTTP/1.1 or HTTP/2, with nothing but the exchange there was:
  - `rweb-protocol`: `HEADER_WAIT` (`X-Rweb-Wait`), `HEADER_TAKEN` (`X-Rweb-Taken`) and
    `parse_taken`; `vectors/server-driven.json` has exchanges of such a page, with two clients;
  - `rweb-view`: the answer record `watching` (`AnswerRecord::Watching`, tag 5), which a client that
    does not know it skips;
  - `rweb-sdk`: `rweb::watch` awaits a change that may never come, and `GuestRuntime::watching`;
  - `rweb-server`: held requests, `PageLimits::{wait_bound, push_interval}` and `Server::stopping`;
  - `rweb-host`: `GuestInstance::{watches, poll_own, set_shown}` and `GuestDriver::{watches, listen,
    set_shown}`, with the same on `rweb-runtime`'s `GuestPage`; what comes by itself goes through the
    code an answer does, so it takes nothing the user typed, opened or has the focus in;
  - `apps/rweb-browser` (`BrowserTab::changes`) and `apps/rweb-wasm-shell` show such pages as they
    change; one behind another tab, or in a hidden one, leaves no request and catches up in front;
  - `sdk/typescript`: `watch` in a `livePage`, and the limits `waitBound` and `pushInterval`;
  - `examples/orders` and `examples/node-pages`: where the parcel of an order is
    (`/orders/{id}/parcel`); `rweb-bench --shell-check` uses it in Chrome.
- What a page shows over itself, opened and closed with no page code and no request (`docs/VIEW.md`,
  section 18), and timers, by which a page is called when nobody does anything (`docs/GUEST.md`, section 4):
  - `rweb-view`, vocabulary level 6: the elements `dialog`, `popover` and `menu`, each toggled by a
    `disclosure`; the properties `anchor`, `side`, `side_align`, `must_answer`, `closes` and `tooltip`; the event
    `timer`; the commands `start_timer` and `stop_timer`; `overlay::{place, item, tooltip, OverlayKey}`,
    `Tree::{overlay, overlays}`, `Controls::{open_overlays, modal, is_inert, overlay_key, focus_moves}`,
    `Action::{Press, Dismiss}`; the limit `max_open_overlays` and typed errors;
    `Event::node` is an `Option`, since a timer is no node's; `vectors/14-overlays.json` and
    `15-timer-events.json`;
  - `rweb-host`: `GuestDriver` runs a page's timers by `GuestHost::now`, but for a page that is not
    shown (`set_shown`); `next_report` is `next_due` now, for both;
  - `rweb-sdk`: `rweb::ui` builders `dialog`, `popover` and `menu`, `Div::{anchor, side, side_align,
    must_answer, closes, tooltip}`, and `rweb::timer::{after, every}`;
  - `apps/rweb-browser`: draws them in the page area alone; the timers of a page behind another tab wait;
  - `apps/rweb-wasm-shell`: a dialog is shown with `showModal` and a popover or menu with the popover
    attribute, where the browser has them; the timers of a page that is not visible wait;
  - `sdk/typescript`: the elements and their rules, `ctx.timer`, `ctx.stopTimer` and the handlers
    `on.timer`; `sdk/zig`: the same, with `Page.startTimer`, `Page.stopTimer` and the page's `timer`;
  - `examples/orders`: the page of an order's shipping (`/orders/{id}/shipping`), with all of it;
    `rweb-bench --shell-check` uses it in Chrome, run by its guest and driven by its server.
- Several guest modules in one app, so that a visitor has only the code of the pages they use
  (`docs/SERVER.md`, section 5, "Several guest modules"):
  - `rweb-server`: `ServerConfig::with_guests`, and `with_guest` once for each module. A page is
    announced, preloaded and streamed with the module that lists it; each has its address, its
    compressed form and its bound in a stream. A page in two of them is `StartError::DuplicatePages`,
    which names the route and the modules. `Server::page_schema` gives the schema hash a page calls a
    server function with: its own module's, so a deployment that changes one module leaves the pages
    of the others as they are. A module that runs no page, since the server drives all of its pages,
    has no current hash: a page of it that was loaded before is loaded again;
  - `rweb-runtime`: `module_state`, the one home of how each module of each origin stands (absent,
    fetching, compiling, ready, failed), and `Runtime::compiled_module`, which has one ready to run:
    pages that need it at the same time share one request and one compile, and a failure is not
    handed to the page that asks next. `Runtime::module_state` and `module_states` tell of it, and
    the browser's devtools list the modules of the page's origin;
  - `examples/orders` has two: `examples/orders-guest` and `examples/orders-fulfillment-guest`.
    `RWEB_GUEST_MODULE` lists files, separated as in `PATH`, and a server that lacks a module, or
    has one of other source, names the command that builds it (for a page in two of them, the command
    of each);
  - `rweb-bench --shell-check` follows a link from a page of one module to a page of the other in
    Chrome, and back.
- A 3D scene as bytes that any language can write (`docs/SCENE.md`): a camera, lights, models by their
  address, a background and a shader, with limits, a version and a name for every error:
  - `rweb-protocol`: the frames `SCENE_DESC_ZSTD` and `SCENE_DESC`, allowed where `SCENE_ZSTD` and
    `SCENE` are; the `scene` parameter of the frame media type, with which a client says which version
    it reads (`http::asked_scene`, `accept_frames`); `url::is_origin_path`, the rule for the address
    of a model or an image; `vectors/scene.json`, for a writer or a reader in any language;
  - `rweb-sdk`: `rweb::scene::wire`: `encode`, `decode`, the limits and `SceneError`. A page builds its
    `Scene3dDesc` as before;
  - `rweb-server`: a 3D page's scene goes in this form to a client that says it reads it, full,
    frame-only and plain streams alike; to any other client, and when the scene has no such form,
    it goes as before. Why a scene has none is a warning in the log, once per route;
  - `rweb-runtime`: asks for pages with the version it reads, and shows a scene that comes in either
    form; one that breaks the form is a load error that says what is wrong. The desktop browser draws
    the same of both;
  - `sdk/typescript`: `scenePage`, a page that shows a scene and says the same in words, for whoever
    gets no scene; `encodeScene`, which refuses a member that a scene does not have, `decodeScene` and
    `SceneError`; `FrameWriter.scene`, `askedScene`, `isOriginPath`;
  - `examples/node-pages`: the showroom of the orders example (`/showroom`), with models it makes when it
    starts; `rweb-bench --shell-check` reads it in Chrome, in words.
- Several web surfaces of a window shown at once, each in a place of its own (`docs/WEBVIEW.md`). The
  browser's window still shows one page at a time:
  - `rweb-webview`: `SurfaceMove::SetShown` shows up to 4 surfaces (`MAX_SHOWN_SURFACES`) and no other,
    and wakes those that sleep; more, or a closed one among them, are refused and nothing changes
    (`MoveError::TooManyShown`). `SurfaceMove::OpenBeside` opens one beside those shown, and
    `SurfaceMove::SetInFlight` hides one alone while its tab moves on or off the screen.
    `SurfacePool::all_shown`; `SurfacePool::shown` is the one shown when it is alone;
  - `apps/rweb-browser`: `WebSurfaces::set_shown`, `set_in_flight` and `place_many` say which tabs are on
    the screen, which of them move and where each is; only the web views whose own place changed
    move. A page a tab opens later is shown, placed and hidden as its tab is then.
- `rweb-browser`: the model of a stage where several pages show at once (`docs/BROWSER.md`, "Desks and
  the stage"):
  - `desks`: up to nine desks, each with its tabs and at most four of them as squares on its stage.
    `Tabs::apply` makes every change and says what the window has to carry out, or why it cannot be
    done. A fifth square docks the oldest one, whose very place it takes, and closes nothing; the results
    of a search open in one square beside it, with its history; a locked square is not read by others
    (`Tabs::read_square`). A desk remembers its stage when one square gets it alone or a new tab opens,
    and puts it back, sizes too, when the user goes back or closes the only square (`Desk::before`). A
    docked tab comes back to the side and size it had (`StageMove::BringBack`). On a stage of 2140 pixels
    or more three squares are three columns;
  - `bsp`: how the stage is split, where each square and gutter is, what a drop at a point does, and
    which square is next in a direction;
  - `flight`: the curve a tab flies along between the bar and the stage, and the spring that takes a
    square to its place, computed from the caller's times;
  - `find`: `StageFind`, one query for every square on screen, which counts what was found in what they
    show now (`BrowserTab::revision` says when that may have changed) and says which match is next
    through all of them (`Tabs::find_step`), and `find_in_page`, which searches what an interactive page
    shows (`PageFrame::shown_texts`);
  - `ahead`: `Tabs::may_go` works for a link of any square on screen, and `MayGo::InView` is for a link
    that is only in view, in the active tab alone;
  - `BrowserTab::read_link` and `BrowserTab::open_link`: a link of one tab's page, opened in another
    with the cookies a link carries. The links of an HTML page cannot be read.
- `apps/rweb-browser`: the window draws every square of a desk's stage, each with its own header,
  prompts and page (`docs/BROWSER.md`, "The stage in the window"). The buttons in a header of several squares
  put its square in the bar, show it alone and close it, and the pointer does the rest:
  - `drag`: a tab is dragged by its pill in the bar, or a square by its header, to an edge of a square, to
    its middle or onto the bar, with a mark where it will be that says what comes of it, and on a full stage
    one on the square that goes for it. A gutter follows the pointer, and the bar goes
    to the edge of the window it is dragged to. Escape gives up what is dragged. A double click on a header
    is for one square alone and back, and one beside the squares spreads them evenly. `Desks::would_dock`
    says which square a drop on a full stage would send to the bar;
  - `BrowserWindow::apply_stage` makes a move, and pages, web views, timers and the keyboard focus
    follow. A page stays as it is wherever its square goes, a field with its caret and a menu too;
  - a press makes its square the active one, and Tab goes from one square into the next, and then through
    the browser's own buttons;
  - each web view shows in its own square. `NativeWebViews::focused` says which one has the keyboard, and
    a shortcut goes to its tab (`Tabs::tab_of_surface`);
  - a tab is hidden exactly while it is not on screen, and a narrow window moves what it shows only when
    the active square would not show;
  - a web view that comes on the screen shows when its square was drawn, never over a neighbour
    (`WebSurfaces::place_many`);
  - a bar in the place of the tab strip, at any edge of the window (`Desks::bar_edge`), beside the stage as a
    rail, with the desks as dots and the tabs as pills: filled while the tab is on screen, an outline while
    it is docked. The pills of a bar all have one width, and scroll where the least does not fit; closing one
    after the other needs no move of the pointer, and a double click closes one. A click on a pill brings its
    tab in the place of the active square, with command or control held beside the squares. Signs of their own
    say that the page of a docked tab asks for a permission, did not come, loads or came since it was last
    seen, and the same of the answer in a conversation, a ring that a page on that desk asks
    (`Tabs::meanwhile`, `Tabs::asks_on`). A desk beyond the third goes
    when nothing is left on it. Buttons at its end put the stage back as it was, bring the docked tabs on it
    or show the active square alone, in a narrow window show two squares or one, and open the menu.
    `BrowserWindow::stage_layout` and `bar_places` say where the squares, the bar and its pills are;
  - what changes its place is seen to go there: squares on a spring, with round corners and a border that
    says which is active, and tabs as cards between their pills and their squares. A page is laid out once
    for it, its web view is hidden while its tab flies or its square crosses another, and the keyboard is
    where it was when it landed. A key pressed meanwhile is for the page that was called, unless it is a
    shortcut of the browser's, and a click for nothing that something lies over. Nothing moves where the
    system is set to less motion, and no frame is drawn for motion while nothing moves
    (`BrowserWindow::is_moving`);
  - a header is one row, as high whatever it shows, with as much as its width has room for
    (`header::HeaderRoom`): the badge, the host and the lock are in every one, and back, forward and reload
    stay longer than the buttons that put the square in the bar, show it alone or close it, which one square
    alone does not have. How far a load has come is a line along its edge;
  - what a page asks for can be read and answered however small its square is: the page area gives way
    to it, and then it scrolls. "Deny" is the first answer. `BrowserWindow::focus_prompt` brings the
    keyboard to it, and it stays in sight where the rest scrolls. An answer counts for the request it was
    given to, once that was in sight for half a second in a square that rests: a click that began before, and
    the second one of a double click, answer nothing. What was granted stands below, each with "Stop allowing";
  - the text of a document is a column of at most 820 pixels in the browser, 760 before;
  - the engine popover is an overlay of the window's (`layers::Overlay`), below its square's header: it has
    the keyboard while it is open, a click beside it closes it, and then what had the keyboard has it again:
    a page, find, an answer to a prompt, an address being typed, a web view, a tab in the bar, a button. Escape closes one thing at a
    time, also with the focus in a document;
  - an address is typed until Enter, Escape or a press beside it, whatever a key or a command did meanwhile;
  - a document has the keyboard as soon as it is there and nothing else has, so the keys that scroll do that
    without a click first. A square is the active one while the keyboard is on a button of its header, so
    commands are for it. `f6` and `shift-f6` go round the page, what it asks for, the address, find and the
    active tab (`around::Part`), from wherever the focus is, and Escape on a button of the browser's goes
    back to the page. The desks are one stop of Tab and the tabs another, with the arrows, Home, End, Enter and
    Delete for them, and the buttons beside the address and beside find come right after the field;
  - the browser's commands are one list (`gpui::COMMANDS`; `docs/BROWSER.md`, "Commands"), of which the
    application's menus and a sheet of shortcuts (`secondary-?`) are made, which says what the pointer does
    too, and a short menu with fixed places: new are those that dock, spread, move, resize and lock squares,
    those of the desks and of the bar's edge, and the one that goes to what a page asks for. A row that
    cannot be done now stays where it is, and is no button. `secondary-d` puts the active square in the bar
    and, beside one alone, brings the last one back, which `secondary-shift-d` does at any time. These,
    `secondary-1` to `-9` and `secondary-alt` with an arrow are keys of the browser's now. Find and devtools
    are in the menu, and have no button in a header any more. Cut, copy, paste and select all of the
    application's menus work in the browser's text fields too;
  - the keys other browsers have. `ctrl-tab` and `ctrl-shift-tab`, or `ctrl-pagedown` and `ctrl-pageup`, go
    along the bar and round at its end, and a docked tab takes the place of the active square
    (`Desks::to_step`). `f5` reloads and `f12` is for devtools, beside the keys they had.
    `secondary-alt-enter` is for one square alone and the stage as it was. The buttons of the mouse that go back and
    forward do so in the square under the pointer;
  - `secondary-shift-t` opens the tab closed last again (`closed`; `docs/BROWSER.md`, "Closed tabs"): the
    last ten, with their history and the place in each page, or their conversation, the size of their text,
    the lock, the squares they leave out, the desk and the place in the bar (`Tabs::to_reopen`,
    `StageMove::Reopen`, `BrowserTab::reopen`). It is in memory only. What was locked or left out by the key such a tab had is by
    the one it has now, and the other way round (`Desks::is_locked`, `Desks::leaves_out`); what was picked of
    it for a conversation, and what one was told of it, is of the tab it is now (`AiConversation::came_back`);
  - the right button, or `shift-f10`, opens a menu of what it is pressed on (`about`; `docs/BROWSER.md`,
    "The menus of the right button"): a tab in the bar, a page, a link in it. New for it are a tab that goes
    to another desk (`StageMove::MoveToDesk`) and a link that opens in a tab of its own, beside its square
    or in the bar (`StageMove::OpenLink`), as locked as that square. `BrowserTab::link_address` says where a
    link leads. An interactive page is told nothing of the right button, and an HTML page keeps its own menu;
  - find goes through every document and every interactive page on the stage (`docs/BROWSER.md`, "Find and
    copy"). Its row is the window's, above the stage; each header says how much was found in its
    square, or that it was not searched, as an HTML page or a 3D scene. The row says which hit of how many
    is the current one, and how many pages were left out, and a screen reader is told so once the user has
    stopped typing. Enter goes from match to match through all of
    them. While the user types only the active
    square scrolls, and a word is found where its first letters were. `BrowserWindow::find_text`,
    `find_step` and `close_find` do the same for a program.
    The row is left out where a prompt could not be answered beside it (`Tabs::find_gives_way`);
  - what is found in an interactive page is marked in its texts and moves nothing there. A match gone to
    comes into view through every container it is in, and stays the current one while the page changes
    around it;
  - the window opens as it was left: light or dark, with the bar at its edge, as large as it was and
    maximized if it was (`window_file`, `BrowserWindow::with_file`, `gpui::window_options`; `docs/BROWSER.md`,
    "Storage"). It can be no smaller than 440 by 300 pixels;
  - it has its desks and tabs again at the next start, unless that is with an address (`docs/BROWSER.md`,
    "Starting" and "Storage"; `docs/SECURITY.md`, "What was open"): the squares with their sizes, the
    histories with the place in each page, the size of the text, the locks, and what has text of which tab.
    What shows loads at once, but for a search, which is not asked again before the user loads it or chooses
    its tab (`trouble::Trouble::waits`, `StageMove::asks_for`), and every other tab when it is first shown.
    Where its site leads elsewhere by then, as to a page to sign in at, the page a tab was left at stays kept
    (`history::Left`). A conversation has its first question in its field, and none is sent. `session.json`
    holds it (`session`, `session_file`), for one browser at a time; `Tabs::described` and `Tabs::have_again`
    give it and take it, `BrowserWindow::with_session` has a window keep it;
  - it asks before it quits while more than one tab holds something, by its command and by the frame around
    the window, and says what becomes of the tabs (`docs/BROWSER.md`, "Quitting");
  - every button that shows only a sign, the badge, a tab and a desk have a tip while the pointer rests on
    them (`tips`; `docs/BROWSER.md`, "Tips"): what the button is called, with the key that does the same, the
    title and the address of a tab, and how many tabs a desk has. It never lies over a page.
    `BrowserWindow::tip_drawn` says which one shows, what it says and where.
- `apps/rweb-browser`: the icon of a site stands before the title in the pills of its tabs
  (`docs/BROWSER.md`, "The stage in the window"; `docs/SECURITY.md`, "Links and images of a page").
  `/favicon.ico` of the page's own origin is asked for after a page came and shows, once for all its tabs,
  and what came of it is held in memory only. For an HTML page it goes without the Rust engine's cookies. An
  ICO, a PNG or a JPEG is read, within bounds; one that could not be told from its pill lies on a plate.
  `site_icon` has the rules, and `BrowserWindow::with_site_icons` turns it on. Where there is none the first
  letter of the host stands in its place. The shield of a locked tab and the signs of what goes on in one
  stand after the title, where nothing of a site's does.
- `rweb-runtime`: `Runtime::fetcher` and `transport::fetch_asset_with`, for what an embedder asks an origin
  for itself, with its cookies or without.
- `examples/orders`: an icon of its own at `/favicon.ico`, a parcel, made in code.
- `apps/rweb-browser`: where there is no page the browser says why in plain words (`docs/BROWSER.md`, "Where
  there is no page"), which `rweb_browser::trouble` chooses for every kind of failure:
  - a load with nothing to show says after a second what it waits for, and after ten without an answer that
    there is none yet, with a button that stops it. A piece runs along the line of its header until the server
    answers (`urlbar::Progress::Answered`), about ten times a second, and stands where the system asks for
    less motion;
  - a load that was stopped with no page to show is `LoadState::Stopped` and `PageView::Stopped`: the page
    area says so, with Try again and Back. It was an empty tab;
  - a failure has a title and one sentence, chosen by its type: that nothing is running at an address, that
    there is no site of a name, that an answer took too long, that a connection is not secure, that a page
    does not exist, that a page needs a newer browser. What the server said of it is quoted, and the text of
    the error opens below a line, `Details`. Try again is there only where it can help;
  - the header says of such a load only `Not loaded`, or another word or two (`trouble::in_a_word`), where
    it says else how the connection is protected. `UrlBar::Failed` has no text of its own any more.
    `UrlBar::offers_retry` and `HeaderPart::Tools` are gone with the button it had;
  - where another page still shows, a row below the header says what did not come, why, and what the user
    still sees (`strip::Strip`), with Try again where that can help;
  - a load that is redirected to another site, or answered with an HTML page, is never shown as one that
    failed on the way;
  - `BrowserTab::wait` says how long a load has run, by the runtime's clock, and whether anything came back,
    and `BrowserTab::asked` which address was asked last, where a redirect led to another origin.
- `rweb-flow`, for an embedder that shows several documents, or none:
  - `Flow` and `DocumentFlow`: `mark_find` marks what is found and scrolls nothing, `find_from_here` goes to
    the first match from where the reader is, and `find_to` to one by its number. The view sends no event
    for them;
  - `find::search_text` searches one text as a document is searched;
  - `gpui::TextView::marks` marks parts of a text outside a document as matches, and
    `TextView::on_placed` tells how the text is laid out and where it is in the window, and
    `TextView::on_laid` which box it has in the layout a frame asks for (`LaidText`);
  - `DocumentFlow::set_name` says what a document is called to assistive technology;
  - `DocumentFlow::end_drag` ends a drag whose release the view does not hear, since it is not drawn any
    more: the selection stays, and no link is followed;
  - `DocumentFlowEvent::LinkClicked` has `split`: the link was clicked with the middle button, which did
    nothing before, or with command held (control elsewhere). The browser opens it in a square beside it;
  - `DocumentFlowEvent::MenuAsked`: the user pressed the right button, or shift-F10 with the focus in the
    view. It says where a menu is to open and which link it is about, the one under the pointer or the one
    with the keyboard's ring; the view draws none;
  - `selected_passage` of `Flow` and `DocumentFlow`: the words that are selected, without the descriptions
    of images that are copied with them.
- `rweb-flow` and `apps/rweb-browser`: the links of a document with the keyboard, which none could be
  reached with (`docs/FLOW.md`, "Links with the keyboard"):
  - Tab and shift-Tab go to the next and the previous link, beginning with those in view, and scroll it
    into sight; after the last and before the first they go on to the browser's buttons and to the next
    square. Enter follows the link with the ring, once however long it is held, and with command (control
    elsewhere) opens it beside the page;
  - a screen reader is told of each link in view, with its text and its target, which of them the
    keyboard is at, and can click it. The view itself is told as what has the focus: the whole window was;
  - `Flow` and `DocumentFlow`: `step_link`, `leave_link` and `keyboard_link_target`; `Flow::come_back`,
    `come_to_link`, `keyboard_link` and `links_in_view`; the module `links`; `Colors::link_ring` and `link_ground`.
- `rweb-flow`: a document in larger or smaller text (`docs/FLOW.md`, "Another size of the text").
  `Theme::scaled` is a theme at another size, with every length of it, the width of the column too. Its lines
  are a whole number of pixels thick, as `Lu::round_px` has it.
  `Theme` has `marker_gap`, `underline_width`, `underline_offset` and `link_ring_width`, which were numbers
  in the layout and in what paints.
- `apps/rweb-browser`: web searches and AI services (`docs/BROWSER.md`, "Search and AI services";
  `docs/SECURITY.md`, "AI services"): Kagi, Google, DuckDuckGo and a search of the user's own; Claude,
  Gemini, ChatGPT and a service on this computer. Nobody is asked anything before the user has that done,
  and who gets what stands there before they do:
  - `providers`: the services, each with a model the user can choose; `ComposerInput::parse`, which tells an
    address from a query for one to four of them; keys that are looked up when a request is made and never
    shown. `BrowserWindow::with_services` gives a window its own. The binary takes them from the environment
    (`ProviderRegistry::configured`), and ends with status 2 for a variable that cannot be used;
  - the composer (`BrowserWindow::open_composer`): one field over the squares for a search, a question to
    one to four services or an address, which says who gets what. `+`, `secondary-t` and `secondary-k` open
    it, the last one only where the page did not bind that key; and it is there when the browser starts with
    nothing but an empty tab in front (`BrowserWindow::start`) and on a desk that is empty;
  - the address field searches and asks too, and a line below it says what Enter does. It opens with the
    address selected, an empty tab opens it by itself, and what Enter can do nothing with stays in it with
    the reason: `Typing::Refused` has the text, and `address::Refused` is one of four reasons, each with a
    sentence of its own;
  - `ai`: conversations whose answers stream in, with one state for the answer under way and a generation
    for each request; requests and answers in the formats of OpenAI, Anthropic and Gemini; a conversation as
    a document that shows who speaks. A tab shows one in the place of a page (`BrowserTab::conversation`,
    `LoadState::Conversation`, `PageView::Conversation`), and `BrowserTab::badge` says which service it is
    with, or which engine shows a page. It goes on in the bar and behind another desk;
  - how a conversation stands (`ai::Standing`) is said in the browser's own words, in a strip over the field
    of the next question, with what can be done about it: stop, try again, start another. What a service
    says of an error is in the developer tools of the tab. A reload asks the last question again where that is
    offered, unless it drops an answer that was cut at its longest. What had come of one that failed stays to
    be read. The field has several lines, and a press on a chip moves nothing there;
  - what goes with a question is the user's to say, and a line says it before it goes, made of the same
    count as the request (`Tabs::chips`, `Tabs::goes`). Over the internet nothing of an open page goes
    unless its chip was pressed for that conversation: the page that was there then, and no conversation
    that was told of another. To a service on this computer the squares go unless they are left out. A
    second line names what a service has from before, and counts what is called the same there. The chip of
    such a page says that too, and of one that the service only may have. The chip of a page says whose it
    is, that of a conversation which service it is with, and those that can look the same have what tells
    them apart;
  - a press asks a service only when the user can have seen what it does (`press`): not the second one of a
    double click, and none that comes as the button does;
  - at a selected passage are two buttons, and two commands do the same. "Ask Claude…" sends nothing: the
    passage waits over the field of a conversation, goes with the next question, and can be taken out.
    Selecting it picks it, for every service: it goes though the chip of its page is off, and only a lock
    keeps it back. The other looks for it;
  - a link opens beside its square with the middle button, with command or control held, and with
    `secondary-enter` (`Tabs::follow`). The results of a search open one after the other in one square
    beside it, and a link of an answer beside the conversation, which shows where it leads before the user
    follows it. What a locked square opens in another one is locked too, and what was found for a passage is
    off limits in every tab while the square of that is locked. Nothing is fetched ahead for a link in the
    results of a search (`Tabs::may_go_with`);
  - what several conversations answered to the same question can be compared, in a panel below the squares
    (`BrowserWindow::compare_answers`): by their words, for which nobody is asked, or by a service. Where
    that is over the internet, the line beside its button names the pages that an answer can quote and that
    the user did not pick to go there (`Tabs::to_compare`), and the press sends that or nothing. Two answers
    of one service have a number each (`synthesis::Answerer`), which stands on their squares too;
  - the popover of a badge offers what of its square can go to another service: the words of a search, the
    first question of a conversation, and a conversation beside it (`Tabs::elsewhere`);
  - `synthesis`: what of a square is read for all this: a locked one is not, nor a conversation that was told of
    it. The characters that nobody sees, and the query of an address, are told to no service.
- `rweb-webview`: `WebSurface::set_zoom` shows a surface's pages larger or smaller, the one it shows and each
  that it goes to, and `WebSurface::can_zoom` says beforehand whether it can (`docs/WEBVIEW.md`, "The seam"). A
  backend that says nothing of them has no zoom. The one for macOS uses the web view's own, from macOS 11 on.
- `apps/rweb-browser`: the text of a page can be made larger and smaller (`docs/BROWSER.md`, "The size of
  text"): "Larger Text" (`secondary-=`, `secondary-+`), "Smaller Text" (`secondary--`) and "Normal Size"
  (`secondary-0`), in ten steps from 50 to 200 percent. `secondary-0` did nothing before. The size is the
  tab's (`text_size::TextSize`, `BrowserTab::text_size`): it stays wherever the tab goes, a tab opened from
  it has it too, and a closed one has it again. While it is not 100 percent a button in the header says it
  and undoes it. `BrowserWindow::set_text_size` does the same for a program.
  - Documents, the answers of a conversation, interactive pages with all that is on them, what the browser
    says in the place of a page and, where the platform's web views can do that, HTML pages follow it. A
    scene does not.
  - The reader stays at the line they are at, in the page and in each of its scroll containers, or at the
    part of a picture where no line begins in view, and so do a page that is gone back to and an answer that is
    followed as it comes. The history has the size with the place in a page (`history::LeftAt`).
  - `page::Draw::at` and `page::BoxStyle::at` are what a node of an interactive page draws at a size, and
    `scroll::Scrolls` has the page at one. The size of an image in `page::Draw` is in fractions of a pixel.

### Changed

- `rweb-server`: the HTML of a long document page is sent while it is written: the head and the first
  screen's blocks reach the connection before the rest is rendered. It has no `Content-Length`.
- `rweb-server`: a page that makes more output than is kept for it while no answer is open is no
  longer ended: what was kept is dropped, and the next answer has the page whole.
- `rweb-server`: what fails in a page it drives is told to the client as `the page failed on its
  server`, while the page starts and after, and what failed goes to the log. The message held the
  error's text.
- `apps/rweb-browser`: a host that does not fit in the URL bar is cut at its beginning, not at its end,
  which says whose site it is.
- `apps/rweb-browser`: a server's words on its failure stand only where a page would, and in devtools. They
  were in the URL bar, on the notice line and over a page that still shows too. The header has a word of
  its own for a page that did not come (`urlbar::Label`), and a row below it says what did not come, why, and
  what still shows (`strip::Strip`), also after the user stopped a load.
- `apps/rweb-browser`: reload and "Try again" ask for the address the header shows, also where an older page
  still shows. They loaded that one. Where a redirect led to another site they go the whole way to it again.
- `apps/rweb-browser`: a tab is called by its page's title or its first large heading, and else by the end of
  its path and its host (`rweb_browser::title`); tabs with the same title are told apart (`Tabs::titles`). It
  was called by its address, with what stands behind a `?`.
- `apps/rweb-browser`: find and Developer Tools have no buttons in the header any more, only their keys and
  the menu. The drawer says which page it is about, and has its lists in columns.
- `apps/rweb-browser`: the lines, frames and outlines of the browser's own rows can be told from their ground
  in both looks (3 to 1 at least).
- `apps/rweb-browser`: a notice is at most three lines and begins with the browser's words, not with an address.
- `apps/rweb-browser`: `https` has the colour of a connection that is protected only once something came
  back from the site, and until then the badge says `Page` and that there is none yet
  (`EngineBadge::shown`, `EngineBadge::meaning`).
- `apps/rweb-browser`: the second click of a double click on reload does not stop the load any more.
- `apps/rweb-browser`: a press beside the text of a field, one of the browser's or a line of a page, has the
  caret in it, whichever button it is with: it went to a frame that takes no text. A text input that its page
  disabled takes no caret, is drawn as one, and Tab goes past it: it looked like the others, and had the window
  draw frame after frame. The Enter that ends what an input method composes in one is no Enter of the
  page's. The menu of a link closes as its page goes to another site: until that had answered it opened the
  link there. A load that is sent on elsewhere, or a page that goes to
  another one by itself, does not end the typing of an address any more.
- `apps/rweb-browser`: assistive technology is told what a button of a page and what a menu of it can do are
  called: their label, or else what is in them, of which each says its own label or its text. It reads the
  texts of a page that are in no paragraph. The rows of a list are counted from one: the first was told as the second.
- `apps/rweb-browser`: the row of tabs is one stop of Tab, with keys of its own from there (`around::Step`).
  Every tab was one, and the button that closes it another.
- `apps/rweb-browser`: the browser's own buttons, tabs, prompts and notices have roles, so assistive
  technology is told of them, and presses the right one also where that is scrolled out of sight. It was not
  told of any.
- `apps/rweb-browser`: the pill of the active tab stays in sight when a button comes behind the row of tabs.
- `apps/rweb-browser`: close tab does nothing while the stage is empty. It closed a tab in the bar.
- `apps/rweb-browser`: an address half typed is kept when Tab goes on to a button of the browser's, and while
  the menu of its field is open, so one can paste from there.
- `apps/rweb-browser`: a dialog that opens while a button of the browser's has the keyboard focus gets it,
  and so Escape closes it.
- `apps/rweb-browser`: a press between the squares or on the devtools drawer leaves the focus where it is,
  and one on the button that closes a tab does not count as one on the tab.
- `apps/rweb-browser`: `BrowserWindow::stage_layout` says the right height of one square alone in a short
  window with the devtools drawer open: the drawer takes no more than half of the room there either.
- `apps/rweb-browser`: a press on a page's dialog closes a menu that is open in it, as a press on the
  page closes one that is open there.
- `apps/rweb-browser`: going back to a tab gives the keyboard focus to what had it there, such as a
  field with its caret; only the window had it. The page does not scroll for that. An address half typed
  is still there too if the tab was left with a key; a press elsewhere ends the typing, as before.
- `apps/rweb-browser`: the menu of a text field in a page, or of the find field, keeps its keys on Linux:
  the arrows and escape did nothing in it.
- `apps/rweb-browser`: what a button does has the same name everywhere: "Try again" after a failure, which was
  "Retry" in the header, "Developer Tools", "Open Address", "About This Page".
- `apps/rweb-browser`: `secondary-t` and `+` open the composer; they opened a tab, which is the command New Tab
  now, without a key. Open Location is called Open Address, the button of the lock is called what its commands
  are, and `BrowserTab::engine_badge` is `BrowserTab::badge`.
- `apps/rweb-browser`: find finds letters whatever their case, and stays open when a page, a tab or a desk
  gives way to another, until the user closes it. Opened again, it searches for what its field holds.
  `BrowserWindow::find_bar`, `find::FindBar` and `find::FindEvent` are gone: `Tabs::stage_find` says what
  is searched for, and `Tabs::found_in` and `Tabs::find_label` what was found.
- `apps/rweb-browser`: `rweb_browser::tab::error_heading` is gone: `trouble::Trouble` has the title of an error,
  the rest of what is said of it, and whether trying again can help. An address or a service that is refused
  is told apart from "this computer", which was "this machine". A guest that did not run failed at one of two
  more steps: `GuestStep::Newer` where the page needs a newer browser, as `guest::check_offer` says, and
  `GuestStep::Request` where the request for its module did not complete.
- `apps/rweb-browser`: the lines of a text of an interactive page are as high on every display: a whole
  number of pixels at 100 percent. On one with finer pixels some were half a pixel less.
- `rweb-runtime`: a request that failed has a kind, so that nobody has to read its text:
  - `transport::FetchError` is made with `FetchError::new(kind, message)` and has `kind()`; it was a tuple
    of its text, which `to_string()` still is. `FetchErrorKind` is `Refused`, `NameUnknown`, `TimedOut`,
    `Certificate`, `Unreadable`, `Redirect` or `Other`; a fetcher that cannot tell says `Other`. What the
    native fetcher means by each is in `docs/RUNTIME.md`;
  - `LoadError::Fetch` and `guest::ModuleFetchError::Fetch` hold that error, and not its text.
    `LoadError::Status` has the message of a server that answers a page that does not exist with a
    `SERVER_ERROR` frame, which was not read. A tab waits for it a second at most, by the embedder's timer;
  - `tab::TabError::Load` has the path and the `LoadError`; it was a diagnostic with their text, and reads the
    same. `TabError::Server` has the path as well;
  - `tab::NoGuest` has `Newer` and `Refused`, for an embedder that does not run the module a page came with,
    and is no longer `Copy`;
  - `TabState::Fetching` says whether the server has answered (`TabEvent::Answered`), before anything of the
    page is there;
  - `TabState::Held` has no `last_good`: a data page left for an interactive one does not come back while the
    page after that loads, nor when that load is stopped or fails;
  - where a host has several addresses, one that this computer has no way to does not hide that another refused
    the connection;
  - what is said of a target that may not be opened names "this computer", which was "this machine".
- `rweb-flow`: a new document while a find is active keeps the current match, when its block stayed, and
  the place: `set_document` scrolled to a match. `Finder::apply` takes no block to start from and leaves
  no match current, and `TextLayout::paint` takes the matches to mark behind the text, and what of its
  height to paint.
- `rweb-flow`: find goes on from the match it is at while that is in view, and else from the first line in
  view: with every letter typed it scrolled back by half a view, and in a long block to its beginning. The
  next match is from there too while none is the current one; it was the first of the document.
  `Finder::first_from` takes a `DocPos`, and answers with none after the last match.
- `rweb-flow`: at most `find::MAX_MATCHES` matches are kept, and `find::may_be_more` says whether there may
  be others: then who types past the last one stays where they are. The descriptions of images are not
  searched. A frame marks what is in view, not all that was found or selected in a long block, the current
  match over those that overlap it, and nothing where a cell's text is cut.
- `rweb-flow`: the reader stays at the line they are at when a document is shown in another theme, and is
  there again when the theme comes back: it kept the block and about the part of it. `set_theme` of `Flow`
  and `DocumentFlow` does nothing for the theme there is.
- `rweb-flow`: a drag that begins on a link selects from the letter that was pressed, also when the text
  under the pointer is another one by then (`DragState::PressedLink` has `pos`).
- `rweb-flow`: the tab stops and the underlines of a `gpui::TextView` go with the size of the text around
  it: they had the size they have in a document. A line height that is given as a length is not rounded to
  whole pixels.
- `rweb-flow`: escape in a document view where nothing is selected goes on to what is around the view. In
  the browser it closes find there.
- `rweb-flow`: a document stays at the line that is read as its view gets another width: it moved with each
  one, by as much as an estimate was off. `Flow::reveal` goes to a place far down in a block that was not
  laid out yet, where it went past that block. `DocumentFlow::show_at` shows a view at a place that was kept,
  with the theme that is of, `DocumentFlow::place` is that place while the document is not there yet
  (`DocumentFlow::is_on_its_way`), and `DocumentFlow::stay` ends the wait. `Flow::show_at` and
  `Flow::is_shown_at` do the same without a window.
- `rweb-flow`: a table whose longest words do not fit beside each other breaks those that need the most
  room, and all of it is in the column: its last columns were cut off. Only one with too many columns for a
  few letters in each still is, and there the marks of find and of the selection are cut off with the text.
- `rweb-flow`: `DocumentFlow` is a stop of Tab, and its keys for the next and the previous match go on to
  what is around the view while nothing is searched for: they did nothing. `gpui::init` binds each key
  once, however often it is called. `Flow::paint` is told whether the view has the keyboard's focus.
- `apps/rweb-browser`: a document's images are fetched and drawn; they were boxes with their
  description. `rweb-runtime`: `transport::asset_url` takes paths as long as a navigation's.
- `rweb-view`: `html::attrs` takes the tree and a node id; a producer sends the fallback a
  known element's vocabulary entry declares; the entries of an element in `vocabulary.json`
  and `assigned-tags.txt` can name a `fallback`.

- The interpreter of Rust page source is gone, and with it everything that only served it;
  the only code an rweb client runs is WebAssembly, and no crate depends on `hot-ui`. An
  interactive page runs as its guest module, a document or 3D page comes as its data, and no
  page source reaches a client. The protocol is major 2 (`docs/PROTOCOL.md`): the interactive
  stream is the guest module's announcement, the route header, the first frame, the module's
  input and, for a client that lacks them, the module's bytes; the route header is its target
  and capabilities; frame kinds `0x02` to `0x05`, stream flag bits 0 to 3, `X-Rweb-Cache`,
  `X-Rweb-Data`, `X-Rweb-Mode: code` and `/_rweb/sym/` are retired, never reused; a stream of
  another major is refused at its header, and the browser shows a page saying whether the site
  or the browser is out of date (`VersionSkew`, `TabError::Version`,
  `rweb_browser::trouble`). The server is built from the manifest, the native
  pages and server functions and the guest module (`AppBundle::new(manifest)`; the projector,
  the slicer, the source sets and the build step are gone), a schema hash is the function's
  name and the module's hash (`rweb_server::build::schema_hash`), and a stale call gets a short
  plain-text `409`, after which the page is loaded again once. The runtime has one kind of
  tab, which holds interactive pages for their guest and draws data pages; it removes the files
  an older runtime kept in its cache directory and never reads them. The SDK no longer
  re-exports `hot_ui`. Removed dependencies: `hot-ui` (with `hot-ui-macros`, and its dev alias
  `hot-ui-test`) and `prettyplease` from the workspace; `syn`, `quote` and `proc-macro2` from
  the server and the runtime (the macros and the protocol's `syntax` feature keep them); and the
  runtime's `serde`, `postcard`, `gpui-kit`, `rweb-flow`, `wasm-bindgen`,
  `wasm-bindgen-futures`, `js-sys` and `web-sys`.
- Every interactive page runs as a guest module; nothing falls back to interpreting a page's
  Rust source:
  - `rweb-server`: `Server::new` returns `Result<Server, StartError>`, and refuses an app with
    an interactive page that no guest module given serves (`StartError::UnservedPages` names
    the routes and the build command, `GUEST_BUILD_COMMAND`); an app with no interactive page
    needs no module. The orders example's server does not start without its module.
  - `rweb-runtime`: `Runtime::without_interpreter`, a runtime that never interprets a page's
    code: the code a stream carries is dropped unread (`StreamItem::CodeDropped`), no symbol
    cache store is opened, and an interactive page with no module, no input for it or no
    engine to run it fails with `TabError::NoGuest` (`NotOffered`, `NoInput`, `NoEngine`). A
    held page (`TabState::Held`) keeps neither its code nor its props;
    `TabHandle::compile_held` is gone.
  - `rweb-host`: the reload rule for a `stale` answer (`stale_step`, `reload_mark`,
    `OUTDATED`), shared by the desktop browser and the wasm shell: the page is loaded again
    once per module, then says it is out of date.
  - The desktop browser runs on such a runtime: a page whose guest cannot run (no module, its
    module cannot be fetched, verified, compiled or started, or the load was stopped) shows the
    server's first frame, not interactive, or the error page, with why on the notice line;
    clicks on it do nothing and are not queued, and loading it again starts over. A `stale`
    answer reloads the page once per module, then says it is out of date; the browser never
    upgrades a page in place. `--interpreted` is gone, and devtools no longer show or edit
    page source (no symbol cache section either).
  - `tools/rweb-bench`: `--interpreted` is gone; its runs need the example's guest module.
  - Tests: the browser's interactive test pages are a guest module (`tests/fixture-guest`,
    built once per test process); `tools/rweb-guest-build/tests/server_only.rs` scans every
    guest module of the workspace for its app's server-only text.
- The wasm shell no longer interprets pages: it links no interpreter (no `hot-ui` in its
  dependency tree), never asks for code (`X-Rweb-Mode: code` is still answered, for the rweb
  browser), and runs only pages that have a guest module. Only those pages load it; documents,
  scenes, error pages and interactive pages without a module load no script. The HTML's boot
  data names the guest (module hash and size, contract and vocabulary levels, the page's guest
  input) and carries the first frame's snapshot instead of the page's entry and props
  (`docs/PROTOCOL.md` section 3.2), and the head preloads the guest module first.
  `rweb-runtime`: `Runtime::open_compiled_guest_page` takes no engine (the module carries it).

- The minimum Rust version is 1.100, for every crate and feature (it was 1.94, with the GPUI
  features needing the current stable toolchain). CI checks 1.100 and stable.
- The desktop browser draws interactive pages from the tree their view batches build
  (`page::PageFrame`, `page::draw`), and the wasm shell keeps that tree and changes the DOM in
  place instead of replacing the content of `<main>` (elements keep their identity, focus and
  text selection). Clicks carry the node id. For page authors and users:
  - an element with a click handler is clickable even without `.id(..)` (before, the browser
    ignored the handler; the shell did not);
  - a page past a bound keeps its last good frame with a banner, or shows the error page on
    its first frame, instead of drawing a note in place of the deeper or extra elements; the
    bounds are the view format's in both (128 levels and 20,000 nodes, a text node counting as
    a level and a node, a failure in place as two nodes; the shell's were 256 levels and 50,000
    nodes);
  - in the shell, elements have the class `rweb-box` (`rweb-error` for a failure in place)
    instead of `rweb-div`, `rweb-h-flex` and `rweb-v-flex`, and a `data-rweb-node` attribute;
    inline CSS lists the declarations in the format's property order; `flex_col` and
    `flex_row` alone lay out as flex, as in the desktop browser; a short color is written in
    full (`#aabbcc`);
  - a failure in place is drawn as a box with the `alert` role around its text, in the same
    color as before;
  - a label on an element without an id is kept (in the browser it gets the node as its id).
- `rweb-view`: `Tree::apply_snapshot` and `Tree::apply_patch` return `Applied`
  instead of the operations alone.

- `rweb-protocol`/`rweb-runtime`: an IPv6 host is kept in its canonical form
  (`http://[0:0::1]/` is `http://[::1]/`, a loopback address), and a bracketed host that is not
  an IPv6 address is refused when a URL is parsed.
- Debug builds optimize the dependencies and the `rweb-3d` and `rweb-flow` crates (`opt-level = 2`). An unoptimized browser spent a whole core redrawing the showroom page (about 97% against about 19% with this, measured on an Apple M5); the first debug build takes longer.
- `hot-ui` 0.2.4 (from 0.2.3), which lets an embedder decide what guest code reaches outside
  the engine (`HotEngine::set_outside_filter`). Every engine of a tab now has one profile
  (`bridge::outside_item_allowed`): the host items `bridge::install` registers, the methods in
  `bridge::HOST_METHODS`, the element constructors, and the element methods in
  `bridge::ELEMENT_METHODS` and `bridge::STYLE_METHODS` (moved from `tree`, which re-exports
  it). Before, the tree backend answered only that, but the GPUI backend answered everything
  its bridge has: every style, hover and active styles, mouse, key and scroll handlers, roles,
  `px`, `rems`, `Duration::from_secs`, `FontWeight::BOLD`, and, in `gpui-test` builds, the
  widget kit's constructors and methods. Page code now reaches the same profile on both; in
  `gpui-test` builds, `.test_support()` is the one addition.
- `hot-ui` 0.2.3 (from 0.2.2), which lets a module pass on a name it re-exports from outside the engine. Page code now names the SDK as Rust code does: `use rweb::scene::OrbitControls;`, `use rweb::doc::{Document as Page, DocBlock};`, `use rweb::ui::*;`, `use rweb::rpc::RpcError;` and full paths (`rweb::doc::Document::new()`) work beside `use rweb::prelude::*;`, where before only the prelude glob did.
  - The interpreter holds a module for `rweb`, for each of `rweb::{caps, doc, rpc, scene, ui}` and for `rweb::prelude`, built from one table (`program::SDK_MODULES`, `program::sdk_modules`); unit tests compare the table with the SDK's source. `RpcError` is declared once, in `rweb::rpc`. An import of a name an SDK module does not have, or of a compiled-only part of the SDK, is a diagnostic at the import.
  - The browser's own items stand for `rweb_sdk::<module>::<name>`, and the host answers each function and constant at that path only (`bridge::host_path`, registered with `register_fn_exact` and `register_const_exact`). So an item answers under its own module's path and no other: `rweb::scene::Document::new()`, `other::Document::new()`, a bare `new()` and `Document::new()` in a module that imports nothing are all errors, where before any qualifier ending in the item's name reached it. A page module may not be named `rweb_sdk` or `rweb_sdk::..` either.
  - The tree backend answers `div`, `h_flex` and `v_flex` by their last segment (`ui::div()`), as the GPUI backend does (`bridge::element_constructor`).
- `hot-ui` 0.2.2 (from 0.2.1). A qualified path reaches a host function only under the qualifier that was written, so page code may write `OrbitControls::default()` as well as `OrbitControls::new()`: the runtime answers `default` at one path only, and `default()` alone or under another type's name is an unknown function.
- `hot-ui` 0.2.1 (from 0.2.0), and the runtime's workarounds for 0.2.0 are gone:
  - `rpc::call` takes the schema hash as a `u64`, and projected stubs write it as a `u64`
    literal; `RpcError::InvalidSchema` is removed (the `RpcError` fingerprint is now 3).
  - Type hints resolve where they are written (through `use`, globs, renames and nested
    modules) and calls across a page's modules reach its own items: the runtime no longer
    rewrites hints or generates forwarders. The prelude's engine module is `rweb::prelude`, and
    a page module may not be named `rweb` or `rweb::..`. An update merged on a `409` replaces
    the `use` items it covers instead of importing a name twice.
  - Printing goes to a bounded per-tab console (`console::Console`, `TabContext::console`,
    `RuntimeLimits::max_console_bytes`, 64 KiB) instead of being refused; the browser's
    devtools drawer shows it.
  - Context methods are refused by the engine through an allow-list
    (`bridge::context_method_allowed`: `notify`, `spawn`, `update`, `use_keyed_state`) instead
    of a scan of page sources for two names; it holds for aliases, tasks and state updates and
    on the GPUI backend.
  - Tasks are bounded by the engine on every backend, GPUI's included: 64 live tasks per page
    and chains of 10,000 tasks spawned without waiting, both in `RuntimeLimits::eval`.
    `RuntimeLimits::max_tasks`, `max_task_steps`, `with_max_tasks` and `with_max_task_steps`
    are removed, and `TaskQueue::new` became `TaskQueue::default`. A loop paced by the host is
    no longer cut after 10,000 steps.
  - `TabInstance::take_page_errors` returns the failures of handlers and tasks a backend ran
    itself.
  - Route values of a `u64` field accept the whole range, and every integer field refuses a
    value that does not fit its width.
  - The `workaround` module is removed.

- `rweb-runtime`: `PageOutput::Scene` holds a `Box<Scene3dDesc>`.
- `rweb-runtime`: elevated capabilities no longer go through `Embedder::confirm_elevated` (removed):
  a page with an elevated capability always renders, and its uses answer `Err` until the user or
  the embedder's policy allows them. `GrantTable::obtain` became `mint` (per tab and page).
- `rweb-runtime`: `TabContext::navigation_requests` holds `NavigationRequest`s; the wasm shell
  follows only requests of the page it shows.
- `rweb-runtime`, feature `native`: `NativeFetcher::new` takes a `NativeConfig`;
  `NativeFetcher::default()` replaces the unit value.
- `rweb-runtime`: `transport::LoadError::NotFrames` is a struct variant with the URL, and
  `open_page` takes the navigation's `SiteContext`.
- `apps/rweb-browser`: `history::Entry` holds `shown` (`Shown`) instead of `page` and `scroll`
  (read them with `page()` and `scroll()`); `cli::Command::{Window, Smoke}` carry the
  `WebOptions`.
- `apps/rweb-browser`: `cli::Command::Smoke` holds `urls`, and `BrowserWindow::smoke` takes the
  URLs and a `SmokeReport` called once per line (`cli::SmokeLine`).
- `rweb-runtime`: `transport::Request` has `credentials` (`Credentials::Include` with a
  `SiteContext`, or `Omit`): requests to the page's own origin include cookies as same-site
  requests, `CrossOriginHttp` requests omit them. `apps/rweb-browser`:
  `ThreadedFetcher::native` takes the profile's `CookieJar`, and `rweb-protocol` is a normal
  dependency of the browser (devtools read its cookie records).

- `apps/rweb-browser`: devtools have no source to show or edit for a document or 3D page
  drawn from data; local edits are for pages that come with their code.
- `rweb-runtime`: `transport::Request` has `idempotent` and `Response` has `reused`;
  `transport::rpc_exchange` takes whether the call is idempotent. `apps/rweb-browser`:
  `guest::FrameMove::TakeOver` carries a `guest::First`; `cli::Command::{Window, Smoke}` carry
  `fetch_ahead` (and `Smoke` the `SmokeLoads`), and `BrowserWindow::smoke` takes them.
- `rweb-runtime`: the native fetcher's TLS sessions are kept by origin and not by server name
  alone, so two ports of a host share none. `apps/rweb-browser`:
  `cli::Command::{Window, Smoke}` carry `connect_ahead`, and `devtools::Snapshot` has it.
- `rweb-server`: an interactive page with no first frame (one declared without a body, for a
  guest written in another language) loads the wasm shell like any interactive page; the
  boot data then has no `frame`.
- The guest vectors (`06-guest.json`) say how a call's `schema` is written, and that the whole
  output's snapshot is framing only.
- The Markdown renderer and its escapes moved from `rweb-server` into `rweb::doc::markdown`,
  so the server and the document view's copy share one definition (`blocks_markdown` renders
  a list of blocks).
- `rweb-view`: `guest::section::encoded_len` and `encode_const` take the build identity (or
  `None`) after the routes, and `section::Description` has `build`.
- The wasm shell asks for a page's stream in plain frames and no longer carries a zstd decoder. A
  server that sends the page compressed all the same is told that its instance is left, and its
  HTML stays the page. `rweb_host::stream` is gone: the client runtime, the one reader of
  compressed frames, has it as `transport::decompress`.
- The wasm shell's loader asks for the stream of a page its server drives while the shell's module is
  on its way, and hands it over: the request no longer waits until that module is in, compiled and
  started. There is still one request, and one instance, for each view: a loader or a shell with no
  use for the stream tells the server that its instance is left.
- `apps/rweb-wasm-shell`: a page that is loaded again keeps what the user had entered, by the rule of
  the rweb browser (`Controls::restarted`), and says what has no place in it; it said that what was
  entered is gone, or nothing. It is in the tab's session storage between the two documents, bounded
  and taken away by the second. This holds for a page its server lost, a page left and gone back to,
  and a guest's page after a `stale` answer; one that cannot keep it stays, with a notice.
  `rweb_host::guest::STARTED_AGAIN_EMPTY` is gone; `loaded_again` is the notice of the other two.
- `apps/rweb-wasm-shell`: a form too large to submit, or a text longer than its input takes, is said
  in the page's notice; it was a line in the console, or nothing. `GuestDriver::try_click` gives the
  reason.
- `sdk/typescript`: a site given the wasm shell's files (`ShellAssets`, the option `shell`) serves
  them at the addresses the Rust server gives them, and the HTML of its pages with logic loads them,
  so an ordinary browser runs those pages. `crates/rweb-server/vectors/shell.json` has the addresses
  and the HTML both servers must agree on. `examples/node-pages` takes the folder in `RWEB_SHELL_DIR`.
- `rweb-server`: `ServerConfig::guest` is `ServerConfig::guests`, a list. A server with one module, or
  none, has the schema hashes it had.
- `rweb-runtime`: `Runtime::fetch_guest_module` is gone; `Runtime::compiled_module` looks in what the
  runtime holds, in the page's stream and at the module's address, and compiles what it found.
- `rweb-guest`: the engine keeps the compiled modules that were asked for last. It dropped the one it
  had compiled first, however often that was used.
- `rweb-sdk`, `rweb-view` and `rweb-protocol`: a guest module is smaller, so it is there and compiled
  sooner; its pages send what they sent, byte for byte. It no longer holds what puts its faults into
  words, what writes a template out, or, when its pages have no list, what makes templates of rows
  (`docs/GUEST.md`, section 8). `GuestFault::BadInput` has an `InputFault` and `GuestFault::Render` a
  `RenderError` in place of text; shown, they say the same. `Producer::shorten_rows` tells a producer
  the level of its reader after it was made.

### Fixed

- `rweb-protocol`: a URL whose host is longer than a name can be (253 bytes, 63 between two dots) is refused.
  A page could have the browser ask about a site with a name of thousands of letters, which put the answers
  far below the question.
- `apps/rweb-browser`: a page that a redirect to another site led to shows under that site's address from its
  first part on, and its links are that site's, with the cookies they have from there. While the rest of it was
  on its way it was the first site's.
- `apps/rweb-browser`: back after a load that failed shows the page that was kept, without a request, also
  behind an interactive page that was loaded again (`rweb-runtime`: `TabHandle::show_last`). It asked for it
  again, and showed an error where nobody answered.
- `apps/rweb-browser`: what find marked goes from every page when find closes. The marks stayed in a tab
  that was not the active one any more.
- `apps/rweb-browser`: in a narrow window find's row cut what it says at the beginning: "2 of 96" was "96".
  The field gives way first now, and what is cut after that is the end.
- `rweb-flow`: a match and a selection show in the inline code of a document. The background of the code
  hid them.
- `apps/rweb-wasm-shell`: an answer of a page's server that holds many outputs no longer keeps the
  browser's tab from drawing and from hearing the user until all of it is shown: each turn of it is a
  task of its own there too, also in a tab behind another. A page that is left in between takes no more
  of the answer. `rweb-host`: the thread is let go before each further output of an answer, also before
  one that was waited for, since such a wait may be over in the same task of a browser. For what a page
  draws by itself its instance does so: `GuestInstance::took_turn` tells it of the output before.
- `rweb-host`: an answer of a page's server that takes long to show is no longer lost for that. The time
  bound of an answer (`server_page::ANSWER_TIME`, `RuntimeLimits::server_answer_time`) is on how long the
  page waits for it: from the sending of the request, and again from each output that took a turn.
- `rweb-view`, `rweb-host`: an answer of a page's server that is full of records a reader skips no longer
  keeps the window from drawing and from hearing the user for as long as they come. Each record is read
  once, the thread is let go after every so many bytes of an answer (`guest::TURN_BYTES`), and the answer
  to a held request is given up at its time bound even while more of it is there.
- `rweb-host`: a page that asks for far more than one call can bring it, in requests answered at once, is
  stopped (`StopReason::TooMuchWaits`) when those answers take more than its memory may
  (`GuestLimits::max_memory_bytes`), and one answer too large for a call is refused before it is written
  out.
- `rweb-view`: opening a dialog or menu finds what takes the focus in one walk of the page, and a batch that
  moves one part of a page many times has it checked once. Both took very long on a large, deep page.
- `rweb-view`: a batch that moves, adds or removes many children of one node costs what its operations are.
  Each went over all the others, so the most a batch may have took very long under a node with many.
- `rweb-view`: a reader that applies a batch keeps nothing of the properties it does not know that the
  batch sets or clears, which it skips. A batch full of them took many times its bytes of memory, and
  most of its time for that. `Applied::ops` is without them; `decode` still gives all that was sent, and
  a template keeps what it was declared with. Setting one no longer has a say in which fault a refusal
  names when a batch has several.
- `rweb-runtime`: `TabHandle::resolve_link` read a relative link of a page a guest runs from `/`,
  and `fetch_ahead` took a tab holding such a page for one that shows none.
- `apps/rweb-browser`: a relative link of a page fetched ahead, followed before its load answered,
  was read from the page it was followed from.
- `rweb-view`: the text form took a `+` for a hex digit, in raw bytes (`x"+1"`) and in a string's
  `\u{+41}`.
- `apps/rweb-browser`: devtools' network list and byte count left out what a running page asked
  for itself (its server function calls, its fetches); they are now in it, by time, after the
  page's load.
- `rweb-browser`: a guest page whose start call makes a request the browser answers at once
  (reading its store, say) stopped with "the page was left in the middle of a call": the load
  let go of the guest while it was handling the answer. `rweb-host`'s `GuestDriver::start` (and
  `rweb-runtime`'s `GuestPage::start`) starts a guest and leaves its requests' answers to
  `settle`; the load now uses it.
- `rweb-browser`: a load that ends without the page after its stream announced a guest
  module (the stream fails or is cut short, the server answers an error, the connection dies)
  ends the page's guest run in the same move (`GuestStep::Load`): nothing stays fetching or
  compiling, the work preparing the module is dropped, a late answer lands nowhere, and the
  notice line and devtools say what the tab's error says. `rweb-runtime` adds
  `TabInstance::last_announced`, the module the newest navigation's stream announced, also
  after its load failed.
- `apps/rweb-browser`: the keyboard focus no longer stays in a text field that is not drawn (the
  URL bar of a tab that closed while it was being edited), which left the shortcuts dead; a late
  blur of the URL bar no longer ends the typing in a new tab's URL bar.
- `rweb-runtime`/`apps/rweb-browser`: a navigation the fetcher redirected within the origin
  kept the requested path: the route values, the address, the history entry and the base its
  links resolved against were those of the page that redirected (a sign-in redirecting to
  `/orders/7` failed to read the route value `id`).
- `rweb-runtime`/`apps/rweb-browser`: every navigation was same-site, so a link on another
  site's page carried the target's `SameSite=Strict` cookies; it is now a cross-site
  navigation.
- `rweb-flow`: `Flow::range_rects` on a document without blocks returns no rectangles; it read a block that was not there and panicked. A range that starts past the last block is empty too.
- The orders example's client tests no longer fail now and then: a test that cancels an order through the shared store ran beside one that compares the order list with it.
- A table column sized to its content holds that content on one line. Lines break at a whole number of pixels, so a cell whose text was a fraction of a pixel wider than that pushed its last character to a second line ("Orde/r").
- `rweb-3d`: the multisampled color target used a fixed format instead of the surface's, so a
  `Bgra8UnormSrgb` surface failed with multisampling.
- `rweb-runtime`, feature `native`: it built only when another crate turned on hyper's `server`
  feature.
- `apps/rweb-browser` guest tests: the test of an older navigation's module fetch decided which
  fetch the server saw first by timing; it now waits until the first one reached the server.
- Tests no longer fail on a slow or busy machine: the window tests of a page's first frame hold
  its module while they look at it, the tests' guests run with their time budget's clock held,
  and the tests of stalled servers, of the oldest idle page and of held links no longer race what
  they check. The README says how a test is made independent of timing.
- `apps/rweb-browser`: the scroll position of a page left right after it was drawn, before its
  load reported back, was lost, and going back to it showed its top.
- `rweb-view`: Enter in a field whose form was over the submit limit left the field's value marked
  as reported, so the page never heard of it.
- `rweb-host`: a page whose batch was refused, and whose next one was a patch already on its way,
  stopped instead of waiting for the snapshot it had asked for.
- `rweb-sdk`: events that do not decode, or hold a submit past its bound, stop the page; they were
  left out in silence. An event whose node is gone no longer takes the later events of its record
  along.
- `apps/rweb-browser`: every interactive page of a tab had the same identity to the window, so a
  field typed in before a tab's second page ran lost the keyboard when it did.
- `rweb-server`: a route value with a percent escape of a sign and one digit (`%+f`) was taken
  for a byte; it is a bad escape, answered `400`.
- `rweb-runtime`, feature `native`: a request given up while its connection was being opened
  kept its place in the pool, which then held one connection fewer until the fetcher ended.
- `rweb-runtime`, feature `native`: a request without credentials resumed the TLS session of one
  with credentials, which told the server they came from the same client.
- `rweb-server`, for the pages it drives, where it did not do what `docs/PROTOCOL.md` says: an older
  request whose body is over the limit is answered `409` and changes nothing (it ended the page);
  `Origin` and `Host` name the same host when only one of them writes the scheme's own port, in any
  case; the stream that carries a page's token is sent with `Cache-Control: no-store`, also to a
  `HEAD`; an `X-Rweb-Leave` other than `1` is `400` (it was read as events); a `Host` or
  `Content-Type` sent twice counts as none; a server that drives no page answers `410` (it answered
  `403`).
- `rweb-server`: a page whose client left before the stream named it, while it started for one, ends
  at once and no longer holds its place until it expires.
- `rweb-sdk`: an event the page's view does not take as it is now runs nothing: a click on a button
  that is disabled or pending ran its handler, and so did a submit of a form whose button was, and
  a value the input cannot hold. A submit's handler gets each named control the form has, under its
  own name, and nothing else.
- `rweb-sdk`: what the user did with a control the page has no handler for was undone by the next
  thing the page drew, in a guest and in a page its server drives: a box they had ticked was off
  again. The page now writes nothing to a control it was told nothing of, as `sdk/typescript` did
  already (`docs/PROTOCOL.md`, section 11.8). `vectors/server-driven.json` holds every server to
  it, with a new `untouched` in its steps.
- `rweb-server` and `sdk/typescript`: a page loaded with `Host: shop.test` refused a request with
  `Host: shop.test:80`, and the other way round (`:443` with an `https` origin). The host a page was
  loaded from compares as the origin check compares (`docs/PROTOCOL.md`, section 11.2).
- `rweb-host` (so the rweb browser and the wasm shell): a request of a server-driven page carries at
  most the 2,048 events every server takes; more that wait go, in order, with the requests after it.
  They went in one, at which a server may end the page (`docs/PROTOCOL.md`, section 11.2).
- `sdk/zig`: a page's `click` was called for every click, also one on a node that is gone, is not
  clickable, or is a button that is disabled or pending. It hears of the clicks its tree takes, as the
  other SDKs' pages do (`docs/GUEST.md`, section 2).
- `rweb-view` and `rweb-sdk`: a form with a click handler was clicked where a Rust producer drew it, and
  not where the TypeScript one did. A box and a button are what the user clicks, and nothing else is
  (`docs/VIEW.md`, section 14): `rweb_view::control::takes_clicks` is the rule.
- `rweb-browser`: a step an interactive page's guest took on its way (its module arrived, it was
  compiled) between two redraws could be missed, and the address bar went on saying what was before.
  `Nav::changed` tells of every step once, also of one made while nobody waited.
- `sdk/typescript` and `rweb-sdk`: a page's `viewport` handler ran for every `viewport` a client sent,
  2,048 of one list in one request among them. Of what comes at once, or waits for a handler, a list's
  newest rows and an input's newest value take the older ones' place, and a timer's time is said once,
  as in the queue of the browser and of the wasm shell (`docs/VIEW.md`, section 14, "What waits to be
  sent"): `rweb_view::waiting` is the rule.
- The wasm shell: what the user had entered in a page that was loaded again stayed in the tab's session
  storage when that load failed, or brought a page without the shell, and filled in the form at the
  next visit to its address. It is the state of the page's own entry in the tab's history now
  (`docs/WEB.md`, "What the user entered"): only that load finds it, Chrome clears it when that fails or
  the address leads elsewhere, and the loader does when no shell starts.
- The wasm shell: a page that is loaded again is where the one before it was, also far down a long
  list and in a scroll container; the browser put it back only as far down as the rows in its HTML
  reach. The row at the top of each, and how far below its top, goes along with what the user entered
  (`docs/WEB.md`, "Where the page was").
- `rweb-runtime`: a request sent as soon as a page had its answer could open a second HTTP/1.1
  connection, as the first went back to the pool only when the body was asked for more than its last
  byte. It goes back with that byte, where the answer said how long it is.
- `sdk/typescript`: a change of a page that watches could go down only when its held request had waited
  as long as it may, where it came just as the page had rested from the draw before.
- `rweb-runtime`: a tab kept the bytes of a guest module its stream brought after whoever waited for
  them had gone, until the next navigation. They are not kept.
- The wasm shell: End or Home on a page with a long list could stop halfway, and any other glide with
  it. To place what is open over the page, the shell asked for the size of the window before the list
  had left the room of the rows that went, and the browser, which laid the page out that short, took
  the user up to where there was content in the middle of the glide. A user who hid the first row such
  a list held, far down in it, was taken elsewhere the same way. The room is left first
  (`docs/WEB.md`, "Long lists").
- The wasm shell: a page that was busy for a moment took the browser to be done scrolling while it
  still was. For rows that came then the shell scrolled too, and the browser's glide could end as far
  off as that. The browser tells of scrolling before it draws, so silence counts only once it drew.
