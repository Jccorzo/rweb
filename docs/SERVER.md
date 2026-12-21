# The rweb server

`crates/rweb-server` turns an app's Rust sources into what clients receive and serves it. This
document gives its rules in prose; [`PROTOCOL.md`](PROTOCOL.md) gives the bytes and headers.

## 1. Using it

An app crate has an `ssr` feature (the server build) and a build script:

```toml
[features]
default = ["ssr"]
ssr = ["dep:rweb-server", "dep:tokio"]

[dependencies]
rweb-sdk = "..."
rweb-server = { version = "...", optional = true }

[build-dependencies]
rweb-server = { version = "...", default-features = false }
```

```rust,ignore
// build.rs
fn main() {
    if let Err(e) = rweb_server::build::prepare("src/lib.rs") {
        eprintln!("{e}");
        std::process::exit(1);
    }
}
```

```rust,ignore
// src/lib.rs (server build)
#[cfg(feature = "ssr")]
pub fn bundle() -> Result<rweb_server::AppBundle, rweb_server::BuildError> {
    rweb_server::AppBundle::new(
        &rweb_server::sources!(),
        &rweb_server::BuildConfig::default(),
        rweb::manifest! { pages: [orders::order_list], server_fns: [orders::load_order] },
    )
}

// src/main.rs
let server = rweb_server::http::Server::new(bundle()?, ServerConfig::default());
server.serve(tokio::net::TcpListener::bind(addr).await?, shutdown).await?;
```

`examples/orders` is a complete app.

### Build at startup from embedded sources

`prepare` runs the whole client build in the build script, so any problem fails `cargo build`
with its file, line and column, and then embeds the source files (`include_str!`) into the
binary. At startup, `AppBundle::new` runs the same build again on the embedded text and binds it
to the binary's `manifest!`. The alternative, generating the client source and tables as Rust
code in `OUT_DIR`, was not chosen:

- there is one code path, the same in the build script, at startup and in tests (which build
  from in-memory sources, and build a changed version of an app to test schema skew);
- the symbol endpoint needs every item's text at run time anyway;
- only the binary has the registrations (loader and handler function pointers), so binding
  happens at startup whatever is generated;
- the build is deterministic, so the startup result equals what the build script checked.

The cost is the build's time at startup (milliseconds for the example) and the source files in
the binary. Server-only files (a module `#[cfg(feature = "ssr")]`'d out) are not embedded.

### Stages

A build moves through explicit stages, and a failure names the stage and every problem found:
load (follow `mod` declarations from the root), parse, project, check `manifest!`, slice, bind.
`ClientBuild` is the result of the first five, `AppBundle` of all six. Both are immutable; there
is no half-built bundle, since a failed stage returns an error and nothing else.

Binding checks the binary's registrations against the source in both directions: every page and
server function `manifest!` lists must be one the source declares, with the same route,
capabilities, loader presence and idempotency, and every page and server function clients can
see must be listed.

## 2. Projection: what clients see

The projector reads the app's modules and produces the client source. It fails closed: when it
cannot tell whether something is meant for clients, the build stops.

- **`#[server]` functions become stubs.** The signature is kept (minus `mut` on parameters);
  the body becomes one call, `::rweb::rpc::call("orders::load_order", 0x8F2A19C04411B002u64,
  true, (id,)).await`, carrying the name, the schema hash (a `u64` literal) and whether the
  function is idempotent. The body never leaves the server.
- **Only what pages and stubs reach is kept** (section 3). Helpers that only server bodies use,
  their constants, loaders, statics and server-only imports are dropped.
- **`#[cfg]` is evaluated for clients**: `feature = "ssr"` is false, `test` is false,
  `all`/`any`/`not` combine; any other predicate (`unix`, `target_os`, another feature) is an
  error, because the client is not built for the server's target. `cfg_attr` is expanded the
  same way.
- **Comments never reach clients.** The client source is printed from the syntax tree, which
  holds no `//` comments; doc comments are removed.
- **Attributes**: `derive`, `serde`, `default` and `repr` are kept on items, `serde` and
  `default` on fields and variants. Documentation and hints (`inline`, `must_use`, lint levels,
  `rustfmt::`, `clippy::` ...) are removed. Any other attribute is an error.

### What the projector refuses

Each is a diagnostic at the file, line and column, naming both sides where there are two:

| Refused | Why |
|---|---|
| A client item naming a static, a loader, an item or module `#[cfg]`'d out, a server-only crate, or `std::{env, fs, process, net, os}` | Clients would get a name they cannot resolve, or the item is server code reaching into the client. The error names the client item and what it names. |
| `include!`, `include_str!`, `include_bytes!`, `env!`, `option_env!` in client code | They read the server's files and environment at compile time. |
| Any other macro in client code that is not a standard expression macro (`format!`, `vec!`, `assert!`, `matches!`, `write!`, `panic!` ...) | The projector cannot see what an unknown macro expands to. |
| Item macros, `macro_rules!`, `extern crate`, `extern` blocks, unions, trait aliases anywhere not `#[cfg]`'d out | It cannot see what they define. Put server-only ones behind `#[cfg(feature = "ssr")]`. |
| A `#[server]` function that is not `async`, is generic, `unsafe` or has an ABI, takes `self`, a pattern, a reference or an `impl Trait` as a parameter, or does not return a concrete `Result` | Stubs need a plain call with owned arguments; the macro refuses the same signatures (one shared definition). |
| A `#[cfg]` it cannot decide (`unix`, `feature = "other"`) on anything clients might see, and a `#[cfg]` on fields, variants or expressions | Clients are not built for the server's target or features. |
| A `cfg_attr` whose server-only side changes `serde`, `repr` or a `Serialize`/`Deserialize` derive | Server and client would encode differently. |
| `#[path = ..]` on a module, a module file that does not exist | The layout must be the standard one so the build can find every file. |
| `manifest!` that misses a page or server function, lists one twice, or names something that is not one | The binary and the source must agree. |

Server-only crates are configurable with `BuildConfig`; the default list holds common database,
HTTP server, crypto and cloud crates (`sqlx`, `diesel`, `tokio`, `axum`, `reqwest`, `ring`,
`aws_sdk_*` ...). External types used in server function signatures are registered with a
fingerprint in `BuildConfig` too.

## 3. Reachability and slicing

One item graph serves both the projector (what may clients see at all) and the slicer (what does
one route need). Its rules:

- An item reaches every item a path in it resolves to: paths in types, expressions, patterns,
  struct literals, bounds, `derive` lists, `#[serde(with = "..")]`, and paths and `{name}`
  arguments in macro invocations. Paths resolve as `rustc` resolves them: `crate::`, `self::`,
  `super::`, `use` (with renames and globs of the crate's own modules), and inline modules.
- A path through an enum variant or associated item (`OrderStatus::Open`, `Order::new`)
  reaches the type.
- A server function reaches only its signature's types.
- An `impl` block is reached when every item of the crate its self type names is reached; when
  its self type names nothing of the crate (a blanket impl), when an item of the crate in its
  header is reached. An `impl` whose header names anything server-only is server code.
- Method calls reach nothing by themselves: the value's type was already reached through a path
  or signature, and following bare method names would pull in methods of unrelated types.
- A one-segment name of a local binding (parameter, `let`, pattern, generic) is soft: it reaches
  a same-named item of the module when there is one (so constants in patterns work) but never
  counts as naming a server-only item.
- The rules are conservative: when in doubt an item is kept, never dropped. Keeping too much
  costs bytes; dropping too little is caught by the leak check; dropping too much would break a
  page, which the end-to-end tests compile on the VM to rule out.

A route's slice is the closure of its page; a server function's slice is the closure of its stub
(what a client rebuilds after a `409`). The slice is taken a whole top-level item at a time:
reaching a function in an inline module brings the whole module item. Each module lists its
items in source order, and a `use` item keeps only the bindings the slice needs. Every item is
printed in one normalized form (`prettyplease`) and named by the BLAKE3 hash of that text;
manifests are deterministic (modules by name, items in source order).

The symbol endpoint serves exactly the items of the client source and of the slices. Nothing
server-only has a hash the server knows.

## 4. Schema hashes

The build step computes each server function's schema hash once, from the projected client
source (so it covers exactly the types clients encode), with
`rweb_protocol::schema::schema_hash`. The same value is written into the client stub (as a
`u64` literal) and kept in the server's table. A request whose `X-Rweb-Schema` differs gets
`409` and the code-only stream for that function's stub, before the body is read. The client
retries automatically only when the response says `X-Rweb-Idempotent: true`.

## 5. Serving

`Server` holds one immutable `AppBundle` and a `ServerConfig` (RPC body limit, argument decode
limits, public origin, zstd level, the wasm shell's files, the guest module, the answer to
fetches ahead, the bound on a guest module in a page's stream). Its only other state is the
guest module and the shell's files compressed once at startup, a record, per route, of how the last first frame
went, two counters of fetches ahead and a counter of streams that carried the guest module
(below). `Server::router` is an axum router
with one handler; `Server::serve` serves HTTP/1.1 and HTTP/2 (cleartext with prior knowledge,
or behind a TLS terminator) and shuts down gracefully, finishing open responses.

- **Negotiation**: one URL per page, `Representation::negotiate` on `Accept`, `Vary` on every
  page response.
- **Frame streams**: the loader starts first, then the route header and the code (zstd, with the
  exact uncompressed length declared) are written while it runs; the props follow when it
  finishes, or a `SERVER_ERROR` frame if it fails or panics. A client that goes away aborts the
  loader. With `X-Rweb-Cache`, items the digest claims are listed but not bundled.
- **One render per page**: `#[page]` gives every page one load function, `PageMeta::load`,
  that runs the loader and, when asked (`Wants::PropsAndRender`), calls the page natively with
  the result: a document page's `Document`, a 3D page's `Scene3dDesc` (with a description of its
  props for HTML), any other page a structural description of its props (`Rendered`). A route
  value that does not parse and a panic are typed errors (`RenderError`), never a crash. HTML,
  Markdown, page-data streams and frame-only answers all take the page's value from this one
  call, so no reader is told something the others are not.
- **HTML and Markdown** come from the document that render gives for the same loader result as
  the frame stream's props. HTML is semantic HTML5 with OpenGraph tags; every
  value is escaped for its position by one module (`render::escape`, whose HTML escapes are the
  view format's, `rweb_view::html`), tested with hostile strings in each position. An
  interactive page's HTML has its first frame in `<main>` (rendered as a frame stream's is,
  below), written by `rweb_view::html::tree`: the elements, classes, inline styles and
  `data-rweb-node` ids the wasm shell builds from the same frame, through the same definition. A
  page whose first render fails, or whose frame does not read back, is the document HTML.
- **The wasm shell** (optional): `ServerConfig::with_shell(ShellAssets::from_dir(dir)?)` reads
  the files the shell build writes (`boot.js`, with the worker's source in it, the glue and the
  module; see `docs/WEB.md`) once, at startup, or `ShellAssets::from_files` takes them from
  memory. They are served immutable under `/_rweb/shell/<hash>/` (`docs/PROTOCOL.md` section
  3.3); `Server::new` compresses each once (zstd, at the guest module's level) and keeps the
  form where it is smaller, sent to a client that takes `zstd` through the one function that
  serves the guest module too (`immutable`). Only a page
  the shell can run loads it: an interactive page whose first frame rendered, whose route the
  guest module serves, and whose guest input encodes. Its head preloads the guest module and
  the shell's files and loads `boot.js`; its body ends with the boot data, which names the
  guest (the module's hash and size, its contract and vocabulary levels, the page's guest
  input) and carries the first frame as the view format's snapshot (`docs/PROTOCOL.md` section
  3.2). Every other page (documents, scenes, errors), and
  every page of a server without a shell, carries no script at all. The example server takes
  the directory from `RWEB_SHELL_DIR`.
- **The guest module** (required for an app with interactive pages):
  `ServerConfig::with_guest(GuestModule::from_path(path, &bundle)?)` (or
  `GuestModule::from_bytes`) reads an app's guest module once, at startup, from
  its self-description (`docs/GUEST.md`, section 10), and refuses one it cannot offer: no
  self-description, another contract level, a route the app does not have or that renders a
  document, more than 16 MiB. The frame stream of each page the module lists starts with a
  `GUEST_MODULE` frame (the module's hash, size, contract and vocabulary levels) and carries a
  `GUEST_INPUT` frame right before the props, with the page's input (its props and the schema
  hash of each server function its code can reach), and the module is served immutable at
  `/_rweb/guest/<hash>` (`docs/PROTOCOL.md`, sections 3.4 and 4.7), zstd-compressed to a client
  whose `Accept-Encoding` takes `zstd` (the form compressed once at startup, below). The server
  never runs the module and links no WebAssembly engine; so it does **not** refuse a module that
  uses WebAssembly features outside the contract's set (`docs/GUEST.md`, section 1), which it
  would need a validator for: that is the build tool's to keep, and the rweb browser's engine
  refuses such a module, while an ordinary browser may run it. An interactive page runs only as
  a guest, so `Server::new` returns `StartError::UnservedPages` when the app has an interactive
  page that no module given serves (none given, or one whose routes leave it out): the error
  names those routes and the command that builds a module (`GUEST_BUILD_COMMAND`), and there is
  no switch to serve them interpreted. An app with no interactive page needs no module.
- **The guest module in the page's stream**: at startup the server compresses the module once
  (zstd level 19, `GUEST_MODULE_ZSTD_LEVEL`) and holds both forms. A full load from a client
  that lists the origin's guest modules it holds (`X-Rweb-Guests`) and not this one gets an
  announcement saying the bytes follow, and the compressed bytes as the stream's last frame
  (`GUEST_BYTES_ZSTD`), after the props, as a chunk of their own: the first frame, the input
  and the props go out exactly when they would without them. Only a module whose compressed
  bytes are at most `ServerConfig::module_in_stream_limit` goes this way
  (`with_module_in_stream_limit`; default `DEFAULT_MODULE_IN_STREAM_LIMIT`, 256 KiB): on a
  first visit the module crosses the network either way, so the bytes cost nothing a client
  would not fetch and save it a round trip; what they can cost is a client that held the
  module and could not say so (its list is bounded), for which 256 KiB is about one round trip
  of a slow link. A larger module, `0`, a client without the header and one that listed the
  module get the announcement only, and the stream they always got. Code-only, frame-only
  (so fetches ahead) and page-data streams never carry it, nor does a stream whose loader
  failed. `stream_shape`, the one function that decides a stream's shape, decides this too.
  `Server::modules_in_stream()` counts the streams that carried the bytes, and
  `Server::module_in_stream_size()` says their compressed size. The header is read leniently
  (`docs/PROTOCOL.md` section 2): too long is as if absent, tokens that are not hash prefixes
  and any past the 16th are ignored, a repeated or non-text header is a `400`. The example server offers
  `target/wasm32-unknown-unknown/guest/rweb_example_orders_guest.wasm` when the build tool
  wrote it, or the file `RWEB_GUEST_MODULE` names, and refuses to start without one (it has an
  interactive page) or with one it cannot offer, saying why.
- **First frames**: for each page the guest module lists, the server renders the page's first
  frame itself once the loader produced the props, and sends it (`FIRST_FRAME_ZSTD`) after the
  code and before the `GUEST_INPUT` frame (`docs/PROTOCOL.md`, section 4.8). `#[page]` gives
  every interactive page a render function for this (`PageMeta::first_frame`), the same adapter
  the guest build uses, so the server calls the page natively, through `NativeView`, with the
  route values as the client's page gets them and the props. Only the first render counts: no
  task runs and no capability is granted (`rweb::guest::first_frame`). A render that fails or
  panics sends no frame and the load goes on; the error is logged once per route. Each frame's
  size, raw and compressed, is logged at debug level against a 14 KiB first-flight budget
  (`first_frame::FIRST_FLIGHT_BUDGET`) and kept for `Server::first_frame(route)`: reported,
  never enforced.
- **Page data**: a full load that says `X-Rweb-Data: document, scene` (either or both) of a
  document or 3D page of a listed kind gets a `PAGE_DATA` stream: nothing until the loader and
  the render finish, then the route header (no module) and the page's value, postcard and zstd
  (`DOCUMENT_ZSTD` or `SCENE_ZSTD`, `docs/PROTOCOL.md` section 4.9). A loader failure sends its
  `SERVER_ERROR` alone; a render failure falls back to the stream any other client gets, byte
  for byte (the code, then the props), and is logged once per route. One function decides a
  stream's shape (`stream_shape`): every other request gets exactly the stream it got before
  the header existed. Each data frame's size, raw and compressed, is kept with the first
  frames' (`Server::first_frame(route)`, `FrameSize::kind`), against the same budget, never
  enforced. A long document is not split.
- **Frame-only requests**: `X-Rweb-Mode: frame` answers with the route header (no item
  bundled) and the page's frame, nothing else, under the `FRAME_ONLY` flag, so the server can
  tell it from a load. It runs the loader and the render and nothing else. It works with or
  without a guest module: an interactive page answers with its first frame, a document page
  with its document, a 3D page with its scene; a page whose render fails with the route header
  alone.
- **Fetches ahead**: a frame-only request marked `X-Rweb-Purpose: ahead` is a browser fetching
  the page before the user follows a link to it (`docs/PROTOCOL.md` section 4.8). By default it
  is answered like any frame-only request. An app whose loaders cost something per call can
  decline them all with `ServerConfig::with_fetch_ahead(FetchAhead::Decline)`: such a request
  gets `503` (plain text, `Cache-Control: no-store`) before its loader runs, and the browser
  drops it quietly. `Server::fetch_ahead()` counts the requests served and declined. The marker
  on any other request, or with another value, is a `400`.
- **Connections**: `Server::serve` (and the example server, which calls `axum::serve`) keeps
  HTTP/1.1 connections open between requests and serves HTTP/2 with prior knowledge, so a
  browser that keeps its connections pays one handshake per origin. It sets no idle timeout and
  no bound on open connections of its own: an idle connection stays open until the client
  closes it (the browser does after its own idle timeout). A deployment that needs those
  bounds puts them in front, in the proxy or load balancer.
- **Errors** never show internals: a loader's `4xx` shows its message, everything else is a
  generic message, and the detail goes to `tracing`.

HTTP/3 is not included: it needs QUIC and TLS stacks (`quinn`, `h3`, `rustls`) that are large
for what it would add before there is a client to use it. A server can be put behind a proxy
that speaks HTTP/3.

## 6. The end-to-end gate

`crates/rweb-server/tests/e2e_fullstack_negotiation.rs` runs the example app's real server
(with its guest module) on a loopback port with the real client runtime as the browser makes it
(`NativeFetcher`; document pages drawn from their data, the interactive page run only as its
guest module on the Wasmtime engine) as its client, for `/orders/42`: the page's data answer is
its route header and its document, the full stream still has its route header and code on the
wire before the props, and a runtime tab's first rendered tree is the order's page, from one
request and holding no code; the Markdown is a document with the order; the HTML is semantic,
varies on `Accept` and loads the wasm shell only when the server has one; no source text a
client receives (page streams, symbol answers, `409` updates, the guest module's bytes) holds a
server-only token (the store, server crates, secrets, lines of server function bodies); and a
server updated under a running guest page answers its next call with `409` and code only, the
guest's call ends `stale` and is never sent again, and the page stays as it was for the browser
to load again. It prints the time to the
first rendered tree and asserts none. The example's crate is a dev-dependency of this one, so
`cargo test -p rweb-server` runs it.
