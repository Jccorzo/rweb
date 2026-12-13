# Changelog

## Unreleased

### Added

- The workspace: `rweb-protocol`, `rweb-sdk` (library `rweb`) and `rweb-macros`, dual-licensed
  MIT or Apache-2.0, Rust 1.94 or later, with a CI workflow.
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
  `RpcError::InvalidSchema` (`rpc::call` takes the schema hash as its `"0x..."` text, since the
  VM cannot hold a `u64` literal above `i64::MAX`); `Document::describe`.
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
    (`cargo +stable` only), with a headless test under feature `gpui-test`.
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

### Changed

- `rweb-runtime`: `PageOutput::Scene` holds a `Box<Scene3dDesc>`.

- The Markdown renderer and its escapes moved from `rweb-server` into `rweb::doc::markdown`,
  so the server and the document view's copy share one definition (`blocks_markdown` renders
  a list of blocks).
