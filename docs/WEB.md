# rweb on the web

Every rweb page is complete HTML (`docs/PROTOCOL.md` section 3.2). In an ordinary browser, the
**wasm shell** (`apps/rweb-wasm-shell`) makes it interactive: a small WebAssembly program that
runs the page's code with the same client runtime a native browser uses, and shows interactive
pages in the DOM. A server opts in by serving the shell's files; without them, or with
scripting off, the HTML is the page.

```text
cargo build -p rweb-wasm-shell --target wasm32-unknown-unknown --release
cargo run -p rweb-shell-build -- \
    target/wasm32-unknown-unknown/release/rweb_wasm_shell.wasm target/rweb-shell
RWEB_SHELL_DIR=target/rweb-shell cargo run -p rweb-example-orders
# then open http://127.0.0.1:3000/orders/1/actions
```

In a server of your own: `ServerConfig::default().with_shell(ShellAssets::from_dir(dir)?)`.

## What builds for the web

Checked with `cargo check --target wasm32-unknown-unknown`, on Rust 1.100 (the minimum):

| Crate or build | wasm32 | Notes |
|---|---|---|
| `rweb-protocol`, `rweb-sdk`, `rweb-runtime`, `rweb-flow`, `rweb-3d` | yes | No clock, thread or GPU in their cores. |
| `rweb-runtime --features web` | yes | `web::WebFetcher` over the browser's `fetch`. |
| `rweb-3d --features wgpu` | yes | WebGPU and WebGL 2 back ends; `PresentSurface` draws into a canvas (`docs/THREE_D.md`). |
| `rweb-wasm-shell` (release) | yes | The shell itself. |
| GPUI through `gpui-kit = "=0.10.0"`, with or without `gpui-fast` | **no** | `gpui-kit` turns on its web platforms' default `multithreaded` feature, which pulls `wasm_thread` 0.3.3, and that crate needs `#![feature(stdarch_wasm_atomic_wait)]`: `error[E0554]: #![feature] may not be used on the stable release channel`. A dependent cannot turn the feature off. |
| `gpui-fast` and `gpui-fast-platform` 0.1.17 directly, without default features | yes | The single-threaded web platform builds. rweb's bridge is generated for `gpui-kit`'s API, so this is not a usable path without changes to `gpui-kit`. |

With a nightly compiler for the same crates (tried only as evidence, through
`RUSTC_BOOTSTRAP=1`), `gpui-kit` and `rweb-runtime --features gpui` do build for wasm32. GPUI's
web platform would then need, from the embedder: a page that gives up the whole body (it
appends its own full-window `<canvas>` and supports one window), fonts loaded into its text
system before the first window (its font database starts empty; a canvas-2D fallback covers
missing glyphs), and, for its multithreaded executor, `SharedArrayBuffer` (cross-origin
isolation headers); without them it falls back to one thread.

## Why the shell draws with the DOM

The shell runs pages on the runtime's headless backend (`tree::TreeBackend`) and turns the
element tree into DOM nodes, instead of running GPUI in a canvas:

- GPUI for the web does not build with the repository's toolchains (above).
- The DOM is what the page already is: text stays selectable, searchable and readable by
  assistive technology; the browser lays out and scrolls; the HTML the server sent remains the
  page for every reader that does not run the shell.
- The shell is one module of a few megabytes (below), with no fonts to ship.

The cost: an interactive page shows with the tree backend's elements and styles (below), not
pixel for pixel as in a GPUI browser.

## How a page starts

1. The page's head loads `/_rweb/shell/<hash>/boot.js` as a module script; module scripts run
   after the document is parsed.
2. `boot.js` imports the generated glue and instantiates the module, whose start function reads
   `<script id="rweb-boot">`. The boot data is checked as hostile input (`boot::BootData`): at
   most 4 MiB, exactly the expected fields, a route that parses, entry names that are
   identifiers, known capability bits, canonical base64url props. The location's path must match
   the route. Anything else keeps the HTML (with a notice for bad boot data).
3. The shell asks only for the code (`X-Rweb-Mode: code`) and starts the page from the boot
   data's props (`TabHandle::open_with_props`), so the loader does not run twice. The request
   goes through the runtime's verified symbol cache like any other.
4. What it shows depends on the page:

| Page | What the browser shows |
|---|---|
| Element (interactive) | The server's HTML already shows the page's first frame in `<main>` (below); the shell replaces it with the page's DOM, changed in place on each render; clicks and tasks run. |
| Document | The server's HTML, untouched (it is the same document). |
| 3D scene | The server's HTML, with a notice that the shell does not draw scenes yet. |
| Fails to load, compile or decode | The server's HTML, with a notice saying why. |
| Error page (no boot data) | The server's HTML. |

The shell's life is one state (`shell::ShellState`: idle, loading, interactive, kept, broken)
changed in one place (`Shell::apply`).

## Interactive pages in the DOM

An interactive page's renders arrive as view batches (`docs/VIEW.md`): a snapshot, then
patches. The shell keeps the tree they build (`rweb_runtime::view::ViewReader`) and a map from
node id to DOM node. Each batch is applied to the tree first, within the format's limits (at
most 128 levels, a text node counting as one, and 20,000 nodes); only a batch the tree accepts
is replayed on the DOM (`dom::replay`), with `createElement`, `createTextNode`, `setAttribute`,
`removeAttribute`, `insertBefore` and `remove` (never markup): elements are created with their
final attributes, existing ones get only the attributes their changed properties affect, a
removed subtree's ids are forgotten, and `<main>` is not replaced, so elements keep their
identity, focus and text selection across renders. A snapshot (the first frame, or the whole
frame after a refused batch) starts from an empty `<main>`. A refused batch changes nothing on
the page; a notice says why.

What each node is is defined once, in the view format's crate (`rweb_view::html`), and the
server writes an interactive page's first frame as HTML with the same definition (`docs/SERVER.md`):
the server's `<main>` is the elements, classes, inline styles and `data-rweb-node` ids the shell
builds from the same frame. The shell owns the DOM calls and the replay; the server owns the
page around `<main>`. What each node is (`rweb_view::html::attrs`, re-exported as `dom::attrs`,
one function of its properties):

- a box is a `div` with `class` `rweb-box` (`rweb-error` for a failure shown in place, which
  also has `role="alert"`); text is a text node; an element the shell does not know and has no
  fallback for is a `div` with `class` `rweb-unknown` and `display:contents`, so its children
  stand in its place;
- `.id(..)` is `data-rweb-id`; `.aria_label(..)` is `aria-label`; an element with a click
  handler, with or without an id, gets `role="button"` and `tabindex="0"`; every element has
  `data-rweb-node`, its node id;
- the style properties become inline CSS (`rweb_view::html::css`), in pixels, one group per property in the
  format's order: `flow` (`display:flex` with a direction), padding (one `padding` when all four
  sides are equal), `gap`, `grow` (`flex:1 1 0%`), full width and height, `align`, `justify`,
  text size, bold, border width (with `border-style:solid`), corner radius, cursor, and the
  three colors in hex (`#rrggbb`, or `#rrggbbaa` when not opaque). The style methods map to
  those properties as `docs/VIEW.md` section 9 says; anything else is left out.

**Taking over from the server's frame.** The shell takes over as before: its first batch is a
snapshot, which empties `<main>` and builds the page's DOM, then puts it in. That happens in
one synchronous call, inside one task of the page's event loop, so the browser never paints
the empty `<main>` between the two: what was visible is the server's first frame, and the next
paint is the shell's, built from the same render of the same props, so the same elements in
the same place. Until the shell's module has loaded, compiled and fetched the page's code, the
server's frame is what shows: it draws, but its buttons do nothing (they have `role="button"`
and `tabindex` but no listener yet). A shell that cannot start keeps the server's frame with
a notice.

One click listener and one key listener sit on `<main>`. A click inside an element with
`data-rweb-node` and `role="button"`, or Enter or Space on a focused one, sends that node id to
the page as an event (`Shell::click_node`, `TreeTab::dispatch_events`) and renders again; a node
that left the page meanwhile runs nothing and shows a notice.
Tasks the handler spawned run on the page's event loop (`TreeTab::tasks_detached` on
`wasm_bindgen_futures::spawn_local`, under the runtime's task bounds) while the page keeps
taking clicks; the page renders again when they finish. A navigation page code asks for with
its `Navigator` is a full page load (`location.assign`), so the next page arrives as HTML with
its own boot data.

A notice (`<div class="rweb-notice" role="status">`) is put before `<main>` for a banner the
runtime shows over a page (a later failure), or for why the page stays HTML. The classes are
there for the site's own CSS; the shell adds no stylesheet.

## The files and the loader

The module `cargo` builds imports its JavaScript side from a placeholder module,
`__wbindgen_placeholder__`, that no browser can load; the `wasm-bindgen` command normally
rewrites it. The repository does the same without an installed command: `tools/rweb-shell-build`
runs `wasm-bindgen-cli-support` (the library behind the command, pinned to the exact version of
`wasm-bindgen`) with `--target web` semantics and writes, as one directory replaced whole:

| File | What it is |
|---|---|
| `rweb_wasm_shell_bg.wasm` | The module, its imports rewritten. |
| `rweb_wasm_shell.js` | The generated glue (an ES module). |
| `boot.js` | The loader (`apps/rweb-wasm-shell/js/boot.js`, hand-written): imports the glue and instantiates the module from a URL relative to itself. |

The tool's own build is about 7 seconds (debug, from a warm dependency cache): `walrus`,
`wasmparser`, `wasm-encoder`, `gimli` and a few small crates, none of them in any library's
dependency graph.

`wasm-opt` is not used. Running `wasm-opt -Oz` on `rweb_wasm_shell_bg.wasm` after the tool is
optional and safe; the server serves whatever the directory holds.

## Sizes

Release build, Rust 1.100, no `wasm-opt`:

| File | Bytes | Brotli (`-q 11`) |
|---|---|---|
| `rweb_wasm_shell.wasm` (cargo's output) | 5,016,591 | 776,776 |
| `rweb_wasm_shell_bg.wasm` (after the tool) | 3,978,632 | 662,208 |
| `rweb_wasm_shell.js` | 25,759 | 4,608 |
| `boot.js` | 581 | 292 |

The module is the client runtime with everything it links: the `hot-ui` VM and the `syn`
parser it compiles page code with, the frame decoder and zstd decoder. It has not been broken
down by crate (no size profiler is installed).

## `unsafe` and the generated glue

The shell keeps `#![forbid(unsafe_code)]`. `#[wasm_bindgen]` expands to code with
`#[export_name]` and `unsafe` blocks, but the expansion comes from an external procedural
macro, and rustc does not report the `unsafe_code` lint inside such expansions. The shell's own
source has no `unsafe`; the glue's is wasm-bindgen's, as in every crate that uses it.

## Tests

Everything but the entry module is plain Rust and tested natively (`cargo test -p
rweb-wasm-shell`): boot data parsing with hostile input, the CSS of every style method and the
attributes of a node, that what the mount builds, written out, is the HTML the server writes
for the same tree (hostile ids, labels and text included), and the shell driver against a
scripted server, with a mount that builds
a DOM in memory from the shell's calls and checks it against the shell's tree after each render
(element pages mount and take clicks, a click that changes one text makes one text change and
nothing else, a refused batch reaches the mount as nothing, tasks run detached, documents and
scenes keep the HTML, bad boot data makes no request, a page that breaks shows its error,
navigation requests are handed on). The server's side is tested in
`examples/orders/tests/shell.rs`, and `examples/orders/tests/html_frame.rs` checks that the
interactive page's HTML is the tree the interpreted page builds on its first render.

The entry module and `web::WebFetcher` are browser glue with no native test. They were run by
hand in a browser against the example server: `/orders/1/actions` mounts, Refresh and Cancel
call their server functions and show the result, Enter on a focused button clicks it,
`/orders/2` keeps its HTML, `/showroom` shows the scene notice. `wasm-bindgen-test` is not set
up; with `wasm-bindgen-test-runner` and a browser driver installed, a test crate on
`wasm-bindgen-test` could drive `WebFetcher` against the example server.

## Gaps

- 3D scene pages are not drawn by the shell. `rweb-3d`'s `PresentSurface` presents to a canvas
  and builds for wasm32, but the shell does not include the 3D view (its input, model fetching
  and frame loop live in the GPUI element today) and it has not been run in a browser.
- Element pages use the tree backend's element surface: `div`, `h_flex`, `v_flex`, the style
  methods above, `id`, `aria_label`, `child`, `children` and `on_click`. A page that uses other
  GPUI methods fails to render in the shell (it shows its error) while it works in a GPUI
  browser.
- Tasks show their result when every task of a click has finished, not at each intermediate
  `cx.notify()`.
- Links and history inside the shell are full page loads; the symbol cache lives as long as
  the page (nothing persists it across loads yet).
- The boot data's capability mask is checked but not used: the runtime grants from the code
  stream's route header, as for any load.
