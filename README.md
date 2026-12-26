# rweb

A pure-Rust browser and full-stack framework whose clients run only WebAssembly.

An rweb app is one Rust crate. Its server build runs loaders and server functions and renders
every page natively; its interactive pages are also compiled, from a small guest crate, into one
WebAssembly guest module. The browser draws document and 3D pages from the data the server
sends, and runs interactive pages as that module, in a sandbox with only the authority the page
was granted. No page source reaches a client. One URL serves three audiences: the rweb browser
gets a binary frame stream, agents get Markdown, and everything else gets semantic HTML (which
loads a small WebAssembly shell for interactive pages).

```rust
use rweb::prelude::*;

#[server(idempotent)]
pub async fn load_order(id: u64) -> Result<Order, RpcError> {
    // Runs on the server only. In the guest module, this body is a network call.
    db::orders().find(id).await
}

#[page("/orders/{id}", loader = load_order)]
pub fn order_detail(order: &Order) -> Document {
    // Called on the server; the browser draws the document it returns.
    ...
}

#[page("/orders/{id}/actions")]
pub fn order_actions(id: u64, window: &mut Window, cx: &mut App) -> Div {
    // Compiled into the guest module, which runs it in the browser; the server renders its
    // first frame, so the page shows before the module runs.
    ...
}
```

## Status

**0.1.0, not published: every part exists and is tested on macOS; nothing is on crates.io
(every crate has `publish = false`).** Linux, Windows and Android are not verified.

| Crate | What it is | State |
|---|---|---|
| `crates/rweb-protocol` | The wire protocol, major 2: frame streams (incremental decoder for hostile input, encoder, the frame order rules in one place, a refused major said as which side is out of date), the route header, the guest module's announcement and input, schema hashes as values, capability masks, header names and values, content negotiation, URL paths, route patterns, HTTP cookie parsing and matching (RFC 6265), the one absolute URL parser, the manifest grammar and the page and server function signature rules the macros check. `vectors/server-driven.json` is what a server of server-driven pages answers, request by request, as data for a server in any language; `vectors/scene.json` is scenes and their bytes. Builds for `wasm32-unknown-unknown`. See [`docs/PROTOCOL.md`](docs/PROTOCOL.md). | built |
| `crates/rweb-sdk` (library `rweb`) | What apps import: `#[page]` (an interactive page runs in the browser or, with `runs = server`, on its server), `#[server]`, `manifest!`, opaque capability values, the document model, declarative 3D scene descriptions and their form as bytes, the RPC client side, the manifest types. Builds for `wasm32-unknown-unknown`. | built |
| `crates/rweb-macros` | The proc macros behind `#[page]`, `#[server]` and `manifest!`. | built |
| `crates/rweb-server` | The server, built from the app's manifest, its native pages and server functions, and its guest modules (one, or several that share its pages): the one schema hash computation, an axum server (HTTP/1.1 and HTTP/2) with negotiation, frame streams that announce the guest module and send the route header before the loader finishes, the page's first frame rendered natively, document and scene pages as data, HTML and Markdown rendering, the guest module, wasm shell and RPC endpoints, and a bounded table of the pages whose logic stays on the server, with the endpoint their events come to. See [`docs/SERVER.md`](docs/SERVER.md). | built |
| `crates/rweb-runtime` | A browser tab without a window: transport, the tab state machine, document and scene pages kept as data, interactive pages held for their guest and the guest pages that run them, pages driven by their server under the same checks, verified guest modules kept in memory and on disk and fetched and compiled once for every page that needs one at the time, capabilities, memory limits, pages fetched ahead of a link being followed (bounded, never authority), and a native fetcher with a cookie jar, connections kept open per origin or opened ahead of a request, and TLS sessions resumed per origin (feature `native`). Its core builds for `wasm32-unknown-unknown`. See [`docs/RUNTIME.md`](docs/RUNTIME.md). | built |
| `crates/rweb-flow` | The document view: a Fenwick-tree virtualizer with scroll anchoring, a two-tier shaping cache under one byte budget, UAX #14 line breaking with bidi, layout of every block kind, selection and copy (text and Markdown) across off-screen blocks, find with `memmem`; a pure-Rust HarfRust shaper and the `DocumentFlow` GPUI element (feature `gpui`). Its core builds for `wasm32-unknown-unknown`. See [`docs/FLOW.md`](docs/FLOW.md). | built |
| `crates/rweb-3d` | The 3D view: a gate for page-written WGSL (parse, validate, interface, static cost bound), per-origin GPU memory quotas charged before anything is created, glTF 2.0 loading for hostile input, an orbit camera, BVH picking, a wgpu PBR renderer with MSAA and instancing (feature `wgpu`), and the `Scene3dView` GPUI element (feature `gpui`). Its core builds for `wasm32-unknown-unknown`. See [`docs/THREE_D.md`](docs/THREE_D.md). | built |
| `crates/rweb-webview` | The rules of an HTML fallback, without a window: the origin policy (three modes, host patterns, downgrade protection), the known Rust origins, the web surface seam, the navigation rule, the cookie bridge rules, the surfaces' lifecycle and their hand-over to a window; behind feature `os-webview`, the macOS backend on WebKit (through wry). The browser's tab model applies them. See [`docs/WEBVIEW.md`](docs/WEBVIEW.md). | built; macOS backend only |
| `crates/rweb-view` | The view format: a UI tree as bytes (records with tag, length and payload; a snapshot, then keyed patches; events), its vocabulary in one file with generated tables and a registry of assigned tags, a bounded decoder with typed errors at byte offsets, a retained tree that applies a batch whole or not at all, text, links and images with the one rule for which URLs a page may name, the user's side of a page's controls with the one rule for what a page may write to them, what a page declares and the browser carries out by itself (looks of states, disclosures, quiet times, keys, dialogs, popovers, menus and tooltips), a producer that turns descriptions into batches, templates that say once what rows have in common, the mapping from today's elements and style calls, and conformance vectors. No dependencies; builds for `wasm32-unknown-unknown`. Interactive pages reach the desktop browser and the wasm shell in it, from a guest module in their own process or from the page's server. See [`docs/VIEW.md`](docs/VIEW.md). | built |
| `crates/rweb-guest` | The native engine for guest pages, whose logic is a core WebAssembly module following the guest contract: Wasmtime with Cranelift, no WASI, no code cache on disk; each call with a time budget, memory and output bounded, every instance on a thread of its own. Not a dependency of the runtime or the server; the desktop browser runs announced guest pages on it. See [`docs/GUEST.md`](docs/GUEST.md). | built |
| `apps/rweb-browser` | The desktop browser on GPUI: tabs, history across origins with scroll restore, a URL bar with security state and retry, permission prompts in the chrome with revocable grant pills, copy, find through every document and interactive page on screen, a devtools drawer (what produces the page and where its guest module came from, transfers, memory, GPU, diagnostics, console, cookies), an in-memory cookie jar per process, a tab router that sends HTML answers through the HTML fallback policy (set on the command line) and hands a sign-in back to the Rust page with its session, HTML pages in WebKit web views over the page area on macOS with an engine badge in the URL bar, links' pages, of documents and of interactive pages, fetched ahead from the page's own origin when the pointer rests on them (`--no-fetch-ahead` turns it off) and drawn at once when followed, connections opened ahead to another origin the user may go to (`--no-connect-ahead` turns it off), `--smoke`. Documents and scenes come as their data, interactive pages run as their guest modules, a page whose guest cannot run shows its first frame, not interactive, with why, a page whose logic stays on its server runs with no module at all, and a stream of another protocol major shows a page saying whether the site or the browser is out of date. Several pages show at once as squares on a stage, each with its own address, prompts and page, and a bar has the tabs and three desks, each with tabs and a stage of its own. The next start has them again, and loads what shows. Tabs, squares, the gutters between them and the bar are dragged, and every such move is a command of a menu too. A field over the squares and the address field open an address, or ask web searches and AI services, and say who gets what before it is sent; an AI service answers in a conversation of its own, which streams in. A link opens beside its page with the middle button, a passage that is selected can be looked for or asked about, and what several conversations answered to one question can be compared. Over the internet nothing of an open page goes along that the user did not pick for that conversation, a square they locked is not read, and a line says what goes. The services, their models and their keys are configured in the environment. The window needs feature `gpui`. See [`docs/BROWSER.md`](docs/BROWSER.md). | built |
| `crates/rweb-host` | The guest host's core, without an engine: the guest lifecycle and its one mover, the limits, the interface checks (also read from a module's bytes), the driver that runs a guest page with the queue of what the user did meanwhile, the rules by which a page is driven by its server, and the view reader. The client runtime and the wasm shell both use it. Builds for `wasm32-unknown-unknown`. See [`docs/GUEST.md`](docs/GUEST.md). | built |
| `apps/rweb-wasm-shell` | The WebAssembly shell that makes interactive pages interactive in ordinary browsers: a small host that takes over the first frame in the server's HTML, runs the page's guest module with the browser's WebAssembly in a dedicated worker, or exchanges events with the server that keeps the page's logic, applies the view batches to the DOM in place and carries out the page's requests with `fetch`. See [`docs/WEB.md`](docs/WEB.md). | built |
| `sdk/typescript` | A second implementation of the view format's producer side, in TypeScript for Node, with no runtime dependencies: its tables generated from the vocabulary file, elements to build a tree with, canonical snapshots, the producer's patches between two trees, the rows of lists as uses of templates for a browser that reads them, the retained tree, the text forms, the same HTML, frame streams at protocol major 2 with the first frame as a zstd frame, negotiation as the Rust server does it, route patterns with checked parameters, and a site served by Node's own `http` module. A page's logic runs in it too, as plain functions over a state: it is the second server that drives pages (events, a bounded table of open pages, answers that come in parts), so the desktop browser opens such a page and clicks through it with no module and nothing of its own changed. It serves articles too, sent a screen at a time and as plain HTML, and 3D scenes, described as plain objects. Checked against the conformance vectors, against the Rust producer on generated trees, and against the Rust server on one page written for both. Given the wasm shell's files, its HTML loads them and an ordinary browser runs those pages too; without them it shows their HTML, not interactive. See [`sdk/typescript/README.md`](sdk/typescript/README.md). | built |
| `tools/rweb-shell-build` | Builds the shell's served files (wasm-bindgen as a library) and its loader, with the worker's source written into it. | built |
| `tools/rweb-guest-build` | Builds an app's guest module (its client build for `wasm32-unknown-unknown`) and prints its hash, the identity of the app build it belongs to, and its size. | built |
| `sdk/zig` | A guest SDK in Zig, written from the guest contract and the view format alone: records with every length checked, a retained tree whose changes are a call's patch, templates that a page makes its rows by, requests and answers, the entry points, the self-description written by its build, tables generated from the vocabulary file. Tested against the shared conformance vectors. See [`sdk/zig/README.md`](sdk/zig/README.md). | built |
| `tools/rweb-bench` | Times page loads of the orders example behind a loopback proxy that adds a round-trip time: the desktop browser's `--smoke` run and, for reference, the server's HTML in headless Chrome over the DevTools protocol, with the wasm shell's own "interactive" clock; also the browser's fetcher over TLS on a new, a resumed and an already open connection; `--shell-check` checks the shell in Chrome. Reports only. | built |

`examples/orders` is a complete app: a list page and a page per order with loaders, an
interactive page that calls server functions from click handlers, a delivery form
(`/orders/{id}/delivery`) that a server function checks and saves, a page about an order
(`/orders/{id}/about`) with text, links and a picture beside its controls, its items to find and
pack (`/orders/{id}/items`), a page of what the browser carries out by itself, how it is shipped
(`/orders/{id}/shipping`), with a menu, a dialog, a popover and tooltips over the page and two
timers, where its parcel is (`/orders/{id}/parcel`), a page that runs on the server and changes
while you look, an archive (`/archive`) of 12,000 orders as one long list that holds the rows in view, a 25,000-word handbook
(`/handbook`) for the document view, a 3D showroom (`/showroom`) whose models the server
generates at start, three server functions (one idempotent), shared types, a
server-only store and secrets that never reach clients. Its interactive pages run as guests, by
its two guest modules (or on the server, with `RWEB_SERVER_DRIVEN=1`), so build those first; then
run it with `cargo run -p rweb-example-orders` and ask for one URL three ways:

```sh
cargo run -p rweb-guest-build -- rweb-example-orders-guest
cargo run -p rweb-guest-build -- rweb-example-orders-fulfillment-guest
cargo run -p rweb-example-orders
curl -H 'Accept: text/html' http://127.0.0.1:3000/orders/1
curl -H 'Accept: text/markdown' http://127.0.0.1:3000/orders
curl -H 'Accept: application/x-rweb-frame' http://127.0.0.1:3000/orders/1 | xxd | head
```

Open it in the desktop browser, or in any web browser with the wasm shell (both run the
interactive pages' guest modules, or have the server run the pages). The first build takes
a while: debug builds optimize the dependencies and the two drawing crates, because an
unoptimized browser redraws 3D pages and scrolls long documents with visible lag.

```sh
cargo run -p rweb-browser --features gpui -- localhost:3000/orders

cargo run -p rweb-guest-build -- rweb-example-orders-guest
cargo run -p rweb-guest-build -- rweb-example-orders-fulfillment-guest
cargo build -p rweb-wasm-shell --target wasm32-unknown-unknown --profile shell
cargo run -p rweb-shell-build -- \
    target/wasm32-unknown-unknown/shell/rweb_wasm_shell.wasm target/rweb-shell
RWEB_SHELL_DIR=target/rweb-shell cargo run -p rweb-example-orders
# then open http://127.0.0.1:3000/orders/1/actions, .../orders/1/delivery, .../orders/1/about,
# .../orders/1/items, .../orders/1/shipping, .../orders/1/parcel or http://127.0.0.1:3000/archive
```

Its end-to-end tests run a real server on a loopback port. `tests/e2e.rs` checks the wire with
the protocol crate's decoder; `tests/client.rs` runs the client runtime as the browser makes it
against it: pages come as the server's data, the actions page runs as its guest and calls
server functions, the delivery form is typed in, submitted and saved, as a guest and driven by
its server, a server with new guest modules answers the guest `stale` and nothing runs
twice, a late response is dropped, the guest gives the same trees as the page compiled
natively, and the showroom's scene and models load. `tests/serve.rs` starts the example's own
binary with and without its modules.

`examples/orders-guest` and `examples/orders-fulfillment-guest` declare the interactive pages as
guest pages: an order's actions, the page about it and its items in the one, its delivery form, its
shipping and the archive in the other. An app of this size needs one module; the example has two to
show how it is done, and [`docs/SERVER.md`](docs/SERVER.md) (section 5, "Several guest modules")
says when it pays. `tests/guest.rs` checks that the server's first frame of each page is the guest's
first snapshot. The example's server needs the modules the build tool wrote (it does not start
without both, nor with one built from other source, and names the command for each it needs), and
the desktop browser runs the pages as guests:

```sh
cargo run -p rweb-guest-build -- rweb-example-orders-guest   # prints the hash, build, size and path
cargo run -p rweb-guest-build -- rweb-example-orders-fulfillment-guest
RWEB_ADDR=127.0.0.1:3000 cargo run -p rweb-example-orders    # says which modules it offers
cargo run -p rweb-browser --features gpui -- localhost:3000/orders/1/actions
```

`examples/zig-guest` is a page whose guest is written in Zig with `sdk/zig`: a counter with a
reset, kept in the origin's store, and a list of rows to add, move up and remove. The Rust app
only declares the page (`#[page("/counter")]` with an empty body), so the server has no first
frame for it. The module is committed (`counter.wasm`), so nothing but the Zig check below
needs Zig; `tests/guest.rs` runs it on Wasmtime call by call and in the native runtime, and
`tests/serve.rs` checks how the server offers it:

```sh
cargo run -p rweb-example-zig-guest                           # says which module it offers
cargo run -p rweb-browser --features gpui -- localhost:3000/counter
(cd examples/zig-guest && zig build update)                   # after changing page/counter.zig
```

`examples/node-pages` is seven pages written in TypeScript, served by plain Node `http`
([its README](examples/node-pages/README.md)). Three have their logic in that server: `/basket` (a
counter, a list, a form), `/note` (a note in the browser's store) and `/orders/{id}/parcel` (where
the parcel of an order is, which changes while you look). `/hello/{name}` has none, and
the desktop browser says that it does not respond to input. `/guide` and `/handbook/{chapters}` are
articles, which the desktop browser draws as it draws a Rust server's documents, and `/showroom` is
the 3D page of `examples/orders`, its models generated too. `apps/rweb-browser/tests/node_driven.rs`
takes the browser through `/basket` and the parcel's page, and through the same pages written in
Rust, with the same tree after every step and the same bytes in the answers, and sends both servers
the requests of `crates/rweb-protocol/vectors/server-driven.json`, most of which no browser sends;
`node_pages.rs` compares what the two serve of `/hello/{name}`, failures included, of `/guide`,
written as a `Document` in Rust: the same view tree, the same text on screen, and of `/showroom`: the
same bytes, the same scene for the renderer. With Node 20 or later:

```sh
cd sdk/typescript && npm ci --ignore-scripts && npm run build && cd ../..
PORT=8080 node examples/node-pages/dist/server.js
cargo run -p rweb-browser --features gpui -- localhost:8080/basket
```

With `RWEB_SHELL_DIR` naming the wasm shell's files ([`docs/WEB.md`](docs/WEB.md)) `/basket` and
`/note` run in an ordinary browser as well.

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
- **Two kinds of artifact, no source on the wire.** The server binary is the app built with `ssr`.
  A guest module is a separate guest crate (`examples/orders-guest`) that depends on the app
  without `ssr` and lists interactive pages of it; `rweb-guest-build` compiles it for
  `wasm32-unknown-unknown`. Both builds record the same identity of the app crate's source,
  which the module carries, so the server does not start with a module built from other source.
  Tests check that no server-only text of the example reaches any
  module or response (`docs/SERVER.md`). In the browser the module runs in a sandbox: its only
  import is the guest contract's output call, every request it makes is checked against the
  page's grants, and each call has a time budget and bounded memory and output.
- **The page first, then the module.** A frame stream announces the guest module first, so the
  browser fetches and compiles it at once; then the route header, and, once the loader has
  finished, the page's first frame (the server renders it natively, so the browser draws the
  page before the module runs) and the module's input. To a browser that says it lacks the
  module, it sends the module's bytes at the end of the same stream, so a first visit needs no
  second request. A document or 3D page needs no code at all: the server calls the page natively
  with its loader's result and sends the document or scene, and the browser draws that. A document
  goes as a view tree any language can write, its first screen first: the browser draws that while
  the rest is on its way. A scene goes in a form of its own that any language can write too. An
  interactive page asked for as HTML shows its first frame, written with the same element
  definition the wasm shell uses.
- **One schema hash.** `rweb_server::build::schema_hash` is the only definition of a server
  function's schema hash: the function's name and the hash of the guest module that runs the
  page. A page gets the hash of each function in its input and sends it with each call; after a
  deployment with a new module, a page of the old one gets `409` and is loaded again once, and a
  second `409` says the page is out of date.
- **One guest module, or several.** An app can split its interactive pages over several modules,
  so that a visitor has only the code of the pages they use. Each page runs from one, and a link
  to a page of another brings that one; a deployment that changes one leaves the pages of the
  others alone.

The bytes, headers and paths are specified in [`docs/PROTOCOL.md`](docs/PROTOCOL.md); what the
server sends to clients and what it refuses is in [`docs/SERVER.md`](docs/SERVER.md); the trust
boundaries and what is not defended against are in [`docs/SECURITY.md`](docs/SECURITY.md).
[`docs/SERVER_DRIVEN.md`](docs/SERVER_DRIVEN.md) says how a server in any language drives a page. The
view format, the UI tree as bytes that interactive pages reach the desktop browser and the wasm
shell in, is specified in [`docs/VIEW.md`](docs/VIEW.md), and a 3D scene as bytes that any language
can write in [`docs/SCENE.md`](docs/SCENE.md). The guest contract, how a page whose logic is a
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
cargo clippy -p rweb-example-orders-guest -p rweb-example-orders-fulfillment-guest -p rweb-fixture-guest --target wasm32-unknown-unknown -- -D warnings
cargo build -p rweb-wasm-shell --target wasm32-unknown-unknown --release
cargo build -p rweb-wasm-shell --target wasm32-unknown-unknown --profile shell     # as it is served
cargo clippy -p rweb-example-orders --no-default-features --all-targets -- -D warnings
cargo clippy -p rweb-webview --features test-support --all-targets -- -D warnings
cargo clippy -p rweb-webview --features os-webview --all-targets -- -D warnings   # macOS backend
cargo tree -p rweb-runtime --all-features | grep -i -E 'rweb-webview|wry|webview'   # must print nothing
cargo tree -p rweb-runtime --all-features -e normal,build | grep -i -E 'wasmtime|cranelift|rweb-guest'   # must print nothing
cargo tree -p rweb-server --all-features -e normal,build | grep -i -E 'wasmtime|cranelift|rweb-guest'    # must print nothing
cargo tree -p rweb-wasm-shell --target wasm32-unknown-unknown -e normal,build | grep -i -E 'wasmtime|cranelift|rweb-guest'   # must print nothing
cargo tree -p rweb-wasm-shell --target wasm32-unknown-unknown -e normal,build | grep -i 'zstd'   # must print nothing
cargo tree --workspace --all-features --target all -e normal,build,dev | grep -i 'hot-ui'   # must print nothing
grep -i 'hot-ui' Cargo.lock                                                  # must print nothing
```

The TypeScript package's checks need Node 20 or later (and nothing else from npm than its two
pinned development dependencies); CI runs them in a job of their own:

```sh
cd sdk/typescript
npm ci --ignore-scripts
npm run check-generated                                     # the generated tables are current
npm test                                                    # builds it and the example, runs its tests
cd ../..
node --test apps/rweb-wasm-shell/js/boot.test.mjs           # the wasm shell's loader, in Node
cargo test -p rweb-view --test typescript -- --ignored      # against the Rust producer
cargo test -p rweb-browser --test node_pages -- --ignored   # a Node page, article and scene in the client runtime
cargo test -p rweb-browser --test node_driven -- --ignored  # a page Node drives, next to one Rust drives
cargo test -p rweb-browser --all-features --test gpui node_server -- --ignored   # and in the window (GPUI: not in CI)
```

The Zig SDK and the Zig page, with Zig 0.17.1 (CI runs them in a job of their own; no other
check needs Zig):

```sh
zig fmt --check sdk/zig examples/zig-guest
(cd sdk/zig && zig build test && zig build check)        # the SDK, the vectors, fresh tables
(cd examples/zig-guest && zig build check)               # the committed module is what it builds
(cd examples/zig-guest && node -e 'assert(WebAssembly.validate(fs.readFileSync("counter.wasm")))')  # and is valid WebAssembly
```

The wasm shell's browser glue is checked in headless Chrome, locally (CI has no browser), after
building the example server, its guest modules, the Zig guest example's server, the TypeScript
example and the shell's files as `docs/WEB.md` says:

```sh
cargo build --release -p rweb-example-orders -p rweb-example-zig-guest
(cd sdk/typescript && npm ci --ignore-scripts && npm run build)
cargo run --release -p rweb-bench -- --shell-check --shell-dir target/rweb-shell
```

CI runs everything except the GPUI and GPU builds (`--all-features` turns on the `gpui` and
`gpui-test` features of `rweb-flow`, `rweb-3d` and `rweb-browser`, and `rweb-3d`'s `wgpu`). Run
them locally, one at a time:

```sh
cargo test -p rweb-browser --all-features
cargo test -p rweb-flow --features gpui-test --test gpui
cargo test -p rweb-3d --features gpui-test --test gpui
cargo test -p rweb-3d --features wgpu --test gpu
RWEB_WINDOW_TEST=1 cargo test -p rweb-browser --features gpui --test os_webview_window   # macOS, opens a window
```

They open headless GPUI windows: the browser's browse the example and draw its pages; the document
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
(the handshake a real network costs); it does not model bandwidth or loss, and the browsers
load over plain HTTP. Through that
proxy it times the desktop browser's `--smoke` run, by the browser's own number (from submitting
the URL to one frame laid out and painted) and by its own clock (from process launch to the
smoke line), and, for reference, the same server's HTML in headless Chrome with a fresh profile:
response start, first and largest contentful paint and `DOMContentLoaded` from the page's
Performance Timeline, and process launch to first contentful paint. Each page is loaded cold,
again in the same process, again in a second process on the same cache or profile, and one page
after another in a running browser, several times at each round-trip time (0, 40 and 100 ms by
default). It also times a click on the orders example's actions page, and a submit of its delivery
form, to the drawn answer, as a guest and driven by the server (`--no-click` leaves them out); with
the wasm shell (`--shell-dir`) in Chrome too, to the changed DOM, with the load of each page clicked
driven by the server; and,
over TLS and without a browser,
the time the browser's fetcher takes to get a page on a new connection, on one that resumes an
earlier TLS session and on one opened ahead (`--no-connect` leaves it out). It prints Markdown
tables of medians, minimums, maximums and every value, writes every run as JSON to a file you name, and
writes nothing into the repository:

```sh
cargo build --release -p rweb-example-orders
cargo build --release -p rweb-browser --features gpui
cargo run -p rweb-guest-build -- rweb-example-orders-guest
cargo run -p rweb-guest-build -- rweb-example-orders-fulfillment-guest
cargo run --release -p rweb-bench -- --json /tmp/runs.json      # --help: options and clocks
```

The end-to-end gate (`crates/rweb-server/tests/e2e_fullstack_negotiation.rs`) runs the orders
example's real server and the native client runtime over loopback: the page's first frame
before the module's input and bytes, and the first rendered tree; one URL as a frame stream,
Markdown and semantic HTML that loads the wasm shell only when the server has one; no
server-only token in any response nor in a guest module; and a new guest module deployed
while a guest page is open, whose call is answered `stale`, reloads the page once, then says it
is out of date. `tools/rweb-guest-build/tests/server_only.rs` builds every guest module of the
workspace and checks that none holds its app's server-only text. The browser's headless window
tests browse the example, follow links (of documents and of interactive pages) and
`Navigator.go`, go back with scroll restored, find in the handbook, show what produces each
page in devtools, run the actions page as its guest (and leave its first frame not interactive
when the guest cannot run), run the Zig page as its guest (clicks, the store across a reload,
keyed rows), fill and submit forms with the page's logic in its guest and on its server, walk a page's
menu with the keys, open its dialog, popover and tooltips and turn its timers' clock, answer
and revoke prompts, and release a closed tab's GPU memory.

Tests use no network beyond loopback, no fixed ports, no sleeps, and no assertions on time.
Property tests (`proptest`) cover the frame codec under arbitrary chunking and arbitrary input,
the document view's height tree and scroll anchoring, and the glTF loader under truncated and
mutated files.

### Tests do not depend on timing

A test gives the same result however fast the machine is and whichever of two threads, processes
or requests goes first. Where the order matters, the test decides it, in one of three ways:

- **A gate the test opens.** What must not have happened yet is held at a place the test
  controls: a server's answer, a module's bytes, a row of the store. A state that passes by
  itself is looked at only while a gate holds the page in it.
- **A clock the test turns.** `ManualClock` for the pages a server runs (in Rust and in
  TypeScript), tokio's paused clock for the native fetcher, the test executor's clock in the
  window tests, and `WasmtimeEngine::with_time_held` for a guest's time budget.
- **A signal from what is waited for.** A channel, a condition variable, a waker or a child
  process's output, given once it is done.

A gate is two signals: what arrives says so, then waits for the test. In outline:

```rust
let gate = server.hold("/next");      // its answer waits for the test
let load = tab.follow_link("/next");
gate.arrived();                       // a signal: the request is there
assert!(tab.is_loading());            // true for as long as the gate is shut
gate.open();
block_on(load);                       // woken by the answer
assert_eq!(tab.title(), "Next");
```

A sleep, a retry or a longer timeout is none of these. A deadline in a test is a deadlock guard
only: far longer than the wait takes on any machine, and a test that reaches it fails, saying
"deadlock guard" and what it waited for. Polling once and asserting that something is still
pending needs a gate that keeps it pending.

To check a test, delay the other side where the two could race, and see the test pass in both
orders. The window tests' executor runs its ready tasks in an order drawn from a seed: with
`ITERATIONS=20` in the environment each window test runs under twenty of them, and `SEED` names
the first.

## License

Licensed under either of [Apache License, Version 2.0](LICENSE-APACHE) or
[MIT license](LICENSE-MIT) at your option.

Unless you explicitly state otherwise, any contribution intentionally submitted for inclusion in
this work by you, as defined in the Apache-2.0 license, shall be dual licensed as above, without
any additional terms or conditions.
