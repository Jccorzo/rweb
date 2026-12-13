# rweb on the web

Every rweb page is complete HTML (`docs/PROTOCOL.md` section 3.2). In an ordinary browser, the
**wasm shell** (`apps/rweb-wasm-shell`) makes it interactive: a small WebAssembly program that
runs the page's code with the same client runtime a native browser uses, and shows interactive
pages in the DOM. A server opts in by serving the shell's files; without them, or with
scripting off, the HTML is the page.

```text
cargo +stable build -p rweb-wasm-shell --target wasm32-unknown-unknown --release
cargo run -p rweb-shell-build -- \
    target/wasm32-unknown-unknown/release/rweb_wasm_shell.wasm target/rweb-shell
RWEB_SHELL_DIR=target/rweb-shell cargo run -p rweb-example-orders
# then open http://127.0.0.1:3000/orders/1/actions
```

In a server of your own: `ServerConfig::default().with_shell(ShellAssets::from_dir(dir)?)`.

## What builds for the web

Checked with `cargo check --target wasm32-unknown-unknown`, on Rust 1.94 (the minimum) unless
the row says otherwise:

| Crate or build | wasm32 | Notes |
|---|---|---|
| `rweb-protocol`, `rweb-sdk`, `rweb-runtime`, `rweb-flow`, `rweb-3d` | yes | No clock, thread or GPU in their cores. |
| `rweb-runtime --features web` | yes | `web::WebFetcher` over the browser's `fetch`. |
| `rweb-3d --features wgpu` | yes | WebGPU and WebGL 2 back ends; `PresentSurface` draws into a canvas (`docs/THREE_D.md`). |
| `rweb-wasm-shell` (release, `+stable`) | yes | The shell itself. |
| GPUI through `gpui-kit = "=0.10.0"`, with or without `gpui-fast` (`+stable`) | **no** | `gpui-kit` turns on its web platforms' default `multithreaded` feature, which pulls `wasm_thread` 0.3.3, and that crate needs `#![feature(stdarch_wasm_atomic_wait)]`: `error[E0554]: #![feature] may not be used on the stable release channel`. A dependent cannot turn the feature off. |
| `gpui-fast` and `gpui-fast-platform` 0.1.17 directly, without default features (`+stable`) | yes | The single-threaded web platform builds. rweb's bridge is generated for `gpui-kit`'s API, so this is not a usable path without changes to `gpui-kit`. |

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
| Element (interactive) | The content of `<main>` is replaced by the page's DOM; clicks and tasks run. |
| Document | The server's HTML, untouched (it is the same document). |
| 3D scene | The server's HTML, with a notice that the shell does not draw scenes yet. |
| Fails to load, compile or decode | The server's HTML, with a notice saying why. |
| Error page (no boot data) | The server's HTML. |

The shell's life is one state (`shell::ShellState`: idle, loading, interactive, kept, broken)
changed in one place (`Shell::apply`).

## Interactive pages in the DOM

`dom::describe` turns the element tree into a description the entry module builds with
`createElement`, `setAttribute` and `createTextNode` (never markup):

- every element is a `div` with `class` `rweb-div`, `rweb-h-flex` or `rweb-v-flex`;
  `h_flex` is a row with centered items, `v_flex` a column;
- `.id(..)` is `data-rweb-id`; `.aria_label(..)` is `aria-label`; an element with a click
  handler gets `role="button"` and `tabindex="0"`;
- the style methods the tree records become inline CSS, one unit being 4px as in GPUI: `p_1`,
  `p_2`, `p_4`, `px_2`, `py_1`, `gap_1`, `gap_2`, `gap_4`, `flex`, `flex_col`, `flex_row`,
  `flex_1`, `size_full`, `w_full`, `h_full`, `items_center`, `justify_between`,
  `justify_center`, `text_sm` (14px), `text_lg` (18px), `text_xl` (20px), `font_bold`,
  `border_1`, `rounded_md` (6px), `cursor_pointer`; `bg`, `text_color` and `border_color` only
  with a color in hex (`#rgb`, `#rrggbb`, `#rrggbbaa`) or a whole number `0xRRGGBB`; anything
  else is left out;
- an element that failed in place is a `role="alert"` element with its message;
- at most 256 levels and 50,000 nodes are built; past that, one alert says so.

One click listener and one key listener sit on `<main>`. A click inside an element with
`data-rweb-id` and `role="button"`, or Enter or Space on a focused one, runs its handler
(`TreeTab::click`) and renders again; keyboard focus stays on the element with the same id.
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

Release build, Rust 1.100 (`+stable`), no `wasm-opt`:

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
rweb-wasm-shell`): boot data parsing with hostile input, the DOM description and its bounds,
and the shell driver against a scripted server (element pages mount and take clicks, tasks run
detached, documents and scenes keep the HTML, bad boot data makes no request, a page that
breaks shows its error, navigation requests are handed on). The server's side is tested in
`examples/orders/tests/shell.rs`.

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
- Each render replaces the whole content of `<main>` (keeping focus by id); there is no
  diffing, so text selection inside the page is lost on a render.
- Tasks show their result when every task of a click has finished, not at each intermediate
  `cx.notify()`.
- Links and history inside the shell are full page loads; the symbol cache lives as long as
  the page (nothing persists it across loads yet).
- The boot data's capability mask is checked but not used: the runtime grants from the code
  stream's route header, as for any load.
