# Security

What rweb defends, where the boundaries are, and what it does not defend against. The details
of each mechanism are in the document named with it.

## Trust boundaries

| Boundary | Untrusted side | Trusted side | Enforced by |
|---|---|---|---|
| Page code | Rust source a server sends (to a runtime that interprets it; the desktop browser and the wasm shell interpret none) | the runtime, the embedder | the hot-ui VM and the runtime's host table ([`RUNTIME.md`](RUNTIME.md)) |
| Guest page code | a WebAssembly module a server announces | the runtime, the embedder, the browser's process | the module's hash, the engine's sandbox and limits, the runtime's checks on every output ([`GUEST.md`](GUEST.md)) |
| The wire | every byte from the network | the decoders | `rweb-protocol`'s frame decoder, the runtime's transport limits ([`PROTOCOL.md`](PROTOCOL.md)) |
| Capabilities | page code | the user's clipboard, files, other origins | tokens, the grant table, prompts ([`RUNTIME.md`](RUNTIME.md#capabilities), [`BROWSER.md`](BROWSER.md#permissions)) |
| The GPU | page-written WGSL, glTF files | the driver, other tabs' memory | the shader gate, the glTF loader, per-origin quotas ([`THREE_D.md`](THREE_D.md)) |
| The disk | symbol cache files (an interpreting runtime's), kept guest module bytes | other origins' pages | verification on load, partitions per origin |
| Cookies | `Set-Cookie` headers, page code | other hosts' cookies, `HttpOnly` values | the storage and matching rules, the jar outside the page's reach ([`RUNTIME.md`](RUNTIME.md#cookies)) |
| The HTML fallback (web views on macOS) | HTML pages, their navigations, a web view's cookie store | Rust-only origins, the Rust engine's cookie jar | the fallback policy, the navigation rule, the cookie bridge rules, the browser's tab router ([`WEBVIEW.md`](WEBVIEW.md)) |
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

## Guest page code

A guest page is a core WebAssembly module following the guest contract ([`GUEST.md`](GUEST.md)).
A server announces it in a page's frame stream and serves it by hash; the desktop browser
runs it ([`BROWSER.md`](BROWSER.md#guest-pages)), and so does the wasm shell in an ordinary
browser (below, and [`WEB.md`](WEB.md)).

- **What the server is trusted with.** The module comes from the page's origin, like the page's
  code, and runs with that origin's grants and no more: a server can make its pages do whatever
  the page's grants allow, and nothing else. The server checks only what it can without an
  engine (the module's self-description: the contract level, the routes it serves, that none is
  a document page); it links no WebAssembly engine, so a module it serves cannot run on it.
- **What the browser checks before running it.** The announcement's contract level and
  vocabulary level against its own, and the announced size against the 16 MiB module limit,
  before fetching anything; the module is fetched from the page's own origin only, at its hash's
  address, reading at most the announced size; its length and BLAKE3 hash must match the
  announcement before an engine sees a byte. A module that fails any of these, or does not
  compile, or whose start fails, is not run: the page shows the server's first frame, not
  interactive (or the error page), with why. The browser never runs the page's code instead:
  it interprets none, and drops the code bundle a stream carries unread.
- **Bytes kept on disk.** The browser keeps the bytes of modules that passed those checks in
  its cache directory, per origin (`modules/v1/<partition>/<hash>`, the partition named as the
  symbol cache's, so the names do not show the origin), written whole, at most 128 MiB in all.
  Nothing else about a guest is written: no compiled code, no instance state. A kept module is
  read back only for the origin it was fetched from, and only through the fetch's check: at most
  the announced size is read, and the bytes must hash to the name the page's stream announced.
  A file that fails is removed and the module is fetched. So a file changed on disk cannot run
  as a module the server did not announce; at worst it costs a fetch. The files show that the
  user visited some origin that serves a guest page, not which. The browser keeps no page code
  on disk (it has no symbol cache).
- **What a page request says about the modules held.** On each full load of a page, the
  browser tells the page's origin which of that origin's own guest modules it holds
  (`X-Rweb-Guests`: the first 8 bytes of each module's hash, at most 16). Nothing about other
  origins is listed, and the list is what the origin could already learn from which modules the
  browser fetches; a page fetched ahead sends no list.
  Like a cache, it lets the origin tell a returning browser from a new one, as its cookies do.
- **Bytes in the page's stream.** A module whose bytes come in the page's own stream passes the
  fetch's checks: from the page's origin only (the stream is that page's answer), the announced
  size against the module limit, a compressed frame that must decompress to exactly that size,
  and the bytes' hash against the announcement, all before an engine sees them. Bytes that fail
  are dropped and the module is fetched from its address once; bytes of a navigation that was
  overtaken are dropped unread by any guest.

- **What it can reach.** One import, `rweb.output`, through which it hands the host bytes. A
  module that imports anything else (WASI, a table, a memory, another function) is refused
  before it is instantiated. It has no clock, no randomness, no files, no sockets and no
  threads; everything else it gets is the input records the host writes into its memory.
- **What it can ask.** Its output is view batches and requests, each request one of the
  vocabulary's commands. The host checks a whole output before any of it takes effect. Each
  capability command needs a grant of that kind for the page; asking without one stops the
  guest. With a grant, every use goes through the runtime's grant table, prompts and checks,
  so a revoked or denied grant is answered `refused`.
  A server function call goes only to the page's own origin.
- **What stops it.** The module must match its BLAKE3 hash and the size limit before an engine
  sees it. The engine (`rweb-guest`, Wasmtime with Cranelift) runs it with WebAssembly's own
  isolation and bounds checks, without WASI, the component model, a code cache on disk or
  loading of precompiled code, and with exactly the contract's WebAssembly features (a module
  using anything else is invalid; relaxed SIMD, whose results differ by machine, is out). Each
  call has a time budget, enforced by epoch interruption; one memory and at most four tables,
  bounded for the whole instance, grow only up to their limits; output per call, requests per
  call, requests in flight and queued events are bounded. A guest that runs out of time, memory or output,
  traps, writes malformed output, asks out of turn or gives up is stopped, for good: a stopped
  guest is never called again, and an answer that arrives after the stop is dropped. Its
  neighbours, other guests and the browser keep running (tested with hostile modules in
  `crates/rweb-guest/tests/hostile.rs`).
- **What it cannot do to the view.** A batch goes through the `ViewReader` checks: the
  format's limits, a patch only on top of the frame it follows. A
  refused patch keeps the last good frame and the guest is asked for a snapshot; a refused
  snapshot stops it.
- **The server's first frame.** A frame the server sends ahead of the guest
  (`FIRST_FRAME_ZSTD`) is applied as a snapshot under the same view format limits before it is
  drawn; one that fails is not drawn. It carries no code and no authority: clicks on it only
  wait, and are delivered to the guest only when its own first frame is the same tree; when the
  guest cannot run they are dropped and the frame stays, not interactive. It comes from the page's origin, so it can show nothing the page
  itself could not.
- **What is not defended yet.** The time budget is per call, so a guest can keep a core busy for
  that long on every input; the browser decides how many guests to run, not the runtime. There
  is no fuel metering, so how far a guest gets within its budget depends on the machine.
- **In an ordinary browser (the wasm shell).** The page's boot data names the module (its
  hash, size, contract and vocabulary levels) and is checked as hostile input before anything
  is fetched; the module is fetched from the page's own origin at its hash's address, its
  length must be the boot data's size, and its imports, exports, memories and tables are read
  from its bytes and checked as the native engine checks them, before it is instantiated. **The
  shell does not hash the bytes again.** They come from the same origin as the page, the boot
  data and the shell itself, at an immutable content address the browser caches as such; an
  attacker who could serve other bytes there could serve another page or another shell just as
  well, so hashing them in the page would cost a pass over every module and defend against
  nothing the origin does not already control. The guest runs in a dedicated worker with the
  browser's own WebAssembly isolation, and reaches the page only through the shell's messages:
  bytes and numbers, each checked against its limit. A call that runs past its time ends the
  worker, which stops the guest wherever it is. What the web cannot bound as Wasmtime does:
  the WebAssembly feature set (the browser compiles what it supports), memory growth during a
  call (the size is checked after each call, so a guest can briefly hold more, up to what the
  browser allows a page), and `table.grow`. The shell grants the capabilities the boot data
  lists, the server's choice for its own page, and shows no prompt; it carries out only what
  needs none: server function calls and `GET` on the page's origin (same-origin credentials),
  a store kept in the page's memory, and navigations to a checked target as full page loads.
  Another origin's `GET`, the clipboard and the file picker are answered `unsupported`. A site
  that sets a Content Security Policy needs `script-src 'self' 'wasm-unsafe-eval'`,
  `worker-src blob:` (the worker starts from a `blob:` URL of the loader's own text; the
  policy then also lets any other script on the page start a worker from a `blob:` URL) and
  `connect-src 'self'` for the shell.
- **Compiling is bounded by the module's size and by how many run at once.** The browser
  process has one engine, and the engine compiles one module at a time, on all cores but one
  (one stays free for drawing); the others
  wait their turn, first come first served, and a page closed while its compile waits never
  compiles. A compile that started cannot be cancelled: its thread runs to the end even when
  the page has gone (the result is kept in the engine's cache, by hash, and the page that asked
  for it drops it), and it keeps its turn until then. The time and memory one compile takes are
  bounded only by the 16 MiB module limit; there is no limit per origin, so one site can keep
  the turn busy with its own modules, and a large module delays the compiles behind it.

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
A document or scene that comes as data (`docs/PROTOCOL.md`, section 4.9) is decoded by one
bounded decoder (`rweb::data`): within the frame limit, at most 192 levels of nesting and as many
values as the frame has bytes, no trailing bytes; anything else is a load error, never a panic.
Such a page has no code, so nothing of it runs in the tab.
The native fetcher speaks TLS (rustls, platform roots) and plain HTTP only to loopback, follows
redirects only within the origin, and bounds every phase in time and size. With a cookie jar it
applies cookies at every hop (see Cookies below). It keeps connections open per origin, within
bounds (per origin, in all, and an idle timeout): a kept connection only ever carries
credentialed requests to the origin it was opened to, a request without credentials always gets
one of its own, and a request is sent a second time only when no byte of its answer came and
it was never sent or is repeatable (a `GET`, or a server function marked idempotent), so a
non-repeatable call is never made twice by the fetcher.

## Fetching ahead

The browser fetches a page before the user follows a link to it (`docs/BROWSER.md`, Fetching
ahead). Plainly, what that costs and shows:

- **Who is contacted.** Only the origin of the page shown, for a page it links to. Never
  another origin, never code, a module or a server function, so no third party learns that the
  user looked at a link, and nothing with a side effect is asked for beyond the page's loader.
- **What the site learns.** That the pointer rested on a link (or that a link was in view
  half a second after the page loaded), even if the user never follows it: the request
  arrives with the cookies a navigation by that link would carry, marked
  `X-Rweb-Purpose: ahead`. A site can tell these requests from navigations, count them, and
  decline them (`503`, dropped quietly). The bytes are spent whether or not the link is
  followed; bounds keep them small (a frame-only answer, at most 1 MiB held per tab).
- **What it cannot do.** A held answer is not authority: it runs nothing, starts no guest,
  compiles nothing, prompts for nothing, sets no cookie (what its answer sets is not stored),
  touches neither history nor the URL bar nor the console, is never written to disk, and never
  answers a reload, back, forward or a typed address. When the link is followed, the load is
  made as always and replaces what was held if it differs; the held answer goes when the tab
  leaves the page it came from. A tab behind another fetches nothing ahead.
- **Turning it off.** `--no-fetch-ahead` (and `Runtime::with_fetch_ahead(false)` for an
  embedder); devtools list what the tab holds, or say it is off.

## Cookies

A native client's cookies (see [`RUNTIME.md`](RUNTIME.md#cookies)) follow RFC 6265 with the
stricter storage rules of RFC 6265bis. A `Set-Cookie` value is refused whole when:

- it has no `name=value` pair or an empty name, a control character other than tab, more than
  8 KiB in all or more than 4 KiB of name and value;
- its `Domain` does not domain-match the request host, is a single label other than the host
  itself (`com`; taken for a public suffix), names another host than the IP address the request
  went to (an IP address never gets a domain cookie), or is not an ASCII host name;
- it is `Secure` but came from an insecure request (`https`, and plain `http` to a loopback
  host, are secure);
- it is `SameSite=None` without `Secure`;
- its name starts with `__Secure-` without `Secure`, or with `__Host-` without `Secure`, with a
  `Domain`, or without `Path=/` (prefixes matched without regard to case);
- it comes from an insecure request and would replace or shadow a `Secure` cookie of the same
  name.

A request carries a cookie only when the host matches (identical for a host-only cookie), the
path path-matches (`/a` covers `/a/b`, not `/ab`), a `Secure` cookie goes over a secure request,
the cookie has not expired at that moment, and `SameSite` allows the request's kind (`Strict`:
same-site only; `Lax`, also what an absent attribute means: also cross-site top-level
navigations with a safe method; `None`: every request). Expiry is at most 400 days away. The jar
holds at most 50 cookies per domain and 3000 in all, evicting the least recently used. Cookies
live in memory only.

Page code never sees a cookie: no host function or capability reaches the jar, the runtime's
requests leave it without `Cookie` and its responses arrive without `Set-Cookie`, and requests
to other origins (`CrossOriginHttp`) carry no cookies and store none. Devtools list cookie names
and attributes, never the value of an `HttpOnly` cookie.

## The HTML fallback

`rweb-webview` holds the rules for showing ordinary HTML pages in an isolated web surface,
and the browser's tab model applies them (see [`WEBVIEW.md`](WEBVIEW.md)). On macOS the desktop
browser shows those pages in WebKit web views; on Windows and Linux an HTML page the policy
would show says this build cannot show it. The rules and the tab model are tested headlessly,
the whole sign-in path over real HTTP with a test surface, and on macOS in a real window with
the real web view; these are the guarantees they give:

- **Schemes**: a web surface shows `https`, and plain `http` only to loopback. Any other scheme
  is never shown; text that is not a URL, a URL with user information and a non-ASCII host are
  refused.
- **Downgrade protection**: in the two restricted modes, an address that is Rust-only (the
  application's primary origin, a host matching a strict pattern, an origin listed as native)
  answering with HTML is blocked as `UnexpectedHtmlDowngrade`, whoever started the navigation,
  and is not opened in the system browser either. A web surface's navigation to such an address
  is handed to the Rust engine, and a frame inside an HTML page never loads one. Host matching
  compares labels case-insensitively and ignores one trailing dot, so a look-alike
  (`evilcorp.internal` against `*.corp.internal`) or a trailing dot does not step around it.
- **Allow-lists**: in the restricted modes, other HTML is shown only on listed hosts. A policy
  in which a host is both Rust-only and allowed as HTML is refused when it is built.
- **Isolation**: a web surface shares nothing with the Rust engine but cookies, and only
  through the bridge rules. Going back to the Rust engine, only the surface's cookies that apply
  to the handed-back URL cross, each read again by the jar's storage rules; going to a surface,
  only the Rust origin's own cookies cross, and only to that origin's own pages: a sign-in
  provider receives none. At most 50 cross at a time. An ephemeral surface deletes the
  provider's cookies after the handoff.
- **The web view's store, as built on macOS**: a web view keeps its own cookie store, apart from
  the Rust engine's jar: what HTML pages set stays there unless a hand-back moves it through the
  bridge. With `--web-ephemeral` each web view has a non-persistent store of its own, gone when
  it closes; without it, web views share WebKit's default store for the program, which persists
  on disk between runs. The cookies the bridge reads back from WebKit lose a `Domain` attribute
  (taken as host-only) and an unspecified `SameSite` reads as `Lax`: both narrow, never widen.
- **What a web page may do, as built on macOS**: it cannot open a window or a tab (refused and
  judged as its own navigation), get a permission such as the camera or microphone (refused) or
  download a file (cancelled). Developer tools open only in debug builds. Its process is
  WebKit's, apart from the browser's; when it ends, the tab says so.
- **Known Rust origins** become known only by serving rweb frames or by the policy listing
  them; a response header, a link or a page cannot add one. The learned ones are bounded.
- **Late events**: everything a surface reports carries its generation; reports from a surface
  the browser has replaced are dropped, and a navigation's late answer changes nothing once a
  newer one started, whichever engine either went to.
- **Every address goes to the Rust engine first**: an HTML page is shown only after a frame
  request to it answered HTML and the policy allowed it; a blocked answer's body is never read
  and no surface is made for it. An HTML answer's `Set-Cookie` headers never enter the jar.
- **Strict cookies stay on their site**: a link or a redirect on another site's page, and a
  page handed back from another site's surface, go out as cross-site navigations, without the
  origin's `SameSite=Strict` cookies. A redirect chain that changes site once stays cross-site.
  Redirects across origins are bounded (10) and a chain that comes back to an address it passed
  is refused.

Not defended against: a web surface runs the page's scripts under the platform web view's own
security model, which rweb does not add to. A navigation callback sees only the address, so a
sign-in callback sent as a form `POST` cannot be handed back with its body. "Same site" is
judged without a public suffix list (same scheme and host), which can only withhold a
`SameSite=Strict` cookie, never send one a browser would withhold. Where a platform's
navigation callback does not say which frame it is for, the navigation is judged as a
top-frame one, which may refuse frames a browser would load: on macOS that is every frame, so a
frame on a known Rust origin hands the whole tab back, and in the restricted modes frames on
unlisted hosts are not loaded (see [`WEBVIEW.md`](WEBVIEW.md#frames)). The browser does not keep
its windows out of screen captures.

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

**The server's first frame** of an interactive page (`docs/PROTOCOL.md`, section 4.8) is the
page's client code run natively on the server, once. It may use the loader's result (the props
the client also gets) and the route values, nothing else: it runs no task, so no server
function, fetch or store use happens, and the capabilities it asks for are inert handles
(grant 0, no origin) that refuse every use. Server-only code is not reachable from it any more
than from the client: it is the same adapter the guest build compiles. What it renders is what
the client would render from the same inputs, so the frame tells the client nothing the props
did not. A render that panics is caught; the page loads without a frame, the server logs that
it failed (once per route), and the panic's message goes where the process's panic hook puts
it (standard error by default), never to the client. A frame-only request runs the loader
and this render and nothing else.

**The server's render of a document or 3D page** (a page-data stream, a frame-only answer,
HTML and Markdown) is the page's function called natively, once, with the loader's result and
the route values (percent-decoded and parsed as the page's parameters take them). That function
is synchronous and returns a value, so it cannot reach a capability, a task or a server
function (all `async`): it may use its arguments and nothing else. The value it returns is what
the client would build from the same props. A route value that does not parse is a `404` for
HTML and Markdown and, for a page-data client, the code stream as before; a panic is caught,
logged once per route without its detail reaching the client, and answered as before.

**Escaping in the server's HTML** is the serializer's job: every value lands in one of two
positions, element text or a double-quoted attribute value, each escaped by one function
(`rweb_view::html::escape_text`, `escape_attribute`), which the document HTML and an interactive
page's first frame both use. Tag and attribute names come only from fixed lists; inline style is
only the declarations `rweb_view::html::css` writes from typed properties (lengths in pixels,
colors in hex), never page text. Tests feed hostile text, ids, labels and style strings and
check that nothing the page wrote becomes markup.

## Not defended against

- **Timing and side channels**: page code can measure how long things take through its tasks;
  no constant-time guarantees are made, and GPU timing is not hidden.
- **Denial of service by a server**: a hostile server can send slow or useless pages; limits keep
  the browser responsive and bounded, but the page itself is lost.
- **Phishing by content**: a page can show any text, including another site's name, inside its
  own page area. The origin in the URL bar is the only identity rweb vouches for.
- **The host**: a compromised machine, driver bugs below the shader gate, or a malicious
  embedder. The embedder is trusted.
- **Persistence**: grants, cookies and the key-value store are in memory only. The kept guest
  modules (and an interpreting runtime's symbol cache) on disk hold public code (what servers
  sent) and are not encrypted at rest.
- **Cookies across registrable domains**: without the public suffix list, a multi-label public
  suffix (`co.uk`, `github.io`) is not recognised, so `a.co.uk` can set a cookie for `co.uk`
  that `b.co.uk` then receives. Cookies are not separated by port or scheme, as RFC 6265 says:
  two loopback servers on different ports share `localhost`'s cookies. Domain names are not
  converted from Unicode (a non-ASCII `Domain` is refused).
- **Platforms not tested**: the native fetcher, the disk cache and the browser are tested on
  macOS only; Linux, Windows and Android are not verified.
- **The web shell** inherits the hosting browser's security model; it adds the guest contract's
  checks and limits where the web lets it (above: not the feature set, memory growth during a
  call or table growth), but the hosting page's other scripts are outside rweb's control. It
  has been run only in Chrome.
