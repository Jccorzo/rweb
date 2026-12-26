# Security

What rweb defends, where the boundaries are, and what it does not defend against. The details
of each mechanism are in the document named with it.

## Trust boundaries

| Boundary | Untrusted side | Trusted side | Enforced by |
|---|---|---|---|
| Guest pages | a WebAssembly module a server announces | the runtime, the embedder, the browser's process | the module's hash, the engine's sandbox and limits, the runtime's checks on every output ([`GUEST.md`](GUEST.md)) |
| The wire | every byte from the network | the decoders | `rweb-protocol`'s frame decoder, the runtime's transport limits ([`PROTOCOL.md`](PROTOCOL.md)) |
| Capabilities | a page | the user's clipboard, files, other origins | grants minted per page, the grant table, prompts ([`RUNTIME.md`](RUNTIME.md#capabilities), [`BROWSER.md`](BROWSER.md#permissions)) |
| The GPU | WGSL and glTF files a page's scene names | the driver, other tabs' memory | the shader gate, the glTF loader, per-origin quotas ([`THREE_D.md`](THREE_D.md)) |
| The disk | kept guest module bytes, the files of how the window was left and of what was open | other origins' pages, the browser's start | verification on load, partitions per origin; the bounds those files are read within |
| Cookies | `Set-Cookie` headers, a page | other hosts' cookies, `HttpOnly` values | the storage and matching rules, the jar outside the page's reach ([`RUNTIME.md`](RUNTIME.md#cookies)) |
| The HTML fallback (web views on macOS) | HTML pages, their navigations, a web view's cookie store | Rust-only origins, the Rust engine's cookie jar | the fallback policy, the navigation rule, the cookie bridge rules, the browser's tab router ([`WEBVIEW.md`](WEBVIEW.md)) |
| Server-driven pages, the browser's side | what a server answers to a page's events | the runtime, the embedder | the checks every guest's output meets ([`RUNTIME.md`](RUNTIME.md#server-driven-pages)) |
| Server-driven pages, the server's side | every events request | other clients' pages, the server's memory | the token, the origin check, the instance table's bounds ([`PROTOCOL.md`](PROTOCOL.md), section 11) |
| AI services | what a service answers, and the text of the pages that goes with a question | the user's keys, locked squares, other sites | the key's one address, the lock where the text is read, an answer drawn as text that loads nothing ([below](#ai-services)) |
| The server's code | every client | an app's server-only code and secrets | the app's two builds and its separate guest crate, checked by scans for listed text ([`SERVER.md`](SERVER.md), section 3) |

## Guest pages

The only code a client runs is WebAssembly. An interactive page is a core WebAssembly module
(or keeps its logic on its server: [Server-driven pages](#server-driven-pages))
following the guest contract ([`GUEST.md`](GUEST.md)); every other page comes as data (a
document or a 3D scene) that the client draws, so nothing of it runs in the tab. A server
announces a guest page's module in the page's frame stream and serves it by hash; the desktop
browser runs it ([`BROWSER.md`](BROWSER.md#guest-pages)), and so does the wasm shell in an
ordinary browser (below, and [`WEB.md`](WEB.md)).

- **What the server is trusted with.** The module comes from the page's origin and runs with
  the grants of the capabilities the page's route header lists, and no more: a server can make
  its pages do whatever those grants allow, and nothing else. The server checks only what it
  can without an engine (the module's self-description: the contract level, the routes it
  serves, that none is a document or scene page, and that it belongs to the same build of the
  app as the server's pages); it links no WebAssembly engine, so a module it serves cannot run
  on it.
- **What the browser checks before running it.** The announcement's contract level and
  vocabulary level against its own, and the announced size against the 16 MiB module limit,
  before fetching anything; the module is fetched from the page's own origin only, at its hash's
  address, reading at most the announced size; its length and BLAKE3 hash must match the
  announcement before an engine sees a byte. A module that fails any of these, or does not
  compile, or whose start fails, is not run: the page shows the server's first frame, not
  interactive (or the error page), with why. There is nothing else to run in its place: a
  stream that carries one of the code frames of protocol major 1 is refused
  ([`PROTOCOL.md`](PROTOCOL.md), section 5).
- **Bytes kept on disk.** The browser keeps the bytes of modules that passed those checks in
  its cache directory, per origin (`modules/v1/<partition>/<hash>`, the partition named by a
  keyed BLAKE3 hash of the origin, so the names do not show it), written whole, at most 128 MiB
  in all. Nothing else about a guest is written: no compiled code, no instance state. A kept
  module is read back only for the origin it was fetched from, and only through the fetch's
  check: at most the announced size is read, and the bytes must hash to the name the page's
  stream announced. A file that fails is removed and the module is fetched. So a file changed on
  disk cannot run as a module the server did not announce; at worst it costs a fetch. The files
  show that the user visited some origin that serves a guest page, not which. When the runtime
  is given its cache directory it removes the files an older runtime kept there for pages it ran
  from source (`v1/<partition>/<hh>/<hash>` and their temporary files), looking at no more than
  4096 entries each time it starts and leaving anything else in the tree alone; nothing reads
  them.
- **How the window was left.** The browser's data folder has two files of its own. One is `window.json`
  ([`BROWSER.md`](BROWSER.md#storage)): light or dark, the edge of the bar, the size of the window and
  whether it was maximized. It says nothing of what was open, nor does a new one that a browser which was
  stopped as it wrote left beside it. On Unix only the user can read them, or the folder the browser makes
  for them. No page can write the file, but other programs of the user's can, so it is read as anything may
  stand in it: only a regular file, at most 64 KiB, each field one of a few values or a whole number in its
  range, and nothing in it runs or names another file. At worst the window opens with a wrong look or size.
- **What was open.** The other is `session.json`, which has a [section of its own](#what-was-open).
- **What a page request says about the modules held.** On each full load of a page, the
  browser tells the page's origin which of that origin's own guest modules it holds
  (`X-Rweb-Guests`: the first 8 bytes of each module's hash, at most 16). Nothing about other
  origins is listed, and the list is what the origin could already learn from which modules the
  browser fetches; a page fetched ahead sends no list. Like a cache, it lets the origin tell a
  returning browser from a new one, as its cookies do.
- **Bytes in the page's stream.** A module whose bytes come in the page's own stream passes the
  fetch's checks: from the page's origin only (the stream is that page's answer), the announced
  size against the module limit, a compressed frame that must decompress to exactly that size,
  and the bytes' hash against the announcement, all before an engine sees them. Bytes that fail
  are dropped and the module is fetched from its address once; bytes of a navigation that was
  overtaken are dropped unread by any guest.
- **What it can reach.** One import, `rweb.output`, through which it hands the host bytes. A
  module that imports anything else (WASI, a table, a memory, another function) is refused
  before it is instantiated. It has no clock, no randomness, no files, no sockets and no
  threads; everything else it gets is the input records the host writes into its memory. It may ask
  to be called again after a time it chooses (`docs/GUEST.md`, section 4), and learns from that
  that the time passed: a tenth of a second at the least, by a clock it does not see, so what it
  can measure is far coarser than what the browser or another page does in a moment. It has a few of
  these timers at once, each waits for the call before it, and none runs in a tab that is not in
  front, so a page out of sight costs nothing.
- **What it can ask.** Its output is view batches and requests, each request one of the
  vocabulary's commands. The host checks a whole output before any of it takes effect. Each
  capability command needs a grant of that kind for the page; asking without one stops the
  guest. With a grant, every use goes through the runtime's grant table, prompts and checks,
  so a revoked or denied grant is answered `refused`. A server function call goes only to the
  page's own origin.
- **What stops it.** The module must match its BLAKE3 hash and the size limit before an engine
  sees it. The engine (`rweb-guest`, Wasmtime with Cranelift) runs it with WebAssembly's own
  isolation and bounds checks, without WASI, the component model, a code cache on disk or
  loading of precompiled code, and with exactly the contract's WebAssembly features (a module
  using anything else is invalid; relaxed SIMD, whose results differ by machine, is out). Each
  call has a time budget, enforced by epoch interruption; one memory and at most four tables,
  bounded for the whole instance, grow only up to their limits; output per call, requests per
  call, requests in flight and queued events are bounded. A guest that runs out of time, memory
  or output, traps, writes malformed output, asks out of turn or gives up is stopped, for good:
  a stopped guest is never called again, and an answer that arrives after the stop is dropped.
  Its neighbours, other guests and the browser keep running (tested with hostile modules in
  `crates/rweb-guest/tests/hostile.rs`).
- **What it cannot do to the view.** A batch goes through the `ViewReader` checks: the format's
  limits, a patch only on top of the frame it follows. A list may say it has a million rows: nothing
  is allocated or counted by what it says, only by the rows it holds and those that were drawn, and
  the number and its rows' indices are checked where the batch is read. A page does not learn where
  it is scrolled to and cannot scroll itself; one with a long list learns which rows of it the
  browser needs, so about where the user is in it. A refused patch keeps the last good frame and the
  guest is asked for a snapshot; a refused snapshot stops it. The answer of a server that drives its
  page may hold many outputs, each of which may take far more than its bytes say (a use of a
  template stands for many operations, and a node moved has all that is in it checked again), and
  any number of records that are none and are skipped. So the window, or in an ordinary browser the
  tab, gets its turn after every output that draws or asks for something, and while an answer is read
  after every so many bytes of it (`rweb_host::guest::TURN_BYTES`): the user can leave such a page
  while its answer goes on, and nothing more of it is drawn or carried out then. One output is taken
  whole, within the limits on its size, its nodes and its operations, and takes as long as those say:
  a batch that moves many children of one node does not go over all of them for each, and of the
  properties the reader does not know only those of a template are kept, whose size and number are
  bounded. What the answers that are given at once (from the store, say) may take while they wait for
  the page is bounded.
- **The server's first frame.** A frame the server sends ahead of the guest
  (`FIRST_FRAME_ZSTD`) is applied as a snapshot under the same view format limits before it is
  drawn; one that fails is not drawn. It carries no code and no authority: clicks on it only
  wait, and are delivered to the guest only when its own first frame is the same tree; when the
  guest cannot run they are dropped and the frame stays, not interactive. It comes from the
  page's origin, so it can show nothing the page itself could not.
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
  policy then also lets any other script on the page start a worker from a `blob:` URL; a page
  driven by its server needs no worker) and `connect-src 'self'` for the shell.
- **Compiling is bounded by the module's size and by how many run at once.** The browser
  process has one engine, and the engine compiles one module at a time, on all cores but one
  (one stays free for drawing); the others wait their turn, first come first served, and a page
  closed while its compile waits never compiles. A compile that started cannot be cancelled: its
  thread runs to the end even when the page has gone (the result is kept in the engine's cache,
  by hash, and the page that asked for it drops it), and it keeps its turn until then. The time
  and memory one compile takes are bounded only by the 16 MiB module limit; there is no limit
  per origin, so one site can keep the turn busy with its own modules, and a large module delays
  the compiles behind it.

## Server-driven pages

A page may keep its logic on its server ([`PROTOCOL.md`](PROTOCOL.md), section 11). No code of it
reaches the browser; its events go up, and what it draws and asks for comes down.

**The token** is the only name of a page's instance on the server, and whoever has it, and can
send as a page of that origin, can act on the page. It is 256 bits of the operating system's
randomness. It travels in a response body and a request header, never in a URL; neither side logs
it, its `Debug` form hides it, the page's own code does not get to see it, and devtools leave it
out. It is not a sign-in: the cookies are, and the server checks them again at every request.

**What the server checks.** An events request without a token, from another origin or without an
`Origin`, is refused before anything of it is read, so a page of another site cannot act on this
one through the user's browser. A token is bound to the host its page was loaded from. Loaders and
server functions run with the request being handled, not the load, so a user who signed out, or
lost a role, is refused at the next click by the same check that refused them at the load: if the
app makes that check. Nothing binds a token to the user who loaded the page: a server function
that trusts what the page keeps in its state, instead of asking who is calling, trusts whoever
holds the token.

**What an instance holds.** The page's state as the page's code keeps it, the loader's result, its
last tree and what waits to go down, in the memory of the server's process, until the client
leaves, it was idle for its expiry, it was evicted, or it failed. Nothing of it is written to
disk.

**What bounds a hostile client.** The number of instances (the oldest idle one gives way), the
idle expiry, the size of a body, the output kept for a client that does not come for it, the
requests waiting for a client's answer, the time and the number of outputs of an answer. A page
that changes by itself has one request held for it at a time, whatever its client sends: a second
one ends the first. Each keeps a connection open, for at most as long as the server lets it, so the
number of connections a server takes has to allow for one for each page that is shown and watches;
what limits connections per client is in front of the server, as for any other. What such a page
draws for a client that does not read is dropped past a bound. A request that breaks the exchange
ends that instance and no other; a page that fails or panics does too, and the client hears only
that it failed: what failed goes to the server's log.

**What the user entered outlives an instance**, in the rweb browser and in an ordinary one (which
keeps it on the way: below). When a page is started again,
what the user typed moves to the page that the same address of the same origin answers with,
matched by the names of its form and controls. That page could have asked for it all along, so
nothing reaches anyone new, but a site that puts two forms at one address in turn, with the same
names, gets what was typed in one in the other. A value goes up only as the fresh page's inputs
report. What has no place is shown to the user only, on the notice line and in devtools; a
control's name in it is the page's, cut to 40 characters.

**What a server can make the browser do**: exactly what a guest module of the same page could, no
more. Every output passes the same reader, limits and grant check; a request for a capability
the route header did not list stops the page, and an elevated one asks the user. A server that
never ends an answer is cut off by the time bound (which counts again after an output that draws or
asks for something, of which an answer holds only so many), and one that always says its work goes
on, or that answers each held request at once, gets one small request at a time for as long as the
page is open (a held one, for as long as it is shown).

**In an ordinary browser** the wasm shell is the client ([`WEB.md`](WEB.md)), by the same code for
the exchange and its checks as the rweb browser's: what comes down is checked as any guest's
output, and what the web cannot carry out is answered `unsupported`. The page's HTML starts no
instance and holds no token, so neither a cache nor a reader of the HTML has one; the token comes in
the page's stream, which the shell's loader asks for itself and keeps out of the browser's cache, and
stays in the memory of the two. The browser sets `Origin` on each events request, so the server's check stands
against other sites' pages there too. **Any other script of the page can act on it**: it can read the
stream as the shell does, and send events with the user's cookies, as it can already call the
page's server functions. A page the server no longer has is loaded again once per navigation;
what says that it was is the state of the page's entry in the tab's history, which such a script can
clear, so that the page is loaded again once more, as the script could do by itself.

**What the user entered is written to the tab's history** when the shell loads a page again, by a
page of either kind ([`WEB.md`](WEB.md), "What the user entered"), and only then: right before the
load, at most 1 MiB, as the state of the page's own entry (`history.state`), which the page that comes
takes away as it starts. Between the two only a script of a page at that entry can read it, as such
a script can read the form itself while the page shows; no other page can, of the same origin or
another, and nothing is sent anywhere but to the new page, as its inputs report. It stays longer when
the load brings a page without the shell at the same address: until that load is made again, or the
entry is gone, with the tab at the latest. Chrome clears it when the load fails or the address leads
to another; a browser that did not would keep it in that one entry, and the shell drops it at
another address. A page with a control for secrets would have to leave it out
(`ControlKind::may_be_kept`); there is none. What is found there is not trusted: it is checked before
it is used, and the most a script can do by writing it is to fill in a form of its own page, which it
can do anyway.

**What it learns** that a guest's server would not: every click, when it is made, about where in a
long list the user is, and the answers to the page's requests, such as what a granted clipboard
read or a picked file holds. A guest could send all of it to its origin too.

**Two servers follow these rules**: the Rust one, and the TypeScript one for Node
(`sdk/typescript`), which has its own table, bounds and checks
([its README](../sdk/typescript/README.md)). `apps/rweb-browser/tests/node_driven.rs` sends both
the same hostile requests. In Node every page shares one thread with everything else of the
process, so a handler that computes for long holds up all of them; nothing interrupts it.

## Capabilities and prompts

Authority comes only from grants the runtime mints when a page opens, one for each capability
the page's route header lists (what the page's signature declared, as the server's manifest
records it). A guest holds nothing it could forge or copy into a grant: it names a capability in
a command, and the host carries the command out only with the page's grant of that kind. Every
use is checked against one grant table: the grant must be of the calling tab and origin, of the
command's kind, and granted now. A revoked grant stays revoked, so a page granted something
earlier loses it at its next use.

Elevated capabilities (clipboard read and write, the file picker, requests to other origins) need
the user's consent. The prompt is chrome, drawn by the browser outside the page area, naming the
requesting host and exactly what is asked; a page's elements are clipped to the page area and
cannot be positioned, so a page can neither cover the prompt nor draw a look-alike where it
sits. Prompts queue rather than replace one another, are dropped with the page that raised them,
and an answer to a dropped prompt is ignored. A button answers the prompt it was drawn for and no other:
a press that began on another one, or on the page, and the second click of a double click answer
nothing. An answer counts only once the request was in sight for half a second in a square that rests on the
stage: a page that asks for something else right before the user presses gets no answer from that press. The
time begins anew when a request takes the place of another, and when its square comes on the stage or gets to
another place, on its way or at once, as when the window gets another size. "Deny" is in sight wherever there is room for one line of the prompt. Nor does a
dialog that a page opens take the keyboard from an answer, or from an address that is typed. Requests to other origins are asked per origin;
navigation and cross-origin requests need `https://` (plain `http://` only to loopback, for
development).

## Links and images of a page

A page's URLs are checked once, where its batch is read (`docs/VIEW.md`, section 15): relative, or
of one scheme of a short list, with no character another parser could read differently. A batch
with any other is refused whole, so no `javascript:` or `data:` URL reaches what draws the page,
and the HTML writer cannot be given one.

- **A link needs no capability and tells the page nothing.** The user follows it, as on a document,
  by the same checks: another origin is a navigation to another site. A page cannot follow a link
  itself (that is `Navigator`), nor learn that one was followed or fetched ahead, except that its
  server sees the request, nor that a connection was opened for one.
- **An image is a request** the page's origin gets, with the user's cookies, as for a model or a
  navigation. The rweb browser asks for a page's images on its own origin only, so a page cannot
  tell another site anything through one. It reads PNG and JPEG with the decoder of 3D textures,
  under the same bounds, charged before anything is decoded; an image runs nothing and an SVG is
  not one. **An ordinary browser loads an `<img>` from wherever the page says**: there, a page can
  tell another site what it likes in an image's URL without asking the user, as any web page can. A
  site that does not want its pages to sets `img-src` in its policy.
- **The icon of a site is a request too**, which the rweb browser makes by itself: `/favicon.ico` of the
  origin whose page the user is at. No page can name another place for it, so it tells no other site
  anything. For a page that the Rust engine shows it goes with the user's cookies, as for an image. For an
  HTML page, whose cookies are its web view's, it carries none, and none of the answer's are kept. An origin
  is asked once for all its tabs, and again only when the user has a page of one that had no icon loaded
  again, or comes back to one that had not answered or whose icon had to make room for others. The request
  ends when no tab is at the origin any more, so a site that answers slowly hears nothing of the user once
  they left it. The icon is never written to a disk, where a site could know a visitor again by it. It is
  read as a stranger's file: at most 256 KiB and 256 by 256 pixels, with a limit on the memory of the
  decoder, away from the window's thread, and whatever is wrong with it is no icon. A site chooses its icon,
  as it does its title, so one can look like another site's: it stands beside the title in the bar only,
  never in the header with the address, in a prompt or in the badge that says which engine shows a page. It
  can look like a sign of the browser's as well, the shield of a locked tab or the dot of one that waits:
  those stand after the title, where no icon does. No AI service is given it.

## What a page declares

A page can declare how it looks while the user points at it or uses it, a node that shows and hides
another, a wait before an input's report, and keys that click its nodes (`docs/VIEW.md`, section 17).
The browser carries these out, and a page gains nothing by them it could not have by drawing:

- **A page is not told** that the pointer is over a node, that one has the focus or is pressed, or that a
  key was pressed: a key it bound is a click on the node, and any other key is nothing. What was opened
  it hears only of a disclosure that asks, as of a checkbox.
- **No key is taken from the browser.** What a page may bind is a short list, and the keys the browser and
  web browsers use are on another, in the vocabulary; a batch that names one of those is refused whole.
  The browser binds its own shortcuts from the same list, and those that are not on it are keys no page
  can name: a function key, one with `alt`, plus, minus and equals, control with Tab or with a key that
  scrolls. A key counts only while the focus is in the page, so what is typed in the URL bar or in find never
  reaches it, and what is typed in a text input is text.
- **A look moves nothing.** A state's style is colors and an opacity, of the node's own box. The ring
  that shows the focus stays the browser's.
- **The declared is bounded**: styles of states, disclosures and keys in a tree, and the longest quiet
  time. A disclosure that names no node, itself or what it is in is refused, and what is hidden is worked
  out from which are closed, in one pass, so two that toggle each other cannot loop.

A page with nothing running still opens and closes what it declared: that needs none of its code.

### What a page shows over itself

A dialog, a popover, a menu and a tooltip (`docs/VIEW.md`, section 18) are drawn over the page's content. That is what
an attack that imitates the browser needs, so what they can cover is bounded:

- **Only the page's own area.** The desktop browser places what is open inside the area the page is
  drawn in and cuts it off at the area's edges. It never covers the URL bar, the tabs, a permission
  prompt or the notice line, never leaves the window, and is never a window of the operating system's
  own, whose frame would make a page's box look like the system's. So everything outside that area
  is the browser's word, and nothing inside it is, as for a page without any of this: a dialog that
  says it is the browser's is a picture of one, in the page. What a server says of its failure shows only
  there and in devtools: above a page that still shows the browser has words of its own for it. An address or a name that a page chose shows elsewhere after words of the browser's
  that say what it is, or in a place of its own, on lines the browser cuts.
- **It has no other place to be.** A page does not say where one goes, only what it is beside. Without
  colors of its own it has the page's default ones, and a dialog dims the page, not the browser.
- **It traps nobody.** Escape closes the last one opened. A dialog that must be answered does not close
  with it, and a page can open another as fast as it closes: neither is in the way of the address
  bar, the back button, the tab's own close button or their keys, which are the browser's before
  they are the page's. An open dialog takes the page from the user and nothing else.
- **It takes the focus only in the page.** Opening one moves the focus while the page has it, not from
  the URL bar or find. What the user is typing there stays there.
- **An ordinary browser** shows a dialog and what is in it in its own top layer, inside the document's
  viewport, by the same rules it has for every site.
- **They are bounded**: how many a tree has, and how many are open at once. One beside a node that is
  not there, or beside itself or what it holds, is refused with its batch.

## The wire

Every stream is protocol major 2. A client refuses a stream of another major at its header,
before any frame, so nothing of the page is shown: it shows an error page saying whether the
site or the client is out of date (`VersionSkew`), and a tab whose last page was good keeps it
([`PROTOCOL.md`](PROTOCOL.md), section 6). Frames are decoded incrementally under limits (frame
size, stream size, the route header's target), with memory growing only with bytes received;
errors are values and stick. The frame kinds and stream flags of major 1 are refused. No page
source is on the wire: an interactive page's code is its guest module, verified against its hash
before an engine sees it, and a server function's `409` answer is a short plain text, not code.
Server function responses and capability requests are bounded in bytes and count. A document or
scene that comes as data ([`PROTOCOL.md`](PROTOCOL.md), section 4.9) is decoded by one bounded
decoder (`rweb::data`): within the frame limit, at most 192 levels of nesting and as many values
as the frame has bytes, no trailing bytes; anything else is a load error, never a panic. A scene in
the form of [`SCENE.md`](SCENE.md) has a bounded decoder of its own (`rweb::scene::wire`): at most
1 MiB (a frame that declares more is refused before it is decompressed), with limits for its lights,
models and texts, every number finite and within its range, and every model's address a path on the
page's own origin. Its shader is text to that decoder, and passes the same gate as any other's. A
server in TypeScript writes scenes under the same rules (`sdk/typescript/src/scene.ts`): what a
browser would refuse is an error in its log and a `500`, not a page.

The native fetcher speaks TLS (rustls, platform roots) and plain HTTP only to loopback, follows
redirects only within the origin, and bounds every stage of a request in time and size. With a
cookie jar it applies cookies at every hop (see Cookies below). It keeps connections open per
origin, within bounds (per origin, in all, and an idle timeout): a kept connection only ever
carries credentialed requests to the origin it was opened to, a request without credentials
always gets one of its own, and a request is sent a second time only when no byte of its answer
came and it was never sent or is repeatable (a `GET`, or a server function marked idempotent),
so a non-repeatable call is never made twice by the fetcher. It resumes TLS sessions, and may
open a connection before a request needs it: see Connecting ahead and TLS sessions below.

## Fetching ahead

The browser fetches a page before the user follows a link to it (`docs/BROWSER.md`, Fetching
ahead). Plainly, what that costs and shows:

- **Who is contacted.** Only the origin of the page shown, for a page it links to. Never
  another origin, never a module or a server function, so nothing with a side effect is asked
  for beyond the page's loader. Another origin a link leads to gets a connection at most, with
  no request on it (below).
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

## Connecting ahead and TLS sessions

The browser opens a connection to another origin before the user goes there (`docs/BROWSER.md`,
Connecting ahead), and resumes TLS sessions. What each costs and shows:

- **What goes ahead.** The name lookup, the TCP connection and the TLS handshake. No request,
  no cookie, no capability, nothing of HTTP, and nothing that says which page the user may open
  or which page they are on.
- **Who learns of it.** The server of a link the pointer rested on, or of an address being
  typed, sees a connection from the user's network address even if the user never goes there; so
  does whoever resolves the name, and whoever watches the network, which sees the server's name
  in the handshake. The operating system's certificate check may ask the certificate's issuer
  whether it was revoked, as for any connection. The page with the link learns nothing: it is
  not told that a connection was opened, nor how that went.
- **When it is not done.** For an address typed whose origin no tab of the window has shown, for
  a link the policy does not let go there in this browser, for a link in an answer of an
  [AI service](#ai-services), from a tab behind another, for a link
  that is only in view, and past the bounds (at most 4 waiting, 12 in a minute, one in a minute
  to an origin). So showing links is not enough for a page to make the browser connect: the
  pointer has to rest on one, though a page can put one where the pointer is likely to be, and a
  page that runs can change where it leads until then. The name of the origin is all that a page
  can tell another site that way.
- **Turning it off.** `--no-connect-ahead` (and `Runtime::with_connect_ahead(false)` for an
  embedder); devtools say when it is off.
- **What a TLS session is.** A server gives the client a ticket to present at its next
  connection, which tells the server that it is the same client, as a cookie does. It is
  therefore kept by origin (scheme, host and port), offered to that origin only, never
  by a request without credentials, and never on a connection opened ahead, which would
  otherwise name the user to a server they may not go to. What the server leaves on such a
  connection is kept too, so a visit within the hour can tell it that this client had connected
  before. Two origins cannot learn from it that
  they have the same user. It lives in memory only, for at most an hour, and goes with the
  site's cookies: clearing them in the jar forgets the host's sessions and closes its
  connections, and what a connection made before that still brings is not kept.
- **What resuming skips.** A resumed handshake does not check the server's certificate again; it
  rests on the check made when the session began. A certificate revoked, or a root distrusted,
  since then is noticed at the next full handshake, an hour after the last at most: what a
  resumed connection is given counts from the same check, so resuming does not put it off.
- **No early data.** TLS 1.3 lets a client that resumes send its first request with the
  handshake's first message. That request can be recorded and sent again by someone on the
  network, and the server may act on it each time, so rweb never sends any and never says it
  could.

## What was open

The browser keeps which tabs are open in a file of its data folder, `session.json`
([`BROWSER.md`](BROWSER.md#storage)), from which the [next start](BROWSER.md#starting) has its desks and
tabs. **It tells where the user was**: the addresses of the histories of all open tabs, whole, with their
queries. An address can hold what signs somebody in, as a link from a mail does, or what was looked for. **A
passage that was selected in a page and looked for is in the address of its results, word for word**, also
when that page is locked. The file has what the page of each tab calls itself, which is its title or its
first heading and can name the user, and the first question of each conversation with an AI service, in
clear, as it was typed. A locked tab is in it as any other: the lock keeps a square from services, not from
this disk. A conversation that was told of a locked tab is not in it, for its question can say what that tab
does. The file has no answer of a service, no other text of a page, no later question, nothing typed and not
asked, no cookie and no key. A question that waits for the key of its service is in it, though nobody was
sent it.

- **Who can read it.** On Unix the user alone: the file is made so each time it is written, whatever it was
  before, and so is a new one beside it (`session.json.<number>.new`, or beside the file it is a link to and
  with the name of that) that a browser left which was stopped as it wrote. That says as much, and the next
  browser that has the lock removes it as it starts. It is not encrypted: whoever has the user's account,
  their disk or a copy of it can read it, and so can the user's other programs. Where the user has it as a
  link to a file on another disk, which may be an encrypted one, and that is not there, nothing is written
  in its place. The file goes nowhere; what is asked for of the addresses in it is said below. A tab that is
  closed is out of the file with the next time it is written, about two seconds later, but what a disk or a
  backup holds of the file before is not wiped.
- **What is not there again.** Cookies are never written, so a page behind a sign-in asks for that again,
  and whoever takes the file has no session of the user's but what an address holds. (On macOS a web view
  keeps a store of its own, unless `--web-ephemeral` is given.) Where a site leads elsewhere for that, the
  header says where that is, as for any page. The address the tab was left at is kept beside it with its
  title, for as many starts as that goes on, and is asked for once more when the user reloads or comes back.
- **What a title says.** Of the page each tab is at, not of the others in its history, one line of at most 200
  bytes, without what does not show or turns text round. It is there also of a locked tab and of a page behind
  a sign-in, and a page that changes its heading changes it.
- **To leave nothing in it.** A browser that was started with an address writes nothing of what it shows to the
  file, and does not touch it. Without one, close the tabs before quitting, or remove `session.json` and any
  new file beside it while the browser is not running: one that runs writes it again. What else is on the disk
  stays all the same: the modules of the interactive pages (above), how the window was left, and what a web
  view on macOS keeps.
- **Reading it.** No page can write it, but other programs of the user's can, so it is read as anything may
  stand in it: only a regular file, at most 4 MiB, of a version the browser knows, each number in its range,
  at most nine desks and 1000 tabs, a tree of at most four squares, and an address only if it is one the
  user could have typed: `https`, or `http` to this computer. What does not fit is left out, and a tab is
  locked whatever its lock says but `false`. A list in it has nothing twice, and what follows from such
  lists, however long they are, is worked out once and not with each frame. Nothing in it runs, names
  another file or allows a page anything, and a question in it is not sent: it stands in a field until the
  user presses Enter. At worst the window opens with tabs that whoever wrote the file chose. Each of them
  shows its address as any does, and its header says that a connection is protected only once its site
  answered in this run.
- **What a start tells.** The sites of the squares on screen are asked for their pages, each at its whole
  address, without the cookies of the last time. (But an HTML page that a web view shows on macOS is asked
  for with those the web view kept, unless `--web-ephemeral` is given.) That is so too of an address that is
  good once or does something when it is asked for. A square that was left at a search, or at what the
  results for a passage led on to, waits until the user loads it, or brings that very tab on screen, whatever
  else does. It is known as a search by what was asked for, also where its site led to another address with
  that, but not where a web view was led there by itself. No other site is asked: a tab in the bar or on
  another desk is asked for when it is first shown, and nothing is connected to ahead for one only an earlier
  run was at. No AI service is asked anything.
- **What was to go to nobody.** The lock of a tab is in the file, and so is what has text of which tabs:
  each page that is the results of a search for a passage, each that these led on to on their site, and each
  conversation. The next start keeps these from services as this one did, with the tabs that are locked, and
  with one that the user locks later. What else was looked for in the same tab is not tied to them. Where
  the browser does not have the search any more, its results are known by their address and in the tab they
  are in, and in another tab the next page of them is not. A tab that is closed counts as before where its
  text is in one of these: what has text of one that was locked stays off limits, and what a conversation
  left out goes on being left out of it. What is in no history any more is forgotten: a passage whose results
  were closed is not known by the next start, and to look for the same words again is to look for one's own.
- **Two browsers.** The one that has the lock on `session.lock` beside it is the only one that reads or
  writes it. The lock is on that file and not on its name, so where it was removed a browser takes the lock of
  the one that is there before it writes, and writes nothing while another browser has that.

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

A page never sees a cookie: no command or capability reaches the jar, the requests a page makes
reach it without `Cookie` and their responses without `Set-Cookie`, and requests to other
origins (`CrossOriginHttp`) carry no cookies and store none. Devtools list cookie names and
attributes, never the value of an `HttpOnly` cookie.

## AI services

The browser asks AI services itself ([`BROWSER.md`](BROWSER.md#search-and-ai-services)): no page, guest
module or web view takes part.

**Nothing is asked by itself.**

- A request goes to a service when the user has that done and at no other time: with Enter in the composer,
  in the address field or in a conversation, with Try again or a reload there, with a button of a badge,
  with the one that looks for a selected passage, and with the one that has a service compare answers. After
  a failure nothing is asked again unless they do it. A window from which nobody asked an AI service has no
  network for them.
- A press has a service asked only where the user saw that it does. The presses that follow a click at its
  place are for what that was on, and do nothing to what came there, as with a double click. And a button that
  asks an AI service again, or has one compare answers, takes no press before it was there for half a second,
  with what is said of it (`rweb_browser::press`).
- What is typed in the composer or in the address field goes to nobody before Enter: no suggestions are
  asked for, and a connection is made ahead only for what is an address in the address field, never for a
  word that is looked for. The results of a search ask it for nothing more by themselves either: nothing is
  fetched ahead for a link in them (`Tabs::may_go_with`), and a start of the browser does not load them
  again. Text that begins with a scheme goes to no search unless the user says so, for the rest of a URL can
  hold what signs the user in.
- Who gets what stands there before each of these, and of an AI service whether that is over the internet or
  on this computer: that goes by the address it is asked at. What goes with a question is said from the same
  count as the request is made of.

**Keys.**

- A key is looked up when a request is made (`SecretLookup`; the process's environment by default) and goes
  in one header of that request, never in a URL or a body. It is not stored anywhere else. Wherever the
  browser says that a service lacks its key it is looked up too, and nothing of it is kept.
- It goes to the address of its own service only. An address is `https`, or plain `http` to a loopback host;
  there is no way to make one that is neither (`Endpoint`), and the native fetcher refuses it again. A
  redirect is not followed, to another origin or within the same: it is an error.
- The requests go through a fetcher with no cookie jar, on connections of their own.
- No `Debug` output, error, document or devtools entry holds a key. A service can write the key it got, or a
  part of one it did not take, so it is taken out before anything else has the text. In an answer an
  ellipsis stands for each place where all of the key is, also with characters between its own that nobody
  sees or that only set it in another type, and what came last waits while the key can begin with it. A part
  of the key stays, for it could be of any word, and so does one that a service writes in another form, as
  backwards or in Base64: the browser cannot know it for the key. What a service says with a 401 is not kept
  at all, and of any other error a word with four characters of the key running is left out, after the
  characters that nobody sees.
- The address of a service that the user sets can have a password or a key in it too. When it cannot be used,
  what is printed names its site at the most (`ConfigError`).
- A guest module cannot read it: it has no access to the host's environment.

**What goes to a service.**

- From the composer and the address field only what the user typed goes; from a badge the words of a search,
  or the first question of a conversation with the passage it is about. A web search gets the words in the
  address of its results, which open as any page does, with the cookies of that site. A question typed in a
  conversation goes with everything asked and answered there before, with the passage that waits there, and
  with the text of the squares beside it whose chips say that they go along.
- Over the internet nothing of an open page goes that the user did not pick for that conversation: whole,
  with its chip, or a passage of it, which they selected and asked about. The rule is applied when a square
  is read and again when the request is made (`Tabs::ask`), and goes by the address the request goes to. A
  pick is of the page that was there, and not of what the square shows later. A conversation that was told
  of a page that is not picked does not go either. What is picked goes with all its text, also what is not on
  screen and what only this user may see, from its beginning up to a bound.
- To a service on this computer the text of each other square on screen goes with a question that is typed
  in its conversation, unless the user leaves that square out. The one asked when they name none is such a
  service, unless they configured another.
- A passage the user selected and asks about is picked by that, for every service and by itself: it goes
  though the chip of its page is off, over the internet or on this computer, and nothing else of the page
  goes with it. Only a lock keeps it back.
- A service that is told of a page gets its host and path as its title, never what the page calls itself,
  and its address without the query and the fragment: they can hold what signs the user in.
- A page can have text that the user does not see and that tells the service something. What the page does not
  draw (what is closed, what stands for an image) is not read, nor text of no size, or in a box of none. The
  characters that show nothing (such as those that turn a text round or fill the place of a letter) and
  control characters that are no white space are taken out of what a service is told: a page's text, its
  address, a passage, the user's own question, which they may have pasted, the answers that are compared, and
  what goes to a web search, also from the address of the results of another. A joiner stays between two
  characters of a script that is written with them, or of a sign made of several, and nowhere else. What a
  page draws where the user does not look, or in the colour of what is behind it, is read.
- What went to a service is with that service: no lock, no chip and no closed square takes it back. It stays
  in the conversation, which sends it again with each question. A line below the field says so, with the
  page, when nothing of that goes along any more. A new conversation has none of it. Of what is said in a
  conversation the browser writes the first question to the disk, in clear, unless a locked tab was told of in
  it ([What was open](#what-was-open)): no answer, no later question, and nothing that went with one. What was
  said in it goes with its tab, but for what another conversation was told of it.

**The lock.**

- A locked square is never read. The rule is where the text is taken (`ScreenSquareSource`), before the
  function that gives the text is called, and holds for what goes with a question, for a passage the user
  selected and for the comparison of answers. Nothing of it goes to a web search either.
- A conversation shows some of what it was told of other squares, and its answers can say any of it. So it
  is locked for as long as one of those is, wherever that one is and also once it was closed
  (`Desks::is_locked`), and so is a conversation that was told of it in turn: no other service gets anything
  new of them, and their answers are compared with none.
- Text that was read for a question before the square was locked stays in that conversation, and its own
  service gets it again with each later question. So what the browser says of a locked square is that nothing
  new of it goes elsewhere. A service that is not known to have it does not get it any
  more, as when the question waited for a key or its request failed: neither that question nor a later one
  is asked then (`AskRefused::Locked`). That a service is not known to have it does not say that it has not,
  and nor does the browser: where a request went out the chip says that the service may have it (`Has`).
- A passage that waits for a question stays where it waits once its square is locked, and the question goes
  without it.
- Of a locked square, and of a conversation that was told of one, nothing goes from its badge either: not
  the words of a search to another search, nor a question to another service (`Tabs::go_elsewhere`).
- The results of a search for a selected passage have its words in their address and in their text. So they are
  off limits while the square of the passage is locked, or one that its conversation was told of: their words go
  to no other search, and nothing new of their text goes with a question. That holds for whatever the tab
  shows of the search's site, or of one that the search led on to (`Tabs::is_off_limits`), back and forward
  too, and after a [start](#what-was-open), until the user types a search of their own there; and for the
  results for that passage in any other tab, of whatever search and however the user came there. The search
  that was asked has the passage by then. A page of another site that was found with the words is not locked
  for them.
- Where a link leads can say what the square held. So another square that a link of a locked one opens in is
  locked too, before anything loads there (`Tabs::follow`).
- In a conversation that the user locked itself they go on asking: its service said and heard all of it.
- A square that the user has a conversation leave out counts there as a locked one does, for its text as a
  whole: so does another conversation that was told of it, and a question that waits with it is not asked.
  It is for that one conversation, and those opened from it to go on.

**Answers that are compared.** The browser compares them on this computer. A service that is asked to gets
those answers, the question and the passage they are about, if any. An answer can say what a page said that
its service was told of, and a service on this computer is told of pages the user did not pick. So where the
comparing service is over the internet, the line beside its button names those pages and conversations,
three at the most and how many more, with those that are called the same counted: "The answer of Local can
quote shop.test/orders." (`Tabs::to_compare`). What counts is what went with the question that is answered,
also as a passage or through another conversation; not named is what the user picked for a conversation over
the internet that is compared too. The press on the button is the pick. It sends what the line says or
nothing: when another answer or another page is among that by then, nobody is asked (`Tabs::ask_to_compare`).
Nor is anybody where one of the answers was told of a square that one of these conversations leaves out.

**What comes back** is as little trusted as a page.

- A page's text can tell a service to do something. All of it, a passage the user selected too, goes between
  marks that occur nowhere else in what is sent with it, called data and not the user's words; the browser
  puts nothing of a page in the question outside them (`AiPrompt`). The same holds for the answers that go
  to a service to be compared. **This does not stop every service from following it**, so an answer is only
  ever text: nothing the browser does is started by one.
- An image in an answer is not loaded, as its URL could tell another site what the service was told: it is a
  link the user can follow. HTML is text.
- A link leads only to an absolute address the browser opens. Even the name of its host can say something, so
  nothing is fetched or connected ahead for it (`Tabs::may_go`), and the window shows where it leads, whatever
  the answer calls it, before the user follows it. A press on one whose address did not show opens nothing and
  has it shown, also when the service changed it under the pointer. It opens in a square of its own, as a link
  on another site's page does: without `SameSite=Strict` cookies.
- An answer is read within bounds: one event, one answer, how deep its Markdown nests.
- What a service says of an error is on one short line in the developer tools of its tab. What the user is
  told beside a conversation is in the browser's own words, which go by the kind of the error
  (`Standing::says`), so no service can put a sentence there. In the document the browser says only who
  answers a question. Each question, a long one too, begins with a heading of a level that no heading of an
  answer has, so an answer cannot show one that the user did not ask, nor who answers it.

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

WGSL a page's scene carries passes a gate before it reaches the driver: a bounded text scan, a
parse and validation by naga (on a separate thread natively, with panics caught), a fixed
interface, and a static per-invocation cost bound (only constant-bound loops). glTF files are
read by rweb's own checked model under `GltfLimits` (sizes, counts, image dimensions), images
decoded one at a time. Every GPU object is charged to its origin's quota before it is created,
and a tab's account is closed and released when the tab closes.

## The server

The server sends clients no source: a guest module, a page's data, HTML or Markdown. What keeps
an app's server-only code out of the guest module is how the module is built
([`SERVER.md`](SERVER.md), section 3): the app's client build has no `ssr` feature, so server
function bodies are replaced by calls and items behind `#[cfg(feature = "ssr")]` are not
compiled; the module is compiled from a separate guest crate that depends on the app without
`ssr`; and what the pages' code does not reach is dropped as dead code. Tests scan what clients
receive from the example (its page streams, HTML and Markdown answers and error pages, the guest
modules, the `409` answers) and every guest module of the workspace for the server-only text
listed for it. Server
function arguments are decoded under depth and size limits, and the schema is checked before
the body is read.

**The server's first frame** of an interactive page ([`PROTOCOL.md`](PROTOCOL.md), section 4.8)
is the page's code run natively on the server, once, through the same adapter the guest build
compiles. It may use the loader's result (the props the client also gets) and the route values:
it runs no task, so no server function, fetch or store use happens, and the capabilities it asks
for are inert handles that refuse every use. A render that panics is caught; the page loads
without a frame, the server logs that it failed (once per route), and the panic's message goes
where the process's panic hook puts it (standard error by default), never to the client. A
frame-only request runs the loader and this render and nothing else.

**The server's render of a document or 3D page** (a page-data stream, a frame-only answer,
HTML and Markdown) is the page's function called natively, once, with the loader's result and
the route values (percent-decoded and parsed as the page's parameters take them). That function
is synchronous and returns a value, so it cannot start a task or call a server function, and the
capabilities it is given are inert. A route value that does not parse is a `404` for HTML and
Markdown; a render failure is a stream of a `SERVER_ERROR` `500` alone for a page-data client; a
panic is caught and logged once per route, and its detail never reaches the client.

**A document page in parts** ([`PROTOCOL.md`](PROTOCOL.md), section 4.12) is as hostile in its last
frame as in its first. A client reads each one with the same bounds and holds the whole page to
`rweb_view::Limits::CONTENT` (nodes, text, how deep lists and quotes go, the rows and columns of a
table; no templates, so a frame stands for no more than its bytes say), not each frame. A frame
after the first may only append new blocks to the page: one that changes, moves or removes what is
there, or adds nothing, ends the page. The stream limit ends a stream that never does, and the tab's
memory bound is checked after every part. Links and pictures of such a page are held to the rules of
any document's. On the server a part is made when the connection takes it, so a client that reads
slowly holds one part, and the document, and no more.

**Escaping in the server's HTML** is the serializer's job: every value lands in one of two
positions, element text or a double-quoted attribute value, each escaped by one function
(`rweb_view::html::escape_text`, `escape_attribute`), which the document HTML and an interactive
page's first frame both use. Tag and attribute names come only from fixed lists; inline style is
only the declarations `rweb_view::html::css` writes from typed properties (lengths in pixels,
colors in hex), never page text. Tests feed hostile text, ids, labels and style strings and
check that nothing the page wrote becomes markup.

## Not defended against

- **Timing and side channels**: no constant-time guarantees are made, and GPU timing is not
  hidden.
- **Denial of service by a server**: a hostile server can send slow or useless pages; limits keep
  the browser responsive and bounded, but the page itself is lost.
- **Denial of service on a server that drives pages**: every load makes an instance, so one
  client can fill the table, and the oldest idle pages of others give way. The table does not count
  by client or address; a server open to anyone puts a rate limit in front of it. Every page
  shares one thread, so a page or server function that computes for long, or blocks, holds up the
  others; there is no time limit on a step of the app's own code. What a page keeps in its own
  state is not measured.
- **A stolen token together with the user's cookies**: whoever has both is the user, as with any
  session.
- **Phishing by content**: a page can show any text, including another site's name, inside its
  own page area. The origin in the URL bar is the only identity rweb vouches for.
- **The host**: a compromised machine, driver bugs below the shader gate, or a malicious
  embedder. The embedder is trusted.
- **Persistence**: grants, cookies and the key-value store are in memory only. The kept guest
  modules on disk hold public code (what servers sent) and are not encrypted at rest. Nor is the file of
  how the window was left, which names no page, nor that of [what was open](#what-was-open), which has the
  addresses of every open tab. Of the last ten tabs closed the window keeps, in memory
  only, the addresses they went to and where each page was scrolled: whoever is at the browser can have
  them again. Nothing else reads that, and nothing of a page that ran is in it. A tab that was locked
  comes back locked, before anything of it loads.
- **Server-only code an interactive page reaches**: nothing analyses the app's code. Anything a
  page's code reaches (a constant, a helper, a table) is compiled into the guest module, and a
  guest crate that turns the app's `ssr` feature on, directly or through another dependency,
  compiles server function bodies into it. Neither is refused: the build tool does not check
  which features the build has, and the scans look only for the text listed for each guest
  crate of this workspace. An app outside it has no such scan unless it writes one.
- **What the server's renders read**: a document or 3D page's function and an interactive page's
  first frame run in the server build, where everything behind `#[cfg(feature = "ssr")]`
  exists. A page that reads server state there (a static, a file, the environment, a value only
  that build has) puts it in what every client receives. Nothing checks this; the example's
  tests only check that its first frames are, byte for byte, its guest's first snapshots.
- **A module from another build of the app, past what the build identity covers**: the
  server refuses a module that does not carry the build identity of the pages it serves
  ([`SERVER.md`](SERVER.md), section 2), so a server binary rebuilt from changed app source does
  not start with a module built before the change. The identity covers the source of the crate
  the pages are declared in (its `Cargo.toml` and its `src/` folder), not its dependencies: a
  server function or a type an interactive page uses that lives in another crate (another
  crate of the workspace included) can change without changing the identity, and then a module
  whose server function types differ from the server's is served as before this check (its
  pages fail to decode their input or send arguments the server refuses or reads differently,
  and the schema hash, which follows the module, answers no call `409`). Files outside `src/`, a
  build script's output, the compiler and its options, and a page without an identity (one
  described by hand, or a crate compiled without cargo) are not covered either. The identity is
  a check that two builds agree, not a signature: anyone who can write the module file can
  write any identity into it.
- **Cookies across registrable domains**: without the public suffix list, a multi-label public
  suffix (`co.uk`, `github.io`) is not recognised, so `a.co.uk` can set a cookie for `co.uk`
  that `b.co.uk` then receives. Cookies are not separated by port or scheme, as RFC 6265 says:
  two loopback servers on different ports share `localhost`'s cookies. Domain names are not
  converted from Unicode (a non-ASCII `Domain` is refused).
- **Linking a user's connections to one server by watching the network**: a TLS 1.2 session is
  resumed with an identifier or ticket sent in the clear, and more than once, so whoever watches
  the network can tell that two connections come from the same client, even from two places. A
  TLS 1.3 ticket is offered once.
- **Connections to the user's own machine or network**: a link may name any host, and resting
  the pointer on it opens a connection there, as following it would, without a request. The page
  is not told how it went.
- **Platforms not tested**: the native fetcher, the disk cache and the browser are tested on
  macOS only; Linux, Windows and Android are not verified.
- **The web shell** inherits the hosting browser's security model; it adds the guest contract's
  checks and limits where the web lets it (above: not the feature set, memory growth during a
  call or table growth), but the hosting page's other scripts are outside rweb's control. It
  has been run only in Chrome.
