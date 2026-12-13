# Security

What rweb defends, where the boundaries are, and what it does not defend against. The details
of each mechanism are in the document named with it.

## Trust boundaries

| Boundary | Untrusted side | Trusted side | Enforced by |
|---|---|---|---|
| Page code | Rust source a server sends | the runtime, the embedder | the hot-ui VM and the runtime's host table ([`RUNTIME.md`](RUNTIME.md)) |
| The wire | every byte from the network | the decoders | `rweb-protocol`'s frame decoder, the runtime's transport limits ([`PROTOCOL.md`](PROTOCOL.md)) |
| Capabilities | page code | the user's clipboard, files, other origins | tokens, the grant table, prompts ([`RUNTIME.md`](RUNTIME.md#capabilities), [`BROWSER.md`](BROWSER.md#permissions)) |
| The GPU | page-written WGSL, glTF files | the driver, other tabs' memory | the shader gate, the glTF loader, per-origin quotas ([`THREE_D.md`](THREE_D.md)) |
| The disk | symbol cache files | other origins' pages | verification on load, partitions per origin |
| The server's source | an app's server-only code and secrets | what clients receive | the projector, failing closed ([`SERVER.md`](SERVER.md)) |

## Page code

A page is Rust source compiled to bytecode on hot-ui's VM. It reaches nothing but what the
runtime registers: elements, keyed state, tasks, server function stubs, and methods on capability
tokens. The engine's sandbox refuses `unsafe`, `extern`, `include_*!`/`env!` and paths into
files, processes, the environment, threads, clocks, sockets and standard input and output before
anything runs. The window and app context answer only an allow-list of methods (`notify`,
`spawn`, `update`, `use_keyed_state`), checked by the engine at every call on any value that is
a context, so whatever else a backend offers (executors, timers, the clipboard, URL opening,
file dialogs) stays out of reach. Printing goes to the tab's console, bounded in bytes, never to
the host's output. Evaluation steps, recursion depth, heap, live tasks and busy task chains are
bounded on every run and every backend, and each tab's memory has a soft and a hard bound: a page over them gets an error
page in its own tab, never a crashed browser (the desktop browser also catches a panic in a
tab's page code and shows it as that tab's error).

## Capabilities and prompts

Authority comes only from opaque tokens the runtime mints for what a page's signature declares;
page code cannot make one (a struct literal, a `Default`, a decoded value or a type with the same
name is not a token). Every use is checked against one grant table: the token must be the
runtime's, of the method's kind, of the calling tab and origin, and its grant must be granted
now. A revoked grant stays revoked, so a token handed out earlier stops working.

Elevated capabilities (clipboard read and write, the file picker, requests to other origins) need
the user's consent. The prompt is chrome, drawn by the browser outside the page area, naming the
requesting origin and exactly what is asked; a page's elements are clipped to the page area and
cannot be positioned, so a page can neither cover the prompt nor draw a look-alike where it
sits. Prompts queue rather than replace one another, are dropped with the page that raised them,
and an answer to a dropped prompt is ignored. Requests to other origins are asked per origin;
navigation and cross-origin requests need `https://` (plain `http://` only to loopback, for
development).

## The wire

Frames are decoded incrementally under limits (frame size, header and manifest sizes, item counts),
with memory growing only with bytes received; errors are values and stick. Code items are
content-addressed (BLAKE3) and verified against the route header before they are compiled.
Server function responses, symbol fetches and capability requests are bounded in bytes and count.
The native fetcher speaks TLS (rustls, platform roots) and plain HTTP only to loopback, follows
redirects only within the origin, and bounds every phase in time and size.

## The GPU

Page-written WGSL passes a gate before it reaches the driver: a bounded text scan, a parse and
validation by naga (on a separate thread natively, with panics caught), a fixed interface, and a
static per-invocation cost bound (only constant-bound loops). glTF files are read by rweb's own
checked model under `GltfLimits` (sizes, counts, image dimensions), images decoded one at a time.
Every GPU object is charged to its origin's quota before it is created, and a tab's account is
closed and released when the tab closes.

## The symbol cache

Each origin's cached items live in their own partition: in memory a cache per origin, on disk
`<root>/v1/<partition>/..` where the partition name is a keyed BLAKE3 hash of the origin, so one
origin's pages can neither read another's items nor learn from the cache what another origin
sent. Files are written whole (temporary file, then rename) and every item is verified against its
hash when loaded; a damaged or foreign file is discarded, not trusted. The cache digest a request
carries describes only the requesting origin's partition.

## The server

The server sends clients a projection of the app's source: server function bodies become stubs,
server-only items and imports are removed, and anything the projector cannot see through (unknown
macros, `include!`, undecidable `#[cfg]`) is a build error at file:line:col. An end-to-end test
checks on the example that no server-only token (store names, secrets, server function bodies)
reaches any client source. Server function arguments are decoded under depth and size limits,
and the schema is checked before the body is read.

## Not defended against

- **Timing and side channels**: page code can measure how long things take through its tasks;
  no constant-time guarantees are made, and GPU timing is not hidden.
- **Denial of service by a server**: a hostile server can send slow or useless pages; limits keep
  the browser responsive and bounded, but the page itself is lost.
- **Phishing by content**: a page can show any text, including another site's name, inside its
  own page area. The origin in the URL bar is the only identity rweb vouches for.
- **The host**: a compromised machine, driver bugs below the shader gate, or a malicious
  embedder. The embedder is trusted.
- **Persistence**: grants and the key-value store are in memory only. The symbol cache on disk
  holds public code (what servers sent) and is not encrypted at rest.
- **Platforms not tested**: the native fetcher, the disk cache and the browser are tested on
  macOS only; Linux, Windows and Android are not verified.
- **The web shell** inherits the hosting browser's security model; it adds the same VM sandbox
  and capability checks, but the hosting page's other scripts are outside rweb's control.
