# rweb

A pure-Rust browser and full-stack framework whose pages are Rust source, run on the
[`hot-ui`](https://crates.io/crates/hot-ui) bytecode VM.

An rweb app is one Rust crate. Its server build runs loaders and server functions; the browser
receives the page functions as source (with every server body stripped out by the server),
compiles them to bytecode, and renders them with GPUI. One URL serves three audiences: the rweb
browser gets a binary frame stream (code it does not have yet, then the page's data), agents get
Markdown, and everything else gets semantic HTML.

```rust
use rweb::prelude::*;

#[server(idempotent)]
pub async fn load_order(id: u64) -> Result<Order, RpcError> {
    // Runs on the server only. In the browser, this body is a network call.
    db::orders().find(id).await
}

#[page("/orders/{id}", loader = load_order)]
pub fn order_page(order: &Order, net: OriginHttp, window: &mut Window, cx: &mut App) -> AnyElement {
    // Runs in the browser, with only the authority its parameters grant.
    ...
}
```

## Status

**0.1.0, not published: every part exists and is tested on macOS; nothing is on crates.io
(every crate has `publish = false`).** Linux, Windows and Android are not verified.

| Crate | What it is | State |
|---|---|---|
| `crates/rweb-protocol` | The wire protocol: frame streams (incremental decoder for hostile input, encoder, frame order rules), route header with module manifests, code bundles, item and schema hashes, the 256-byte cuckoo cache digest, capability masks, header names and values, content negotiation, URL paths, route patterns, HTTP cookie parsing and matching (RFC 6265), the one absolute URL parser, the schema hash over parsed declarations, the page signature rules. Builds for `wasm32-unknown-unknown`. | built |
| `crates/rweb-sdk` (library `rweb`) | What apps import: `#[page]`, `#[server]`, `manifest!`, opaque capability values, the document model, declarative 3D scene descriptions, the RPC client side, the manifest types. Builds for `wasm32-unknown-unknown`. | built |
| `crates/rweb-macros` | The proc macros behind `#[page]`, `#[server]` and `manifest!`. | built |
| `crates/rweb-server` | The server: source projector (fails closed at file:line:col), item slicer, build step with the one schema computation, an axum server (HTTP/1.1 and HTTP/2) with negotiation, frame streams that send code before the loader finishes, HTML and Markdown rendering, symbol and RPC endpoints. See [`docs/SERVER.md`](docs/SERVER.md). | built |
| `crates/rweb-runtime` | A browser tab without a window: transport, verified symbol cache, sandboxed engine, the tab state machine, capabilities, memory limits, live upgrade on schema changes, pages fetched ahead of a link being followed (bounded, never authority); a headless backend, a native fetcher with a cookie jar and connections kept open per origin (feature `native`) and a GPUI backend (feature `gpui`). Its core builds for `wasm32-unknown-unknown`. See [`docs/RUNTIME.md`](docs/RUNTIME.md). | built |
| `crates/rweb-flow` | The document view: a Fenwick-tree virtualizer with scroll anchoring, a two-tier shaping cache under one byte budget, UAX #14 line breaking with bidi, layout of every block kind, selection and copy (text and Markdown) across off-screen blocks, find with `memmem`; a pure-Rust HarfRust shaper and the `DocumentFlow` GPUI element (feature `gpui`). Its core builds for `wasm32-unknown-unknown`. See [`docs/FLOW.md`](docs/FLOW.md). | built |
| `crates/rweb-3d` | The 3D view: a gate for page-written WGSL (parse, validate, interface, static cost bound), per-origin GPU memory quotas charged before anything is created, glTF 2.0 loading for hostile input, an orbit camera, BVH picking, a wgpu PBR renderer with MSAA and instancing (feature `wgpu`), and the `Scene3dView` GPUI element (feature `gpui`). Its core builds for `wasm32-unknown-unknown`. See [`docs/THREE_D.md`](docs/THREE_D.md). | built |
| `crates/rweb-webview` | The rules of an HTML fallback, without a window: the origin policy (three modes, host patterns, downgrade protection), the known Rust origins, the web surface seam, the navigation rule, the cookie bridge rules, the surfaces' lifecycle and their hand-over to a window; behind feature `os-webview`, the macOS backend on WebKit (through wry). The browser's tab model applies them. See [`docs/WEBVIEW.md`](docs/WEBVIEW.md). | built; macOS backend only |
| `crates/rweb-view` | The view format: a UI tree as bytes (records with tag, length and payload; a snapshot, then keyed patches; events), its vocabulary in one file with generated tables and a registry of assigned tags, a bounded decoder with typed errors at byte offsets, a retained tree that applies a batch whole or not at all, a producer that turns descriptions into batches, the mapping from today's elements and style calls, and conformance vectors. No dependencies; builds for `wasm32-unknown-unknown`. Interactive pages reach the desktop browser and the wasm shell in it, in one process. See [`docs/VIEW.md`](docs/VIEW.md). | built |
| `crates/rweb-guest` | The native engine for guest pages, whose logic is a core WebAssembly module following the guest contract instead of Rust source: Wasmtime with Cranelift, no WASI, no code cache on disk; each call with a time budget, memory and output bounded, every instance on a thread of its own. Not a dependency of the runtime or the server; the desktop browser runs announced guest pages on it. See [`docs/GUEST.md`](docs/GUEST.md). | built |
| `apps/rweb-browser` | The desktop browser on GPUI: tabs, history across origins with scroll restore, a URL bar with security state and retry, permission prompts in the chrome with revocable grant pills, find and copy, a devtools drawer (what produces the page and where its guest module came from, transfers, memory, GPU, diagnostics, console, cookies), an in-memory cookie jar per process, a tab router that sends HTML answers through the HTML fallback policy (set on the command line) and hands a sign-in back to the Rust page with its session, HTML pages in WebKit web views over the page area on macOS with an engine badge in the URL bar, links' pages fetched ahead from the page's own origin when the pointer rests on them (`--no-fetch-ahead` turns it off) and drawn at once when followed, `--smoke`. It interprets no page code: documents and scenes come as their data, interactive pages run as their guest modules, and a page whose guest cannot run shows its first frame, not interactive, with why. The window needs feature `gpui`. See [`docs/BROWSER.md`](docs/BROWSER.md). | built |
| `crates/rweb-host` | The guest host's core, without an engine or an interpreter: the guest lifecycle and its one mover, the limits, the interface checks (also read from a module's bytes), the driver that runs a guest page and the view reader. The client runtime and the wasm shell both use it. Builds for `wasm32-unknown-unknown`. See [`docs/GUEST.md`](docs/GUEST.md). | built |
| `apps/rweb-wasm-shell` | The WebAssembly shell that makes interactive pages interactive in ordinary browsers: a small host that takes over the first frame in the server's HTML, runs the page's guest module with the browser's WebAssembly in a dedicated worker, applies its view batches to the DOM in place and carries out its requests with `fetch`. It links no interpreter. See [`docs/WEB.md`](docs/WEB.md). | built |
| `tools/rweb-shell-build` | Builds the shell's served files (wasm-bindgen as a library) and its loader, with the worker's source written into it. | built |
| `tools/rweb-guest-build` | Builds an app's guest module (its client build for `wasm32-unknown-unknown`) and prints its hash and size. | built |
| `tools/rweb-bench` | Times page loads of the orders example behind a loopback proxy that adds a round-trip time: the desktop browser's `--smoke` run and, for reference, the server's HTML in headless Chrome over the DevTools protocol, with the wasm shell's own "interactive" clock; `--shell-check` checks the shell in Chrome. Reports only. | built |

`examples/orders` is a complete app: a list page and a page per order with loaders, an
interactive page that calls both server functions from click handlers, a 25,000-word handbook
(`/handbook`) for the document view, a 3D showroom (`/showroom`) whose models the server
generates at start, two server functions (one idempotent), shared types, a
server-only store and secrets that never reach clients. Its interactive page runs only as its
guest module, so build that first; then run it with `cargo run -p rweb-example-orders` and ask
for one URL three ways:

```sh
cargo run -p rweb-guest-build -- rweb-example-orders-guest
cargo run -p rweb-example-orders
curl -H 'Accept: text/html' http://127.0.0.1:3000/orders/1
curl -H 'Accept: text/markdown' http://127.0.0.1:3000/orders
curl -H 'Accept: application/x-rweb-frame' http://127.0.0.1:3000/orders/1 | xxd | head
```

Open it in the desktop browser, or in any web browser with the wasm shell (both run the
actions page's guest module). The first build takes
a while: debug builds optimize the dependencies and the two drawing crates, because an
unoptimized browser redraws 3D pages and scrolls long documents with visible lag.

```sh
cargo run -p rweb-browser --features gpui -- localhost:3000/orders

cargo run -p rweb-guest-build -- rweb-example-orders-guest
cargo build -p rweb-wasm-shell --target wasm32-unknown-unknown --profile shell
cargo run -p rweb-shell-build -- \
    target/wasm32-unknown-unknown/shell/rweb_wasm_shell.wasm target/rweb-shell
RWEB_SHELL_DIR=target/rweb-shell cargo run -p rweb-example-orders
# then open http://127.0.0.1:3000/orders/1/actions
```

Its end-to-end tests run a real server on a loopback port. `tests/e2e.rs` checks the wire with
the protocol crate and a sandboxed `hot-ui` engine; `tests/client.rs` runs the client runtime
as the browser makes it against it: pages come as the server's data with no code fetched, the
actions page runs as its guest and calls both server functions, a server built from changed
types answers the guest `stale` and nothing runs twice, a late response is dropped, the guest
gives the same trees as the page compiled natively, and the showroom's scene and models load.

`examples/orders-guest` declares the actions page as a guest page; `tests/guest.rs` checks that
the server's first frame of it is the guest's first snapshot. The example's server needs the
module the build tool wrote (it does not start without it, and names the command), and the
desktop browser runs the actions page as a guest:

```sh
cargo run -p rweb-guest-build -- rweb-example-orders-guest   # prints the hash, size and path
RWEB_ADDR=127.0.0.1:3000 cargo run -p rweb-example-orders    # says which module it offers
cargo run -p rweb-browser --features gpui -- localhost:3000/orders/1/actions
```

`tests/fixture-server` and `tests/fixture-client` compile one small app (`tests/fixture-app`)
as a server build and as a client build, and test the macros' output in both.
`tests/fixture-guest` holds the interactive pages the browser's tests run as a guest module.

## How it fits together

- **Two builds of one crate.** An app declares an `ssr` feature. With it, `#[server]`
  functions keep their bodies and get an RPC handler, and each `#[page]` and `#[server]`
  function gets a hidden metadata constant. The app lists them in a manifest with
  `rweb::manifest! { pages: [..], server_fns: [..] }`: nothing registers itself, and there is no
  code that runs before `main`. Without `ssr`, `#[server]` bodies are calls through the RPC
  transport.
- **The macros are not the security boundary.** The server projects the source it sends to
  browsers (removing server bodies, server-only items and imports, and failing closed if any
  remain); a runtime that interprets it runs it on the VM, where the only reachable functions
  are the ones the runtime registers and authority comes only from opaque capability values the
  runtime creates. The desktop browser and the wasm shell interpret none: an interactive page
  runs as its guest module, a document or 3D page comes as its data.
- **Code before data.** A frame stream sends the route header (every module's item list), then
  the items the client's cache digest says it lacks, then the props, so the browser compiles
  while the server is still loading data. For a page that runs as a guest, the server also
  renders the page's first frame itself and sends it before the props, so the desktop browser
  draws the page before the module is fetched or compiled; to a browser that says it lacks the
  module, it sends the module's bytes at the end of the same stream, so a first visit needs no
  second request. A document or 3D page needs no
  code at all in a client that says it draws such pages from data: the server calls the page
  natively with its loader's result and sends the document or scene, and the desktop browser
  draws that. An interactive page asked for as HTML shows its first frame, written with the
  same element definition the wasm shell uses. Items are content-addressed (BLAKE3) and also served
  one by one from immutable URLs, so a false positive of the digest costs one fetch, never a
  broken page.
- **One schema hash.** `rweb_protocol::schema::schema_hash` is the only definition of when a
  client stub and a server function still agree on their bytes; the server's build step computes
  it from the parsed source and writes it into both. A stale client gets `409` and the updated
  code.

The bytes, headers and paths are specified in [`docs/PROTOCOL.md`](docs/PROTOCOL.md); what the
server sends to clients and what it refuses is in [`docs/SERVER.md`](docs/SERVER.md); the trust
boundaries and what is not defended against are in [`docs/SECURITY.md`](docs/SECURITY.md). The
view format, the UI tree as bytes that interactive pages reach the desktop browser and the wasm
shell in, is specified in [`docs/VIEW.md`](docs/VIEW.md). The guest contract, how a page whose logic is a
WebAssembly module talks to its host, is in [`docs/GUEST.md`](docs/GUEST.md).

## Checks

Rust 1.100 or later, for every crate and feature. The repository's checks:

```sh
cargo fmt --all --check
cargo clippy --workspace --all-targets -- -D warnings                       # without GPUI
cargo test --workspace                                                      # without GPUI
cargo clippy --workspace --all-targets --all-features -- -D warnings
cargo test --workspace --all-features
cargo test -p rweb-server --test e2e_fullstack_negotiation                # the end-to-end gate
RUSTDOCFLAGS="-D warnings" cargo doc --no-deps --workspace --all-features
RUSTDOCFLAGS="-D warnings" cargo doc --no-deps --workspace                 # without GPUI
cargo check -p rweb-protocol -p rweb-sdk -p rweb-runtime -p rweb-flow -p rweb-3d -p rweb-view -p rweb-host --target wasm32-unknown-unknown
cargo clippy -p rweb-wasm-shell --target wasm32-unknown-unknown -- -D warnings
cargo clippy -p rweb-example-orders-guest -p rweb-fixture-guest --target wasm32-unknown-unknown -- -D warnings
cargo build -p rweb-wasm-shell --target wasm32-unknown-unknown --release
cargo build -p rweb-wasm-shell --target wasm32-unknown-unknown --profile shell     # as it is served
cargo clippy -p rweb-example-orders --no-default-features --all-targets -- -D warnings
cargo clippy -p rweb-webview --features test-support --all-targets -- -D warnings
cargo clippy -p rweb-webview --features os-webview --all-targets -- -D warnings   # macOS backend
cargo tree -p rweb-runtime --all-features | grep -i -E 'rweb-webview|wry|webview'   # must print nothing
cargo tree -p rweb-runtime --all-features -e normal,build | grep -i -E 'wasmtime|cranelift|rweb-guest'   # must print nothing
cargo tree -p rweb-server --all-features -e normal,build | grep -i -E 'wasmtime|cranelift|rweb-guest'    # must print nothing
cargo tree -p rweb-wasm-shell --target wasm32-unknown-unknown -e normal,build | grep -i -E 'hot-ui|wasmtime|cranelift|rweb-guest'   # must print nothing
```

The wasm shell's browser glue is checked in headless Chrome, locally (CI has no browser), after
building the example server, its guest module and the shell's files as `docs/WEB.md` says:

```sh
cargo run --release -p rweb-bench -- --shell-check --shell-dir target/rweb-shell
```

CI runs everything except the GPUI and GPU builds (`--all-features` turns on the `gpui` and
`gpui-test` features of `rweb-runtime`, `rweb-flow`, `rweb-3d` and `rweb-browser`, and
`rweb-3d`'s `wgpu`). Run them locally:

```sh
cargo test -p rweb-browser --all-features
cargo test -p rweb-runtime --features gpui-test --test gpui
cargo test -p rweb-flow --features gpui-test --test gpui
cargo test -p rweb-3d --features gpui-test --test gpui
cargo test -p rweb-3d --features wgpu --test gpu
RWEB_WINDOW_TEST=1 cargo test -p rweb-browser --features gpui --test os_webview_window   # macOS, opens a window
```

They open headless GPUI windows: the runtime's render a document page through `TabView` and
`DocumentFlow` and an interactive page through `GpuiBackend`, click them, and check the link
event and the server function call, and show a scene page through `Scene3dView`; the document
view's lay out and scroll a long document, resize, drag-select and copy, find a far match,
click a link, and replace one block; the 3D view's orbit, pick, fetch models through the
embedder (again only for new ones), and show quota and fetch errors. The GPU tests render known scenes on a real adapter (colors,
sRGB, textures, picking against the drawn pixels, quota refusals, multisampling falling back
to one sample, a lost device); without an adapter each prints why and passes.

The document view's measurements (reported, never asserted) come from
`cargo bench -p rweb-flow`, and with GPUI's text system from
`cargo bench -p rweb-flow --features gpui`; the 3D view's from
`cargo bench -p rweb-3d --features wgpu`.

Page load timings (reported, never asserted) come from `tools/rweb-bench`. It starts the orders
example (release build) and a TCP proxy on loopback that holds every chunk for half a chosen
round-trip time in each direction, and a new connection's first request for one more round trip
(the handshake a real network costs); it does not model bandwidth, loss or TLS. Through that
proxy it times the desktop browser's `--smoke` run, by the browser's own number (from submitting
the URL to one frame laid out and painted) and by its own clock (from process launch to the smoke
line), and, for reference, the same server's HTML in headless Chrome with a fresh profile: response
start, first and largest contentful paint and `DOMContentLoaded` from the page's Performance
Timeline, and process launch to first contentful paint. Each page is loaded cold, again in the
same process, again in a second process on the same cache or profile, and one page after another
in a running browser, several times at each round-trip time (0, 40 and 100 ms by default). It
prints Markdown tables of medians, minimums, maximums and every value, writes every run as JSON
to a file you name, and writes nothing into the repository:

```sh
cargo build --release -p rweb-example-orders
cargo build --release -p rweb-browser --features gpui
cargo run -p rweb-guest-build -- rweb-example-orders-guest
cargo run --release -p rweb-bench -- --json /tmp/runs.json      # --help: options and clocks
```

The end-to-end gate (`crates/rweb-server/tests/e2e_fullstack_negotiation.rs`) runs the orders
example's real server and the native client runtime over loopback: code frames before props and
the first rendered tree (the time to it is printed, about 3–4 ms in a debug build and 1 ms in
release on the development Mac), Markdown, semantic HTML that loads the wasm shell only when the
server has one, no server-only token in any client source nor in the guest module, and a schema
change while a guest page is open that answers its call `stale` and sends nothing twice.
`tools/rweb-guest-build/tests/server_only.rs` builds every guest module of the workspace and
checks that none holds its app's server-only text. `crates/rweb-runtime/tests/capabilities.rs` drives every capability
method from page code through the prompts, including refusals and revocation. The browser's
headless window tests browse the example, follow links and `Navigator.go`, go back with scroll
restored, find in the handbook, show what produces each page in devtools, run the actions page as
its guest (and leave its first frame not interactive when the guest cannot run), answer and
revoke prompts, and release a closed tab's GPU memory.

Tests use no network beyond loopback, no fixed ports, no sleeps, and no assertions on time. Property tests (`proptest`) cover the frame codec
under arbitrary chunking and arbitrary input, the cache digest, the schema hash, the
document view's height tree and scroll anchoring, and the glTF loader under truncated and
mutated files.

## License

Licensed under either of [Apache License, Version 2.0](LICENSE-APACHE) or
[MIT license](LICENSE-MIT) at your option.

Unless you explicitly state otherwise, any contribution intentionally submitted for inclusion in
this work by you, as defined in the Apache-2.0 license, shall be dual licensed as above, without
any additional terms or conditions.
