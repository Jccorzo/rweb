# The rweb server

`crates/rweb-server` serves an app: every page in three representations, the app's guest
modules, and its server functions. This document gives its rules in prose;
[`PROTOCOL.md`](PROTOCOL.md) gives the bytes and headers, and [`GUEST.md`](GUEST.md) the guest
contract.

## 1. Using it

An app is one library crate compiled two ways, told apart by its own `ssr` feature: the server
build (with `ssr`) runs loaders and server functions; a client build (without it) is what the
guest module is compiled from.

```toml
# the app's Cargo.toml
[features]
default = ["ssr"]
ssr = ["dep:rweb-server", "dep:tokio"]

[dependencies]
rweb-sdk = "..."
rweb-server = { version = "...", optional = true }
tokio = { version = "...", optional = true }
```

The server build lists what it serves in a manifest and checks it once:

```rust,ignore
// src/lib.rs
#[cfg(feature = "ssr")]
pub fn manifest() -> rweb::meta::AppManifest {
    rweb::manifest! {
        pages: [orders::order_list, orders::order_detail, orders::order_actions],
        server_fns: [orders::load_order, orders::cancel_order],
    }
}

#[cfg(feature = "ssr")]
pub fn bundle() -> Result<rweb_server::AppBundle, rweb_server::BuildError> {
    rweb_server::AppBundle::new(manifest())
}
```

The app's interactive pages run in the browser as a guest module. Their declaration sits in a
small crate of its own that depends on the app without `ssr` (`docs/GUEST.md`, section 8):

```toml
# the guest crate's Cargo.toml
[target.'cfg(target_arch = "wasm32")'.dependencies]
rweb-sdk = "..."
my-app = { path = "../my-app", default-features = false }
```

```rust,ignore
// the guest crate's src/lib.rs
#[cfg(target_arch = "wasm32")]
rweb::guest_pages!(my_app::orders::order_actions);
```

`cargo run -p rweb-guest-build -- <the guest crate>` builds the module and prints its hash, the
identity of the app build it belongs to (section 2), its size and its path. The server is given
the bundle and the module at startup:

```rust,ignore
// src/main.rs
let bundle = my_app::bundle()?;
let module = rweb_server::guest::GuestModule::from_path(path, &bundle)?;
let config = rweb_server::http::ServerConfig::default().with_guest(module);
let server = rweb_server::http::Server::new(bundle, config)?;
server.serve(tokio::net::TcpListener::bind(addr).await?, shutdown).await?;
```

An app with many interactive pages can split them over several guest crates and give the server
the module of each (`with_guest` for each, or `with_guests`): section 5, "Several guest modules".

`examples/orders` is a complete app, and `examples/orders-guest` and
`examples/orders-fulfillment-guest` are its guest crates:

```text
cargo run -p rweb-guest-build -- rweb-example-orders-guest
cargo run -p rweb-guest-build -- rweb-example-orders-fulfillment-guest
cargo run -p rweb-example-orders
```

The example server listens on `127.0.0.1:3000` (or `RWEB_ADDR`). It offers the modules the build
tool wrote into its target directory
(`wasm32-unknown-unknown/guest/rweb_example_orders_guest.wasm` and
`rweb_example_orders_fulfillment_guest.wasm`), or the files `RWEB_GUEST_MODULE` lists, separated as
in `PATH` (empty: none), and loads the wasm shell from `RWEB_SHELL_DIR` when it is set
([`WEB.md`](WEB.md)). Its interactive pages run as guests, so without the module of each it does not
start: it says which pages have none, and names the command that builds each module it needs (the
server library knows no crate's name, so the library's own message is general, and the example adds
its own from the routes in the error). With `RWEB_SERVER_DRIVEN=1` its six interactive pages (an
order's actions, its delivery form, the page about it, its items and its shipping, and the archive)
run on the server instead (section 5): clients are sent no module, and the server needs none. The
page of an order's parcel always runs on the server; the parcels somebody looks at move on every 4
seconds, or every `RWEB_PARCELS_MS` milliseconds (0: only when the page's button is pressed). It
serves `Server::router` with the 3D showroom's model files added (`rweb_example_orders::router`).

## 2. What the server is built from

The server reads no source. It is built from three things, each checked once, at startup:

- **The manifest** (`rweb::manifest!`, an `AppManifest`): the pages and server functions the
  binary serves. Each path in it names a function with `#[page]` or `#[server]`; the macro
  refers to the metadata constant the attribute generated next to the function, so a path to
  anything else is a compile error.
- **The native pages and server functions** the manifest's entries point at, compiled into the
  binary. `#[page]` checks the route and the page's signature at compile time (the same route
  parser the server uses), and `#[server]` checks the function's signature
  (`rweb_protocol::server::check_signature`: a free `async fn` with owned, concrete arguments
  bound to plain names and a concrete return type). In the server build each one gets a
  metadata constant: a page's `PageMeta` (route, capabilities, whether it has a loader, whether
  its output is a document or a scene, its load function, its first-frame render, the identity
  of the app build, its file and line), a server function's `ServerFnMeta` (its handler,
  whether it is idempotent, its file and line).
- **The guest module**, or modules, when the app has interactive pages (section 5).

`AppBundle::new(manifest)` checks the manifest (`AppManifest::validate`: every route parses, no
route twice, every server function name is valid, no name twice) and every route, and orders
the routes most specific first. A problem is a `BuildError` holding every `Diagnostic` found,
each naming the page or function and, where known, its `Location` (the file and line the binary
recorded with `file!()` and `line!()`). There is no half-built bundle: `AppBundle::new` returns
the bundle or the error. The bundle is immutable; `AppBundle::server_fns` lists the server
functions' names, and `AppBundle::with_page` replaces one page's registration (for tests that
hold a loader back).

`GuestModule::from_path(path, &bundle)` (or `GuestModule::from_bytes`) reads the module's bytes,
hashes them (BLAKE3) and reads its self-description (its `rweb.guest` custom section,
`docs/GUEST.md` section 10), without compiling or running anything. It refuses, with a
`GuestModuleError` that says why, a module that cannot be read, is empty or is larger than
`MAX_GUEST_MODULE_BYTES` (16 MiB); that is not a WebAssembly module or has no self-description
or a malformed one; that speaks another contract level than the server's or does not say which
vocabulary level it needs; or that names no route, names one twice, names a route the app does
not have, or names a document or scene page.

`Server::new(bundle, config)` returns `StartError::UnservedPages` when an interactive page of
the app has no module serving it (none given, or none whose routes name it): such a page
runs only as a guest. The error names those routes and the command that builds a module
(`GUEST_BUILD_COMMAND`). An app with no interactive page needs no module, nor does one whose
interactive pages are all driven by the server (section 5, "Server-driven pages").

It returns `StartError::DuplicatePages` when more than one of the modules given serve a page, or
one was given twice: a page runs from one module, and which it is must not depend on the order
they were given in. The error names each such route with the hashes of the modules that serve it,
and the same command.

It returns `StartError::OtherSource` when a module was built from other source than the
server's app. Like the checks above it looks only at the pages that run as guests: the module
of a page the server drives is never sent, so it stops nothing. `#[page]` records, in both builds of the crate it is used in, the crate's **build
identity** (`rweb::meta::BuildIdentity`): a BLAKE3 hash, computed when the crate is compiled,
of its `Cargo.toml` and every file under its `src/` folder whose name does not start with `.`
(each by its path relative to the crate's folder, `/` between folders, and its bytes, with
`\r\n` read as `\n` in a UTF-8 file; in the order of their paths). The server build and the
guest build compile the same files, so they get the same value; the value does not depend on
the build's features, target, profile or folder. `rweb::guest_pages!` writes it into the
module's self-description, and the server compares it with the identity each interactive page
the module serves carries (`PageMeta::build`). A module that carries none, or another, stops
the server with an error naming the pages, both identities' first bytes and the command that
builds the module:

```text
the guest module of the pages `/orders/{id}/actions` was built from other source than this
server: it belongs to build 1a2b3c4d5e6f7a8b, and the pages to build 9c8d7e6f5a4b3c2d; build it
again from the server's source (`cargo run -p rweb-guest-build -- <the app's guest crate>`)
and give it to the server
```

A page whose `PageMeta` has no identity (one described by hand, or a crate compiled without
cargo) accepts any module, as does every page of a server not built with the SDK's macros.
A page whose guest is written in another language is registered that way: the identity covers
the Rust crate's source, not the guest's, so a module built from other files cannot honestly
carry it. The app copies the declared page into its manifest with the field cleared
(`AppManifest::page(PageMeta { build: None, ..page })`; `examples/zig-guest/src/lib.rs`), and
its own build must then keep the module current.
Nothing else turns the check off. Building the module and then the server from one checkout always
agrees: the error is only reached with a module from other source.

What the identity does not cover: the app crate's dependencies (other crates of the workspace
included, so a page whose server functions or types live in another crate is not checked
against them), files outside `src/` (one `include!`d from elsewhere, a build script and what it
generates), and the compiler and its options. The compiler is made to track every file the
identity covers, so a change to one compiles the crate again in each build; a file *added*
under `src/` that no source file names does not, so a build made before it was added keeps its
older identity until the crate is compiled again. If the server refuses a module for that
reason, touch any of the app crate's source files and build both the module and the server
again. An app that wants every added or removed file to compile it again can say so in a build
script of its own (`build.rs` beside its `Cargo.toml`), which cargo then runs, and compiles the
crate after, whenever anything under `src/` changes:

```rust,ignore
fn main() {
    println!("cargo:rerun-if-changed=src");
}
```

That is everything checked at startup, for each module. The server knows a module by its bytes,
its hash, the routes it lists and the build identity it carries.

## 3. What keeps server-only code away from clients

No page source reaches a client: a client gets a guest module, data, HTML or Markdown. What
keeps server-only code out of the guest module is how the module is compiled.

- **Two builds of one crate.** In the server build `#[server]` keeps the function as written and
  adds its handler; in a client build the function's body is replaced by a call through the
  SDK's RPC transport, carrying the function's module path, its name, whether it is idempotent
  and its arguments. The body exists only in the server build. `#[page]` keeps the page
  function in both builds; its load function and its metadata, which name the loader, exist
  only in the server build. Server-only modules and items sit behind `#[cfg(feature = "ssr")]`
  (the example's store module `db`, its model files, its list loader).
- **A separate guest crate.** The module is compiled from a crate that depends on the app with
  `default-features = false`. `rweb-guest-build` runs `cargo rustc -p <crate> --lib --target
  wasm32-unknown-unknown --profile guest --no-default-features --crate-type cdylib`. The
  workspace's `guest` profile (`[profile.guest]` in its `Cargo.toml`) optimizes for size with
  link-time optimization, one codegen unit, `panic = "abort"` and `strip = true`.
- **Dead code is not code that is compiled out.** An item that both builds have and only server
  function bodies use (the example's receipt key and `receipt_signature`) is in the client
  build's source, and the optimizer drops it from the module because nothing the pages reach
  uses it. Anything an interactive page's code reaches is in the module.
- **Document and scene pages never leave the server as code.** They are called natively, in the
  server build, and only their value is sent (section 5).
- **The server never sees the guest crate.** It reads the module's bytes and self-description
  only, and links no WebAssembly engine.

Tests check the result; they are scans for listed text, not a proof:

- `tools/rweb-guest-build/tests/server_only.rs` finds every workspace member that declares guest
  pages (`rweb::guest_pages!`), fails unless each one is listed with its server-only text, builds
  each module with the build tool and checks that no listed text is in its bytes. A second test
  checks that every listed text is in the source, so the scan cannot pass by looking for text
  that does not exist.
- `crates/rweb-server/tests/e2e_fullstack_negotiation.rs`, `no_server_only_token_reaches_a_client`,
  checks the frame streams of every page of the example (compressed as a client asks for them, and
  plain, in either form its data has), the `409` answers of its three server functions and the
  modules' bytes at their addresses against the example's server-only tokens
  (the store's module and tables, the server crates, the secrets and their names, the
  server-only helpers, and the distinctive lines of the three server function bodies), after
  checking that each token is in the example's server code.
- `examples/orders/tests/e2e.rs`, `canary_over_real_responses`, checks the HTML, Markdown and
  frame answers of the example's pages (error pages included), their headers, the guest modules
  and the `409` answers against the example's secrets.

## 4. Schema hashes

A guest calls a server function with the function's schema hash, which the server gave it in
the page's input. `rweb_server::build::schema_hash(name, module)` is the one definition: the
first 8 bytes, as a little-endian `u64`, of a BLAKE3 key derivation (context
`rweb schema hash v2`) over the name's length (`u64`, little-endian), the name, and the BLAKE3
hash of the guest module that runs the calling page (32 zero bytes on a server without one).
Every page's input carries the hash of each of the app's server functions
(`docs/PROTOCOL.md`, section 8). `Server::page_schema(route, name)` gives the one a page has,
and `Server::schema(name)` the one of the server's module (when there are several, of the first
given that runs a page).

So a new module changes every hash its pages call with: a page loaded before it was deployed
calls with an old hash, gets `409`, and is loaded again once. A server restarted with the same
module keeps its hashes. A module built from changed types is a different module, and a server
binary whose app source changed does not start with the old module (section 2), so a running
server's module is always the one its functions were built with.

**With several modules** a function has one hash for each that runs a page, and a call with any of
them is answered. A page whose own module did not change is therefore left as it is by a deployment that
changed another: its calls still match, and nobody's page is loaded again for code that is not
in it. That is as safe as with one module. A module's build identity covers the crate its pages
are declared in, so a change to that crate's source makes other bytes, and other hashes, of
every module with pages of it; what one module can miss (a change outside that crate) is what a
single one can ([`SECURITY.md`](SECURITY.md)). It also says who gains: modules whose pages are
declared in one crate change together, and modules whose pages have crates of their own change
one at a time.

A module given to the server that runs no page, because the server drives all of its pages
(section 5), has no current hash. Its build was not compared with the app's (section 2), so a page
of it that was loaded before, and calls with its hash, gets `409` like any other of an older
build, and is loaded again as the server has it now. The module's bytes stay at their address.
When no module runs a page, the hashes are those of a server without one.

A call whose `X-Rweb-Schema` is not a current hash gets `409` before its body is read, with a
short plain-text body (`the server function changed; load the page again`), a current hash in
`X-Rweb-Schema` (`Server::schema`) and `X-Rweb-Idempotent`. It carries no code. The client loads
the page again (`docs/PROTOCOL.md`, section 7).

## 5. Serving

`Server` holds one immutable `AppBundle` and a `ServerConfig`: the server function body limit
(`rpc_body_limit`, 1 MiB by default), the argument decode limits (`DecodeLimits::DEFAULT`), the
public origin, the zstd level of frames compressed per request (`zstd_level`, 3 by default), the
wasm shell's files, the guest modules, the answer to fetches ahead and the bound on the module in
a page's stream, and where pages run with the bounds of those that run here. Its other state is
the table of pages it drives (below), what it computes once at startup (the modules and the
shell's files compressed) and what requests record: per route, how the last first frame or page
data went; two counters of fetches ahead; a counter of streams that carried the module.
`Server::router` is an axum router with one handler; `Server::serve` serves HTTP/1.1 and HTTP/2
(cleartext with prior knowledge, or behind a TLS terminator) and shuts down gracefully,
finishing open responses.

The handler classifies the path: `/_rweb/rpc/<name>` is a server function, `/_rweb/shell/...` a
file of the wasm shell, `/_rweb/guest/<hash>` a guest module, `/_rweb/page` the events of the
pages it drives, any other path under `/_rweb/`
(and `/_rweb` itself) `404`, and anything else a page.

### Pages

One URL per page; `Representation::negotiate` picks HTML, Markdown or a frame stream from
`Accept`, and every page response carries `Vary: Accept, X-Rweb-Mode, X-Rweb-Purpose,
X-Rweb-Guests` (`VARY_PAGE`). The checks before the loader (method, route, percent-decoding of
the route values, the protocol headers) and their answers are `docs/PROTOCOL.md` section 3.1.

**One load per request.** `#[page]` gives every page one load function, `PageMeta::load`, that
runs the loader and, when asked (`Wants::PropsAndRender`), calls the page natively with the
result: a document page's `Document`, a 3D page's `Scene3dDesc` with a description of its props
for HTML and Markdown, any other page a description of its props (`Rendered`). A route value
that does not parse and a panic are typed errors (`RenderError`), never a crash. HTML,
Markdown, page-data streams and frame-only answers take the page's value from this one call, so
no reader is told something the others are not.

### Frame streams

`stream_shape` is the one function that decides which stream a frame request gets:

| Request | Page | Stream |
|---|---|---|
| `X-Rweb-Mode: frame` | any | frame-only: the route header and the page's frame |
| full (`full`, or no header) | document or 3D | page data: the route header and the page's value, or a document's content in parts |
| full | interactive, driven by the server | the route header, the first frame and the page's token |
| full | interactive, run as a guest | the full stream: the module, the route header, the first frame, the input, and the module's bytes when the client lacks them |

`X-Rweb-Mode: code`, or any other value, is a `400`. `HEAD` gets the status and headers of a
`GET` and runs no loader. A client that goes away aborts the loader. Every stream is protocol
major 2.

**The full stream** of an interactive page that runs as a guest (`docs/PROTOCOL.md`, sections 4.3 and 4.7). The loader
starts first; while it runs, the stream header, the `GUEST_MODULE` frame (the module's hash,
size, contract and vocabulary levels) and the `ROUTE_HEADER` (`{target, capabilities}`: the
route pattern and the page's capability mask) are sent. When the loader finishes come the
page's `FIRST_FRAME_ZSTD` (when it renders) and the `GUEST_INPUT` frame: a postcard
`PageInput { props, schemas }`, the loader's props and the schema hash of each server function.
A loader that fails or panics sends its `SERVER_ERROR` after the route header and nothing else.
If the input cannot be sent, the stream ends with a `SERVER_ERROR` (`500`) in its place, and
the module's bytes are not sent. `Server::new` makes sure every such page has exactly one module
serving it, so every such stream announces one, its page's.

**The module in the stream.** At startup the server compresses each module once (zstd level 19,
`GUEST_MODULE_ZSTD_LEVEL`) and holds both forms. A full load from a client that lists the
origin's modules it holds (`X-Rweb-Guests`) and not this one gets an announcement saying the
bytes follow, and the compressed bytes as the stream's last frame (`GUEST_BYTES_ZSTD`), after
the input, as a chunk of their own: the first frame and the input go out exactly when they would
without them. Only a module whose compressed bytes are at most
`ServerConfig::module_in_stream_limit` goes this way (`with_module_in_stream_limit`; default
`DEFAULT_MODULE_IN_STREAM_LIMIT`, 256 KiB; `0` never). On a first visit the module crosses the
network either way, so the bytes in the stream cost a client nothing it would not fetch and save
it a round trip; what they can cost is a client that held the module and could not say so (its
list is bounded), and the bound keeps that to about one round trip of a slow link. A larger
module, a client without the header and one that listed the module get the announcement only.
Frame-only and page-data streams never carry the bytes, nor does a stream that failed.
`Server::modules_in_stream()` counts the streams that carried them, and
`Server::module_in_stream_size()` gives the compressed size of the largest module, whether or not
the bound lets it go this way. The header is read leniently
(`docs/PROTOCOL.md`, section 2): a value over 1,024 bytes is as if absent, tokens that are not
hash prefixes and any past the 16th are ignored; a repeated or non-text header is a `400`.

**First frames** (`docs/PROTOCOL.md`, section 4.8). Once the loader has produced the props, the
server renders an interactive page's first frame itself, through the render function `#[page]`
gives every interactive page with a Rust body (`PageMeta::first_frame`), the same adapter the
guest build uses:
the page is called natively, through `NativeView`, with the route values as the client's page
gets them (not percent-decoded) and the props. Only the first render counts: no task runs, no
capability is granted and the page sees no origin (`rweb::guest::first_frame_for_level`). A client
that says in `Accept` that it reads level 7 of the view vocabulary or later gets the rows of the
page's lists as uses of templates (`docs/VIEW.md`, section 20); any other, and the page's HTML, gets
them node by node. A render that
fails or panics sends no frame and the load goes on; the failure is logged once per route. A
page declared without a body (`#[page("/counter")] pub fn counter(_store: OriginKvStore) {}`)
names a route and its capabilities for a guest written in another language
(`examples/zig-guest`): it has no first frame, and is offered, streamed and given the shell like
any interactive page. Each
frame's size, raw and compressed, is logged at debug level against a 14 KiB first-flight budget
(`first_frame::FIRST_FLIGHT_BUDGET`) and kept for `Server::first_frame(route)`: reported, never
enforced.

**Plain frames** (`docs/PROTOCOL.md`, section 4.11). A request whose `Accept` asks for them
(`application/x-rweb-frame;frames=plain`: the wasm shell's, for a page the server drives, which
also names the level it reads) gets
the first frame or the page's data in the kinds that are not compressed, and never a module's
bytes. When its `Accept-Encoding` takes `zstd`, the response has that content coding: each part
of the stream (the start, then what follows the loader) is one or more whole zstd frames at
`zstd_level`, of at most 4 MiB of the stream each, so that a part can be read as soon as it is
in, nothing of the stream is kept to code the next, and no reader needs a window over what a
browser takes. The response's `Vary` then names `Accept-Encoding` too. Every other request gets
the stream above, which is never coded. `Carried` in `http.rs` is the one place that decides
which of the two a request gets.

**Page data** (`docs/PROTOCOL.md`, section 4.9). A full load of a document or 3D page gets a
stream with the `PAGE_DATA` flag: nothing until the loader and the render finish, then the route
header and the page's value, postcard and zstd (`DOCUMENT_ZSTD` or `SCENE_ZSTD`). A loader
failure gives a stream of its `SERVER_ERROR` alone, with the loader's status and message; a
render failure gives a stream of a `SERVER_ERROR` `500` alone, with a generic message, and is
logged once per route. Each data frame's size is kept with the first frames'
(`Server::first_frame(route)`, `FrameSize::kind`), against the same budget, never enforced. A
document sent as its value is not split.

**Content** (`docs/PROTOCOL.md`, section 4.12). A client that says in `Accept` that it reads level 6
of the view vocabulary gets a document page as a view tree instead: `CONTENT_ZSTD` frames and a
`CONTENT_END`. The page returns the same `Document`; `rweb::doc::content` turns it into the tree, once
per request, and checks it against the limits a reader has, before the first byte goes out. The first
frame holds the blocks that fit in `content::FIRST_PART_BYTES`, compressed: the first-flight budget
less room for the headers. Those bytes are handed to the connection and written before the next frame
is compressed; the second holds about `content::PART_BYTES` of view bytes and each one after it twice
as many as the one before, up to `content::MAX_PART_BYTES`. Each is made when the connection takes it,
so a client that goes away costs no more than what it read. Every cut is between two blocks. A document past the limits of a content tree (`rweb_view::Limits::CONTENT`, such
as one with more than 256 pictures) goes as its value to every client. The size on record is the first
frame's.

**Scenes** (`docs/PROTOCOL.md`, section 4.9). A client that says in `Accept` that it reads version 1 of
the written form of a scene (`docs/SCENE.md`) gets a 3D page's scene in that form: one
`SCENE_DESC_ZSTD` frame in the place of the `SCENE_ZSTD`, in a full stream and in a frame-only one. The
page returns the same `Scene3dDesc`; `rweb::scene::wire` writes it, once per request, and reads it
back under the limits a client has before any of it goes out. A scene that has no such form goes as
its value to every client: more than 1,024 models or 64 lights, a number that is not finite or out of
its range, a camera at the point it looks at, a model that is not on the page's origin. The log says
which part of the scene is why: a warning the first time for a route, and at debug level after that.
The page did not fail, and the 3D view shows what it can of such a scene, as it always did.
A server in TypeScript sends an older client the page in words in the place of the `SCENE_ZSTD`
([its README](../sdk/typescript/README.md)); this one never does.

**Frame-only streams.** `X-Rweb-Mode: frame` answers with the route header and the page's frame,
nothing else, under the `FRAME_ONLY` flag, so the server can tell it from a load. It runs the
loader and the render and nothing else. An interactive page answers with its first frame, a
document page with its document (or the first part of its content, for a client that reads it) and a
3D page with its scene (in the form the client reads); a page whose render fails with the
route header alone; a loader that fails with its `SERVER_ERROR` after the route header.

**Fetches ahead.** A frame-only request marked `X-Rweb-Purpose: ahead` is a browser fetching the
page before the user follows a link to it (`docs/PROTOCOL.md`, section 4.8). By default it is
answered like any frame-only request. An app whose loaders cost something per call can decline
them all with `ServerConfig::with_fetch_ahead(FetchAhead::Decline)`: such a request gets `503`
(plain text, `Cache-Control: no-store`) before its loader runs, and the browser drops it
quietly. `Server::fetch_ahead()` counts the requests served and declined. The marker on any
other request, or with another value, is a `400`.

### Server-driven pages

An interactive page may keep its logic on the server (`docs/PROTOCOL.md`, section 11;
[`SERVER_DRIVEN.md`](SERVER_DRIVEN.md) is for a server in another language). The
page's source is the same either way; what changes is where it runs. The page says so, or the
server's configuration does, which wins:

```rust
#[page("/orders/{id}/actions", runs = server)]
pub fn order_actions(id: u64, window: &mut Window, cx: &mut App) -> Div { /* ... */ }

let config = ServerConfig::default().with_page_runs("/orders/{id}/actions", Runs::Server);
```

`runs = guest` is the default. `Server::runs(route)` says where a page runs. `with_page_runs`
for a route the app does not have, or for a page with no Rust logic to run (a document or scene
page, or a page declared without a body for a guest written in another language), changes
nothing; `runs = server` on such a page does not compile.

A full load of such a page runs its loader, then starts an instance of the page: the SDK's
guest side (`rweb::guest::GuestRuntime`), compiled natively, with the start record a guest gets.
The level of the view vocabulary in it is the one the client named in the `Accept` of this load, 0
for none, not the server's own: it is the instance's as long as it lives, so an answer, a held one
and a snapshot for a retry too, never holds a template for a client that did not say that it reads them.
The stream is the route header, the instance's first frame and its token; no module is
announced. The page's events come up to `POST /_rweb/page`, and what it draws goes down as the
answer. A frame-only request makes no instance, and neither does the page's HTML, which names
none: it loads the shell when the server has one, and the shell asks for the stream.

**Server functions run in place.** A `#[server]` function called by such a page is an ordinary
call in the same process: no HTTP, no schema hash. The page's other requests (the store,
navigation, the clipboard, a file, HTTP) go down to the client, which carries them out by its own
grants.

**Forms.** The user's side of a form is the browser's (`docs/VIEW.md`, section 14), so a page
driven from here is written as one that runs there: its writes carry the edit count it last
heard of, and one the user typed past is dropped in the browser. What differs is when the page
hears of things. The values typed while an answer is on its way come with the next request, the
newest of each input once; `Report::Edit` asks for a round trip per answer while the user types,
`Report::Done` for one when they leave the input, and the default for none before the submit. A
submit carries every value at that moment, is applied once, and a retry of its request runs no
server function again. Two quick clicks on a button that is not `pending` yet are two submits: the
handler checks the page's own state, as the example's delivery form does. Once the page has drawn
its button `pending` or disabled, a click or submit that still comes runs nothing, and what a
client says of a control is held against the page's own view before a handler hears it
(`docs/PROTOCOL.md`, section 11.8). While a server function runs, what the page drew before it
(its button `pending`) goes down at once if the function waits; one that returns without waiting
gives one frame, its result.

**Long lists.** A list driven from here holds the rows the browser says it needs (`docs/VIEW.md`,
section 16), and learns that one round trip late. The browser asks before the user sees the end of
what it holds, for more than is seen, and shows empty room when they were faster; of the places
passed while an answer is on its way it asks for the last only. Every range asked for is one
render here, so rows are best made from what the page already loaded, or from a query for just
that range. The first frame holds the rows the page starts with: enough for a screen, since they
are what a reader without scripts gets.

**One thread.** Every instance lives in one table on one thread of its own, because a page's
code is not `Send`. A page or server function that blocks instead of awaiting holds up every page
the server drives, so work that blocks belongs on a blocking pool. Work spawned with
`tokio::spawn` from a server function runs on that thread's runtime.

**An instance's life:**

| State | Leaves it when | For |
|---|---|---|
| idle | an events request is applied, or a retry of the last, or a request is held | handling |
| idle | it was idle for `idle_expiry` (seen when a request finds it, and by a sweep every `sweep_every`) | ended |
| idle | a new page needs its place and it is the oldest idle one | ended |
| idle | the stream of its load was given up before the bytes that name the page were sent, or while it started: nobody has it | ended |
| handling | nothing of the page runs, or `answer_bound` passed, or the client gave the answer up | idle |
| handling a held request | the page has drawn and nothing of it runs, or it neither watches nor works, or `wait_bound` passed (`answer_bound` once it has drawn), or the client gave the answer up | idle |
| any | the page's code fails or panics; a loader or function refuses the user; a request breaks the exchange; its output is over a bound; the client leaves | ended |

An ended instance is gone, and its token with it: a request for it is answered `410`. When a page's
own code fails, its client is told only `the page failed on its server`; what failed goes to the
log (`tracing`, an error with the page's route). Time in
the table is one clock (`PageClock`): the system's, or in tests one the test turns
(`ManualClock`, with `ServerConfig::with_page_clock`).

**Bounds** (`PageLimits`, set with `ServerConfig::with_page_limits`):

| Limit | Default | Over it |
|---|---|---|
| `max_instances` | 1,024 | the oldest idle page ends; with none idle, the new page is refused (`503`) |
| `idle_expiry` | 10 minutes | the page ends |
| `sweep_every` | 30 seconds | |
| `answer_bound` | 3 seconds | the answer ends saying the work goes on |
| `wait_bound` | 20 seconds | the answer to a held request ends with nothing in it; the client asks again |
| `push_interval` | 50 milliseconds | a page that drew of its own accord and is woken before it has passed runs when it has |
| `max_body_bytes` | 1 MiB and 64 bytes: the largest submit and the records around it (`Limits::max_events_bytes`), which is the most a client sends | the page ends |
| `max_queued_bytes` | 4 MiB | output kept while no answer is open: all of it is dropped, and the next answer has a snapshot |
| `max_answer_outputs` | 64 | the answer ends; the rest goes with the next. As many outputs are kept while no answer is open; past them, a snapshot as above |
| `max_requests_per_output` | 64 | also the most requests waiting for the client at once: the page ends |

What a page keeps in its own state is not measured: the number of pages times what one of them
holds is the app's to know, and `max_instances` the way to bound it. `Server::live_pages()`
counts them.

**Who is asking.** `rweb::request::current()` gives a loader or a server function the request it
runs for: its headers and cookies. For a page the server drives that is the events request being
handled, not the load, so a check made there is made again for every click. A function refuses
the user with `rweb::request::refuse(message)`; the page then ends, and says the message. The
same call from a loader, or from a function called over HTTP, makes the answer a `403`.

```rust
#[server]
pub async fn cancel_order(id: u64) -> Result<Order, OrderError> {
    let session = rweb::request::cookie("session");
    if !may_cancel(session.as_deref(), id).await {
        rweb::request::refuse("sign in to cancel orders");
        return Err(OrderError::NotAllowed);
    }
    // ...
}
```

**Restarts and several servers.** Instances live in one process's memory. A restart ends them
all, and a client then loads its page again, once. Behind a load balancer, a page's events must
reach the server that loaded it (sticky sessions).

In an ordinary browser the wasm shell drives such a page (below, and [`WEB.md`](WEB.md)); without
the shell's files it is its HTML first frame, not interactive.

**Changes with no event.** A page the server drives may draw because something changed here: the
state of an order, a queue, what another user wrote. It awaits the change in a task, inside
`rweb::watch`, and goes on when it comes; what it draws then reaches the browser by itself.

```rust
#[server]
async fn parcel_after(id: u64, seen: Step) -> Result<Step, RpcError> {
    let step = rweb::watch(db::parcel_after(id, seen)).await;
    step.ok_or_else(|| no_order(id))
}

// In the page, once: a task that is as old as its state.
cx.spawn(async move |cx| {
    let mut seen = step;
    while let Ok(step) = parcel_after(id, seen).await {
        seen = step;
        state.update(cx, |s, cx| {
            s.step = step;
            cx.notify();
        });
    }
})
.detach();
```

What is awaited is the app's own: a `tokio::sync::watch` channel in the example
(`examples/orders/src/orders.rs`, `order_parcel`), a database's notification, a timer of the server's (`rweb::timer` is the browser's, and
needs no `watch`: it comes as an event). Three things to know:

- **`rweb::watch` says that the change may never come.** Without it the server takes the task for one
  that works, like a query: the page is `busy`, answers stay open for it and the browser asks again
  and again. With it the page is quiet, and the browser leaves one request here until something
  happens (`docs/PROTOCOL.md`, section 11.9).
- **Ask for what is newer than what the page has**, as `parcel_after` does with `seen`: a change
  between the load and the first wait, or between two waits, is then never missed. Of several changes
  in a row only the last matters, so a channel that keeps the last value fits better than a queue.
- **A function that watches is not one to serve over HTTP.** Called there it answers when the change
  comes, and anybody could leave calls open. The example leaves it out of its manifest's
  `server_fns`: a page that runs here calls it all the same.

The page draws whether or not somebody asks: what it draws while its browser is away is kept, up to
the bounds above, and a page nobody asks for any more expires. Its state goes then and its tasks
with it, so a channel's receiver is dropped. `rweb::request::current()` in a task that was woken is
the last request the page got. A page of the same source that runs as a guest has no use for
`rweb::watch`: it only awaits.

An app that serves `Server::router` itself calls `Server::stopping()` when it begins to shut down, as
`Server::serve` does, or its shutdown waits for the held requests.

### HTML and Markdown

Both come from the document the page's load rendered for the same loader result as the stream's
props: a document page's own document, otherwise a description of the props. HTML is semantic
HTML5 with OpenGraph tags (`og:url` and a canonical link only with `ServerConfig::public_origin`,
since the `Host` header is the client's to choose); every value is escaped for its position by
one module (`render::escape`, whose HTML escapes are the view format's, `rweb_view::html`),
tested with hostile strings in each position. An interactive page's `<main>` holds its first
frame, written by `rweb_view::html::tree`: the elements, classes, inline styles and
`data-rweb-node` ids the wasm shell builds from the same frame, through the same definition. A
page whose first render fails, or whose frame does not read back as a tree, gets the document
HTML. A route value that does not parse is a `404`.

The HTML of a document longer than the first flight is written in parts, as its frames are: the head
and the first blocks go to the connection before the blocks after them are rendered (`html_body.rs`),
so a browser paints the first screen while the rest is on its way. Such an answer has no
`Content-Length`. The text is the same whether it goes in one part or in many.

### The wasm shell

`ServerConfig::with_shell(ShellAssets::from_dir(dir)?)` reads the files the shell build writes
(`boot.js`, the glue and the shell's module; [`WEB.md`](WEB.md)) once, at startup, or
`ShellAssets::from_files` takes them from memory. They are served immutable under
`/_rweb/shell/<hash>/` (`docs/PROTOCOL.md`, section 3.3). `Server::new` compresses each once
(zstd, at the module's level) and keeps the compressed form where it is smaller. An interactive
page loads the shell when the server has one and something runs the page: the module serves its
route and its input encodes, or the server drives it. Its head preloads the module, if there is
one, and the shell's files and loads `boot.js`, and its
body ends with the boot data, which names the guest (the module's hash and size, its contract and
vocabulary levels, the page's input), or says that the server runs the page, and carries the
first frame as the view format's snapshot
when it rendered (`docs/PROTOCOL.md`, section 3.2). Every other page (documents, scenes,
errors), and every page of a server without a shell, carries no script at all.

### The guest module

A module is served at `/_rweb/guest/<hash>` (`docs/PROTOCOL.md`, section 3.4): immutable, with
the hash as its entity tag, and in its zstd form to a client whose `Accept-Encoding` takes
`zstd`. One function (`immutable`) serves it and the shell's files. The server never runs the
module and links no WebAssembly engine, so it does **not** refuse a module that uses WebAssembly
features outside the contract's set (`docs/GUEST.md`, section 1), which would need a validator:
that is the build tool's to keep. The rweb browser's engine refuses such a module; an ordinary
browser may run it.

### Several guest modules

Whoever opens an interactive page has all of its module: the client downloads, checks and
compiles the pages they never open along with it. An app with many of them can split them over
several modules, each built from a small guest crate of its own (section 1) whose
`rweb::guest_pages!` names some of the app's pages:

```rust,ignore
let modules = [shop, back_office]
    .iter()
    .map(|path| GuestModule::from_path(path, &bundle))
    .collect::<Result<Vec<_>, _>>()?;
let config = ServerConfig::default().with_guests(modules);
```

The orders example is split so: `examples/orders-guest` has an order's actions, the page about it
and its items, and `examples/orders-fulfillment-guest` its delivery form, its shipping and the
archive. It is there to show the way; an app of its size is better off with one module, as follows.

Each interactive page that runs as a guest is in exactly one of them (section 2 has the errors).
Everything the server does with a module it does for each: a page's stream announces its own
module and carries that one's bytes, its HTML preloads and starts that one, each has an address, a
tag and a compressed form, and `module_in_stream_limit` bounds each by itself. The pages of
different modules call with different schema hashes (section 4). A client keeps the modules it
had, so a page of a module the visitor used before needs no download, and a link to a page of
another module brings that one with the page.

**When to split.** Every module carries the SDK's runtime, and the code its pages share with
those of another module is in both, so two modules weigh more than one with the same pages.
Splitting pays when most visitors need only one of them:

- Split by what people do together, not by what the code has in common: the pages someone goes
  through in one visit belong in one module, and the pages only staff open in another.
- Keep one module while the app has fewer than about thirty interactive pages, and give a module
  about ten pages or more. A page or two in a module of their own mostly bring the shared code
  again.
- Keep to a handful. A client tells the server of at most 16 modules of an origin it holds
  (`X-Rweb-Guests`), and may be sent the bytes of one past those again.

A page's address, its code and the links to it are the same in whichever module it is, so an app can
begin with one and move pages later: only the guest crates' `rweb::guest_pages!` lists change. The
modules of pages declared in one crate, as the example's are, change together, with every change to
that crate; to deploy one and leave the pages of the others as they are, declare each module's pages
in a crate of their own (section 4).

**When to leave a page on the server.** A page need not be in a module at all: with `runs = server`
its logic stays here ("Server-driven pages", above), and none of its code goes to a visitor. That
suits:

- a page few visitors open and use briefly, such as a settings form, whose code everybody else would
  carry in the module it shared;
- a page whose every click asks the server anyway: a search, a filter over data the client does not
  have, a form that is checked here;
- a page that changes when something here does, which a guest would have to ask for;
- a page whose rules are not to be in a client's hands: a module's code is public.

A page belongs in a module when it answers by itself what the user does (typing that changes the
page, sorting what it already has, anything done many times in a row): driven from here, each of
those is a round trip, and none of it happens while the connection is away. So does a page that many
people keep open, since each open one is memory in one process here, which its requests must reach.
A page that only shows something, a document or a scene, needs neither.

### Server functions

`POST /_rweb/rpc/<name>`, the name's `::` written as `/` (`docs/PROTOCOL.md`, section 7). The
server checks, in this order: the method, the name, the media type, `X-Rweb-Schema` (present,
once, well formed, current: a stale one is the `409` of section 4, before the body is read), the
body limit (by `Content-Length` and as the body streams), then decodes the arguments within the
decode limits, runs the function and encodes its result. Every response for a function that
exists carries `X-Rweb-Schema` (the call's own hash when it is current, else `Server::schema`'s) and
`X-Rweb-Idempotent` (`true` or `false`, as the current function is declared). Error bodies are short plain text; a decode failure, a failed
encoding and a panic are generic messages, and the detail goes to `tracing`.

### Errors

Errors never show internals: a loader's `4xx` shows its message, everything else is a generic
message, and the detail goes to `tracing`. An error in a page's representation is an HTML or
Markdown error page, or a frame stream of a `SERVER_ERROR` alone.

### Retired paths and headers

Protocol major 2 has no page source on the wire (`docs/PROTOCOL.md`, section 5). `/_rweb/sym/`
and anything under it is a `404`; `X-Rweb-Mode: code` is a `400`; `X-Rweb-Cache` and
`X-Rweb-Data` are ignored.

### Connections

`Server::serve` (and the example server, which calls `axum::serve`) keeps HTTP/1.1 connections
open between requests and serves HTTP/2 with prior knowledge, so a browser that keeps its
connections pays one handshake per origin. It sets no idle timeout and no bound on open
connections of its own: an idle connection stays open until the client closes it (the browser
does after its own idle timeout). A deployment that needs those bounds puts them in front, in
the proxy or load balancer.

HTTP/3 is not included: it needs QUIC and TLS stacks (`quinn`, `h3`, `rustls`) that are large for
what it would add before there is a client to use it. A server can be put behind a proxy that
speaks HTTP/3.

## 6. The end-to-end gate

`crates/rweb-server/tests/e2e_fullstack_negotiation.rs` runs the example app's real server, with
its guest modules, on a loopback port, and the real client runtime as the browser makes it as its
client (`NativeFetcher`; document pages drawn from their data, the interactive page run only as
its guest on the Wasmtime engine). It checks:

- **Frame streams.** `/orders/42`'s stream is its route header and its document, and a runtime
  tab's first rendered tree is the order's page, from one request; `/orders/42/actions`'s stream,
  for a client that holds none of the origin's modules, is the module's announcement, the route
  header, the first frame, the input and the module's bytes, in that order, and a runtime tab
  holds the page with its first frame while the module's bytes are still to come.
- **Markdown.** A Markdown document with the order, holding no HTML and one well-formed table.
- **HTML.** Semantic HTML that varies on `Accept`, written from the same document as the frame
  stream carries, with no script, boot data or shell for a document page, whether the server has
  a shell or not.
- **Nothing server-only reaches a client** (section 3).
- **Schema skew.** A server updated under a running guest page (its `Order` gained a field and
  its module differs) answers the guest's next call with a short plain-text `409` and a new hash;
  the call ends `stale` and is never sent again; the page is loaded again once, and when it is
  stale again for the same module the host core's rule (`stale_step`) says it is out of date
  instead of loading it again.

It prints the time to the first rendered tree and asserts none. The example's crate is a
dev-dependency of the server crate, so `cargo test -p rweb-server` runs it. The tests that need
the example's guest modules build them once per test process with the build tool, so the
`wasm32-unknown-unknown` target must be installed.

The other suites:

- `crates/rweb-server/tests`: `guest_module.rs` (every refusal of a module at startup, the server
  that does not start while an interactive page has no module, the guest frames in the streams
  of the pages the module serves and only those, the module endpoint, the HTML that loads the
  shell and what it says runs the page), `several_modules.rs` (each page with its own module in
  the stream, in the HTML and in its calls, a deployment that changes one of two modules, a call
  from a page of a module that runs none now, a page in two modules or in none),
  `module_in_stream.rs`, `first_frame.rs`, `page_data.rs`,
  `content.rs` (a document page in parts for a client that reads them, its value for one that does
  not say so, the first part written before the rest is made, in frames and in HTML),
  `fetch_ahead.rs`, `plain_frames.rs` (the same pages for a client that asked for plain
  frames, coded and not, each part readable before the next is sent) and `levels.rs` (rows as uses of
  templates only to a client that says it reads them: in the first frame of every stream, never in the
  HTML, and in all that a page the server drives sends as long as it is open).
- `examples/orders/tests`: `e2e.rs` (HTTP/1.1 and HTTP/2 over a socket, the start of a stream on
  the wire before the loader finishes, graceful shutdown, the checks on page and server function
  requests, the retired mode and path, the short `409`, the canary of section 3), `client.rs`
  (the runtime against the example's server: pages from data, a late response of an older
  navigation dropped, the guests calling the server functions, a server built from changed types
  answering `stale` and never running a call twice, the showroom's scene and models), `guest.rs`
  (every interactive page's first frame as the server renders it is, byte for byte, the guest's
  first snapshot, and the example's list of its modules is what each of them says of itself),
  `serve.rs` (the example's binary: the modules it finds beside itself or is given, and the commands
  it names when one is missing, unreadable or built from other source, and when a page is in two),
  `rows.rs` (the archive scrolled by a client that reads templates and by one that does
  not, as a guest and driven by its server, is the same page at every step), `html_frame.rs`,
  `page_data.rs` and `shell.rs`.
- `tools/rweb-guest-build/tests/server_only.rs` (section 3).
