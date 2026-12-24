# rweb on the web

Every rweb page is complete HTML (`docs/PROTOCOL.md` section 3.2). In an ordinary browser, the
**wasm shell** (`apps/rweb-wasm-shell`) makes an interactive page interactive: a small host
that runs the page's **guest module** (`docs/GUEST.md`) with the browser's own WebAssembly, in
a dedicated worker, or, for a page whose logic stays on its server, exchanges events with that
server; and that applies the view batches either hands back to the DOM the server wrote. A
server opts in by serving the shell's files (it serves an app with interactive pages only with
a guest module for each of them, or driving them itself); without the shell's files, or with scripting
off, the HTML is the page.

```text
cargo run -p rweb-guest-build -- rweb-example-orders-guest
cargo run -p rweb-guest-build -- rweb-example-orders-fulfillment-guest
cargo build -p rweb-wasm-shell --target wasm32-unknown-unknown --profile shell
cargo run -p rweb-shell-build -- \
    target/wasm32-unknown-unknown/shell/rweb_wasm_shell.wasm target/rweb-shell
RWEB_SHELL_DIR=target/rweb-shell cargo run -p rweb-example-orders
# then open http://127.0.0.1:3000/orders/1/actions, /orders/1/delivery (a form),
# /orders/1/about (text, links and a picture), /orders/1/shipping (a menu, a dialog and timers) or
# /archive (a long list)
# with RWEB_SERVER_DRIVEN=1 too, they all run on the server: no module goes out for them
```

In a server of your own: `ServerConfig::default().with_shell(ShellAssets::from_dir(dir)?)` and
`.with_guest(GuestModule::from_path(file, &bundle)?)`, once for each module (`docs/SERVER.md`). In
one written in TypeScript, whose pages with logic run on the server: `new Site(pages, { shell:
ShellAssets.fromDir(dir) })` ([`sdk/typescript`](../sdk/typescript/README.md)).

## Which pages load it

The server puts the shell on a page only when the shell would run there: an interactive page
whose route the guest module serves, or that the server drives, with its first frame in
`<main>` when the server rendered one (`docs/PROTOCOL.md` section 4.8). Everything else loads
no script at all:

| Page | What the browser gets |
|---|---|
| Interactive, with a guest module for its route | The first frame in `<main>`; the head preloads the guest module and the shell; the shell takes the page over. A page with no first frame (its render failed, or it has no Rust body, as `examples/zig-guest`) has the document HTML in `<main>` until the guest's first snapshot replaces it. |
| Interactive, no guest module | Not served by the reference server, which does not start while an interactive page has no module. Another server's such page is the first frame, with no script; its links work, its buttons do nothing. |
| Interactive, driven by its server | The first frame in `<main>`; the head preloads the shell, and no module; the shell takes the page over and exchanges its events with the server ("A page driven by its server", below). |
| Document | The document, no script. |
| 3D scene | The server's HTML, no script (the shell does not draw scenes): the page's props described, or, from a server in TypeScript, the words the page has for its scene. |
| Error page | The server's HTML, no script. |

The rweb browser asks for frame streams instead (`docs/PROTOCOL.md` section 4.3) and runs the
same guest modules. The shell starts from the page's HTML and its boot data (below), and reads a
frame stream only of a page its server drives: a stream it cannot read, one of another protocol
major (`docs/PROTOCOL.md` section 6) among them, leaves the server's HTML with a notice. Boot
data it cannot read, from any server, keeps the server's HTML.

## How a page starts

What follows is a page a guest runs; where a page driven by its server differs, the next
section says so.

1. The head preloads the guest module (`<link rel="preload" href="/_rweb/guest/<hash>"
   as="fetch" type="application/wasm" crossorigin>`), then the shell's glue and module, then
   loads `/_rweb/shell/<hash>/boot.js` as a module script. That is every request the shell
   needs: nothing it loads is discovered later, so none waits for the loader to run.
2. `boot.js` (hand-written, `apps/rweb-wasm-shell/js/boot.js`) runs once the document is
   parsed. Before the shell's own module is in, it:
   - listens for clicks, Enter and Space on `<main>`'s buttons (elements with
     `data-rweb-node` and `role="button"`) and keeps the first 64 node ids, counting the rest
     (a click on a link inside such an element is the browser's, and is left to it);
   - starts the guest's worker from its own text: the source of `js/worker.js` is written into
     the served `boot.js` when the shell is built, and the worker starts from a `blob:` URL,
     with no request;
   - starts compiling the guest module with `WebAssembly.compileStreaming(fetch(url))`, which
     compiles as the bytes arrive, on the preload's response, and keeps the bytes too (a clone
     of the same response, read once);
   - then instantiates the shell's module and calls its `boot` with the worker, the compile
     function and the clicks it kept; every later click goes to the shell.

   On a page its server drives there is no worker and nothing to compile: it asks for the page's
   stream instead, its frames plain and of the level of the view vocabulary the shell reads, and hands
   that to `boot`.
3. The shell reads `<script id="rweb-boot">` and checks it as hostile input (`boot::BootData`):
   at most 8 MiB, exactly the expected fields, a route that parses and matches the location's
   path, only known capability bits, canonical unpadded base64url for the frame and the input,
   a module hash of 64 lowercase hex digits, a module size from 1 byte to the module limit, the
   contract level this shell speaks and a vocabulary level it reads. Anything else keeps the
   server's HTML, untouched, and fetches nothing.
4. The frame is **adopted**: the shell decodes the snapshot the boot data carries into a tree
   (within the view format's limits) and walks `<main>` beside it. When every element has the
   node id, child count and text the tree says, the shell takes those DOM nodes over as they
   are, by node id; nothing is built or replaced, so the page keeps what the reader sees,
   focus and selection. (An empty text is in no HTML; the shell makes that text node, which
   shows nothing.) What the user already typed, checked, chose or focused in the page's
   controls is read from the elements and kept ("Controls in the DOM" below). When they differ (a script or extension changed the page, or the
   parser merged two texts), the shell builds `<main>` again from the frame, in one task, so
   no empty `<main>` is ever painted.
5. The guest compiles and starts (`docs/GUEST.md`, section 5) with the boot data's input. The
   clicks made meanwhile wait (at most 64; more are dropped, counted). When `rweb_start`
   returns, its snapshot is compared with the frame, byte for byte as the view format encodes
   them, as the rweb browser does:
   - **the same**: nothing is redrawn, and the clicks that waited are delivered once each, in
     order;
   - **different**: the guest's snapshot replaces the frame, and the clicks that waited are
     dropped (they were made on another page) and counted.
   Either way the shell sets `performance.mark("rweb-interactive")`.
6. From then on, each click on a button goes to the guest as an event record; its batches are
   applied to the tree and replayed on the DOM; its requests are carried out (below).

The shell's life is one value (`shell::ShellState`: idle, kept, waiting, running, stopped,
reloading, unkept, leaving, left) moved in one place (`ShellState::apply`); the guest's own life is the
contract's (`rweb_host::guest::GuestState`), moved by the same driver the rweb browser uses
(`rweb_host::guest::GuestDriver`). Every failure ends in a state with the page still usable:

| What happens | What the page shows |
|---|---|
| No boot data, or boot data that does not check | The server's HTML, untouched. |
| The module cannot be fetched, compiled or does not keep the contract's interface | The server's HTML, with a notice ("This page could not start: …"). Its buttons do nothing, but for disclosures ("Behaviours in the DOM" below). |
| The guest stops before its first snapshot (time, memory, a trap, bad output) | The same. |
| The guest stops later | Its last good frame, with a notice ("This page stopped: …"). |
| A patch the view reader refuses | The last good frame, with the reader's banner; the guest is asked for a snapshot. |
| A server function answers `stale` | The page is loaded again, once per module per browser tab session, with what the user had entered ("What the user entered", below); after that, a notice that the page is out of date. |
| The user submits a form that is larger than a submit may be, or types more than an input takes | A notice that says so ("This form was not sent: …"), until the page takes something the user does. Nothing is sent, and a text that was not taken goes back to what it was. |
| The guest asks to navigate | A full page load of the target once the call that asked returns. |

A notice is a `<div class="rweb-notice" role="status">` put before `<main>`; when there are two
things to say, it says both. The classes are there for the site's own CSS. The shell adds no
stylesheet: the one a page with a view tree needs (`docs/VIEW.md`, section 13) is in the server's
HTML, a few rules that are the same for every page.

## A page driven by its server

The page's logic runs on the server (`docs/PROTOCOL.md`, section 11): the shell sends the
page's events up and draws what comes back. No module and no worker are asked for: the head
names none, the boot data says `"runs":"server"` in place of a guest, and a load's requests are
the HTML, the shell's files and the page's frame stream, one of each.

How such a page is driven is defined once for every client, in `rweb_host::server_page`: the
requests and their numbers, one of them on its way at a time, a lost answer asked for once more,
what an answer may hold, its bounds, and when the page is over. The rweb browser and the shell
both call it. The page's instance on the server is a guest to them like any other, whose calls
are carried by requests, so its output meets the same reader, limits and grants, its events wait
in the same bounded queue, and a request the web cannot carry out (below) is answered
`unsupported`. The shell supplies the requests (`fetch`), a response's body as it arrives, a
timer, a later task of the browser, and the DOM.

1. The HTML starts nothing on the server and carries no name of an instance, so a reader who
   only looks at it, and a cache that keeps it, cost the server nothing.
2. The shell adopts the first frame as above; what the user does then waits.
3. The page is asked for at the location's own address, as a frame stream. That request makes the
   page's instance, and the stream brings the page's grants, the instance's first frame and its
   name. The loader makes it as soon as it runs, while the shell's module is still on its way, and
   the shell takes its answer over ("One instance for each view", below). The stream's first frame is compared with the one adopted, as a guest's first snapshot
   is: normally they are the same and nothing is redrawn, and then the page is live and the
   clicks that waited go up in the first events request, in order. The stream's frames are asked for
   plain (`docs/PROTOCOL.md`, section 4.11): what compresses them is the response's
   content coding, which the browser undoes, so the shell carries no decompressor.
4. Each events request is a `POST` to `/_rweb/page` on the page's origin with its cookies. Its
   answer is read as it arrives. Requests of this kind are never answered from the browser's
   cache, and a redirect is a failure, not followed.
5. For a page that changes by itself, the shell leaves one request with the server while the page is
   shown (`document.visibilityState`), and draws what its answer brings (`docs/PROTOCOL.md`, section
   11.9). It is an ordinary `fetch`: no socket, no event stream, and a content security policy that
   allows the events allows it.

**A long answer.** What a turn of an answer is, the driver says (`docs/RUNTIME.md`, "Server-driven
pages"): an output that draws or asks for something, or so many bytes read. A browser draws, and tells
a page what the user did, only between two tasks, and what waits for a promise goes on before the task
that keeps it is over; a part of a response that is there already comes with such a promise. So
between two turns the shell waits for a later task, however the answer came (`Platform::next_task`,
used in one place, `src/turns.rs`), and only there: an answer of one turn, a held request's too, is
shown, and the page asks for the next, in the task that brought it, and the first frame is drawn when it
always was. How long the page takes to show an answer is no time of its server's: the time bound counts
again after each output that took a turn.

What the user does between two turns waits, as while any answer is on its way, and goes up in order
with the next request. A page that is left takes nothing more of the answer: no output of it is drawn,
and nothing it asks for is carried out. A refused patch is no turn, so the whole view that makes it
good, when it follows in the same answer, is shown in the task that took the patch, unless that view is
longer than what is read in a turn: then a task may end before it is whole, and the page stays as it was
until it is. (A held request's answer is given up at such a patch, and the page asks for the view.)

The later task is a message the page sends itself (`MessageChannel`). A browser draws no frame of a tab
behind another (`requestAnimationFrame`) and lets its timers wait, but delivers messages in it as ever,
so an answer goes on there too.

| What happens | What the page shows |
|---|---|
| The stream cannot be fetched, is not one, holds an error or another page, or is not in within the time bound | The server's HTML, with a notice ("This page could not start: …"). |
| The server knows no plain frames, and sends its first frame compressed | The same; the server is told that the instance its stream names is left. |
| An answer is lost or late | Nothing yet: it is asked for once more under the same number, and the server does not apply its events twice. Lost again, the page stops at its last frame, with a notice. |
| The answer to a request left with the server is lost | Nothing: it is asked for again, with pauses that grow to 30 seconds. The page goes on taking input, and what it missed comes with the next answer. |
| The tab is hidden, or shown again | No new request is left with the server; the page catches up once it is shown. |
| An answer is malformed, too large, or asks for what the page was not granted | Its last good frame, with a notice. |
| A batch in it the view reader refuses | The last good frame; a whole frame is asked for. |
| The server ended the page, or refuses the user | Its last frame, with a notice. |
| The server no longer has the page (`410`: it restarted, or the page was idle too long) | The page is loaded again, once, and the new one says that it was started again, and holds what the user had entered in the old one. When the server does not have that one either, it stays, not interactive, with a notice. |
| The user leaves the page | The server is told, best effort (a `keepalive` request as the browser hides the page); one that is not told lets the page go after its idle bound. Shown again from the browser's memory, the page is loaded again, with what the user had entered. |

"Once" is once per navigation: the page that is loaded again finds word of it in the state of its
entry in the tab's history and takes it away, so a later load by the user starts anew. When a
browser keeps no such word the page is not loaded again at all, since a second time could not be
told from the first.

**What the user entered** outlives the document. The shell loads a page again for three reasons: its
server lost it, it was left and is shown again from the browser's memory (where nothing runs it any
more, and its form is as the user left it), or a guest's code is older than its server's. Each time
the page that comes is a new document, whose form Chrome leaves empty. So the page that goes leaves
word for it (`again::Handover`):

- what it holds is why the page is loaded again, the address, where the page is scrolled to ("Where
  the page was", below), and what the user entered (`Controls::entered`: the controls they changed,
  in their forms, with what each shows, and the text an input method still holds), at most 1 MiB of
  it. It is the state of the page's entry in the tab's history (`history.state`), written at once and
  right before the load, and never when the page is left in any other way;
- the page that comes takes it away as its shell starts, whatever becomes of it, and the loader does
  when no shell can. The shell uses it when the address is its own, and reads it as anything that
  comes from outside: its size, its form, its lengths, and the snapshot in it within the view
  format's limits. Anything else is a line in the console;
- it goes with that one visit: no other page finds it, and no other visit to the address. When the
  load fails, or is led to another address (a sign-in, say), Chrome clears it.
  When the address answers with a page that has no shell, it is there for the same load made again:
  the user presses reload, or comes back by the history;
- each value goes to the control of the new page with the same form, kind and name
  (`Controls::restarted_from`, the rule the rweb browser follows: `docs/VIEW.md`, section 14, "A
  page started again"), before the page is live, and the page hears of it as of anything typed
  before it ran. A page with no first frame in its HTML gets it with its guest's first one. What the
  user did in the new page by then is newer, and stays;
- what has no place in the new page is said in its notice, with its name and its value, in the words
  the rweb browser uses. When all of it has one, a page its server lost says only that it was started
  again, and the others say nothing. No click and no submit is sent again.

What the user opened or closed (a disclosure) goes along in the same word, and stays so in the new
page. It is nothing they entered: no notice speaks of it.

**Where the page was** goes along in that word as well (`lists::Place`). The browser puts a page that
is loaded again where it was by itself, but only as far down as the page holds content by then: not
far down a long list, whose rows come when they are asked for, and in no scroll container. So the
page that goes says, of the window and of each scroll container that is scrolled:

- which row of which list is at its top, or that the list's end is above it, and how far below the
  top of that. The heights of rows the new page has not seen are the list's estimate, so a number of
  pixels would show other rows. For the window without a list there is nothing to say;
- for a container without a list at its top, how far it is scrolled; and for each, how far sideways.

Containers and lists are told by their `key`; one without a key only when the page has no other
without. The new page scrolls to that row as soon as it has the list, with room for its rows, asks
for the rows there, and scrolls to the same place in the row once it has that, and with it its height.
In a list that got shorter it goes to the end. It waits while the browser scrolls, goes back to the
row if the browser moves the window before the page is loaded, and gives the places up as soon as the
user presses a key or a button, touches the page or turns the wheel: they went on from where they saw
it. At most 64 places and 16 KiB go along, and lengths out of a page's range are refused.

A page that cannot leave word (the browser does not keep it, or there is too much of it) is
not loaded again when the user had entered something: it stays, not interactive, with everything in
view but what they closed, which they can still open, and a notice asks the user to copy it. When
they had only opened, closed or scrolled something, it is loaded again without. A page whose guest is out of date goes on running.

Three things are lost all the same: what the user entered, when the load fails or is led to another
address; what they entered in a page they left and go back to, when the browser did not keep that page
in its memory; and what the page wrote in a control the user never touched, which is the new page's to
say. Of the second the shell has left no word, and the browser puts back what it saved of the form by
itself, which may be nothing. Chrome may give up a page that draws just as it is left with the focus in
a text input, and gives up any when memory is short.

**One instance for each view.** The request for the stream costs the server an instance, so a page
view makes it once, and one holder at a time answers for what it makes: the loader, until it hands
the request to the shell; the shell from then on. A holder with no use for it gives it up, and the
server is told that the instance is left, at once or as soon as the stream has named it: the shell
could not be loaded or started, the page stays the server's HTML, or the user went away first. A
page left before the answer is in drops the request, and a server that cannot send the rest of a
stream ends the instance itself. One case is left to the server's idle bound: the browser goes away
when the whole answer is on its way and none of it was read. Nothing is asked for by the page's
head, although the browser would then ask sooner: a preload is fetched with scripting off too,
which would cost an instance for each reader who only has the HTML, and it cannot say which
representation it wants. So the HTML starts nothing, and a visit without scripts makes no instance.
On a first visit the request therefore waits until the loader and the glue are in, which later ones
have in the browser's cache. A script written into the HTML would not have to wait, but a site whose
policy is the one below would block it; the HTML has none.

**Forms** go by the rules of every client (`docs/VIEW.md`, section 14; "Controls in the DOM",
below), with the server one answer behind. What the user types while an answer is on its way
stays as typed; of each input the newest text goes up, once, with the next request; and no request
is larger than every server takes, so what does not fit goes with the one after it.

Not here: what the server draws without an event of the page (section 11 of the protocol has no
such thing), and a page that goes on while the browser is offline: its events are lost with
their second try. Such pages have been run only in Chrome; other browsers are not verified.

## The worker

The guest runs in a dedicated worker (`apps/rweb-wasm-shell/js/worker.js`, hand-written, the one
source of it; `tools/rweb-shell-build` writes it into the served loader as a string), so a
guest that never returns cannot block the page. The worker holds one instance and runs one call
at a time; the shell sends:

| Message | Answer |
|---|---|
| `{t: "init", module, max}`: the compiled `WebAssembly.Module`, and the output limit | `{t: "ready", memory}` once `new WebAssembly.Instance` made the instance (its memory's size in bytes), or `{t: "failed", message}` |
| `{t: "call", export, input}`: `rweb_start` or `rweb_input`, and the input bytes (transferred) | `{t: "done", code, message, over, output, memory}`: the export's return value, why it failed (`null` when it did not), whether it failed for output past `max`, the output bytes (transferred), and the memory's size after the call |

The worker calls `rweb_alloc(len)`, checks the buffer lies in memory, copies the input and
calls the export. `rweb.output` copies each range out at once, checking it lies in memory, that
a call is running and that the output stays within `max`; anything else throws into the guest,
which traps it. The shell sets a timer of the page's time per call around `init` and every
`call`: when it fires first, the shell ends the worker (`terminate`), which stops the guest
wherever it is, and the guest stops with `budget`. A call that failed also ends the worker.
The worker is the shell's own code; what the guest controls reaches the shell only as the
bytes and numbers above, each checked against its limit.

A guest never runs on the page's own thread, and one call has one output, which its `done` message
brings: the message is a task of its own, so the browser has its thread between two outputs of a guest
however many calls follow each other. Nothing else is needed for that ("A long answer", above, is for a
server's answer, which holds many outputs).

## Limits on the web

For a page driven by its server the limits are those of the rules both clients share
(`docs/RUNTIME.md`, "Server-driven pages"); the shell adds none. For a guest it runs, the web
host keeps the contract's limits (`GuestLimits::DEFAULT`, `docs/GUEST.md` section 6)
with the browser's means; where the browser cannot do what Wasmtime does, it says so here and
in `docs/GUEST.md`:

| Limit | How the web host keeps it |
|---|---|
| module size | the boot data's size is checked against the limit before anything is fetched, and the bytes against the boot data's size |
| the module's identity | its address is its BLAKE3 hash; the shell does **not** hash the bytes again (`docs/SECURITY.md`) |
| WebAssembly features | the browser's compiler decides; it accepts features outside the contract's set (SIMD, threads' atomics without shared memory, tail calls, and others). The server or the build tool is where conformance is checked |
| imports, exports, signatures | read from the module's bytes (`rweb_host::module::read_interface`; the browser's API has no signatures) and checked as the native engine checks them |
| one memory, at most 4 tables, at most 100,000 initial table elements | read from the bytes, before instantiating |
| time per call | a timer per call; the worker is ended when it fires first. A busy or throttled page may fire it late, never early |
| linear memory | the declared initial size before instantiating; the size after each call. A guest may grow past the limit **during** a call (up to what the browser allows) before it is stopped |
| table elements | the initial count only: `table.grow` is not bounded on the web |
| output of one call | the worker, while the guest calls `output`, and the host again |
| requests, requests in flight, queued events, log lines | the host, as on every host |
| one call's input | the host, before the call |
| modules compiling at once | one page compiles one module |

## Requests

What the guest asks (`docs/GUEST.md`, section 4), on the web, wherever the guest runs. The capability is the one the
request needs; the shell grants those the boot data lists (the server's choice for the page)
and shows no prompt. A request without its capability stops the guest (`ungranted`), as on
every host.

| Command | Capability | On the web |
|---|---|---|
| `call` (a server function) | none | `POST` to the function's path on the page's origin with its schema hash, as the client runtime sends it; a `409` (a short plain-text body, the server's schema in `X-Rweb-Schema`) is `stale` |
| `origin get` | `OriginHttp` | `GET` of a path on the page's origin, credentials same-origin; the body as text |
| `cross-origin get` | `CrossOriginHttp` | `unsupported` |
| `store get`, `store set`, `store remove` | `OriginKvStore` | the page's memory, bounded as the client runtime's store; it lasts as long as the page |
| `navigate` | `Navigator` | a full page load (`location.assign`) once the call returns; a path, `https`, or `http` to this machine only |
| `clipboard read`, `clipboard write` | `ClipboardRead`, `ClipboardWrite` | `unsupported` |
| `pick file` | `FilePickerRead` | `unsupported` |
| a command the shell does not know | none | `unsupported` |

Response bodies are bounded as the client runtime bounds them; the answers are the client
runtime's, byte for byte.

## The files and the loader

The module `cargo` builds imports its JavaScript side from a placeholder module,
`__wbindgen_placeholder__`, that no browser can load; the `wasm-bindgen` command normally
rewrites it. The repository does the same without an installed command: `tools/rweb-shell-build`
runs `wasm-bindgen-cli-support` (the library behind the command, pinned to the exact version of
`wasm-bindgen`) with `--target web` semantics, without the name and producers sections, writes
the worker's source into the loader in place of its placeholder (once, as one escaped string
literal; a loader without exactly one placeholder is an error), and writes, as one directory
replaced whole:

| File | What it is |
|---|---|
| `rweb_wasm_shell_bg.wasm` | The shell's module, its imports rewritten. |
| `rweb_wasm_shell.js` | The generated glue (an ES module). |
| `boot.js` | The loader (above), with the worker's source in it. |

Build the shell with the `shell` profile (the workspace's `Cargo.toml`: optimized for size,
link-time optimization, one codegen unit, panics abort after the shell's panic hook logs them),
which is what the server is meant to serve; a `--release` build works too, larger. `wasm-opt`
is not used; running it on `rweb_wasm_shell_bg.wasm` after the tool is optional and safe.

The shell's module holds the host core (`rweb-host`), the view format, the DOM replay and the
glue; no WebAssembly engine or compiler of its own (the browser's compiles the guest), and no
decompressor (the browser's HTTP undoes the content codings).
`cargo tree -p rweb-wasm-shell --target wasm32-unknown-unknown` shows no `wasmtime`,
`cranelift`, `rweb-guest` or zstd crate; the README's
checks and CI keep it so. What a first visit fetches is the HTML, the shell's three files and
the guest module, all named in the head. The server compresses the module and each shell file
once, when it loads them (zstd, kept only where it makes the file smaller), and sends that form
to a browser whose `Accept-Encoding` takes `zstd`; after that every one of them is cached as
immutable. `tools/rweb-bench` counts the bytes of a load.

## What builds for the web

Checked with `cargo check --target wasm32-unknown-unknown`, on Rust 1.100 (the minimum):

| Crate or build | wasm32 | Notes |
|---|---|---|
| `rweb-protocol`, `rweb-sdk`, `rweb-runtime`, `rweb-flow`, `rweb-3d`, `rweb-view`, `rweb-host` | yes | No clock, thread or GPU in their cores. |
| `rweb-runtime --features web` | yes | `web::WebFetcher` over the browser's `fetch`. |
| `rweb-3d --features wgpu` | yes | WebGPU and WebGL 2 back ends; `PresentSurface` draws into a canvas (`docs/THREE_D.md`). |
| `rweb-wasm-shell` (`shell` profile or release) | yes | The shell itself. |
| GPUI through `gpui-kit = "=0.10.0"`, with or without `gpui-fast` | **no** | `gpui-kit` turns on its web platforms' default `multithreaded` feature, which pulls `wasm_thread` 0.3.3, and that crate needs `#![feature(stdarch_wasm_atomic_wait)]`: `error[E0554]: #![feature] may not be used on the stable release channel`. A dependent cannot turn the feature off. |
| `gpui-fast` and `gpui-fast-platform` 0.1.17 directly, without default features | yes | The single-threaded web platform builds. rweb's bridge is generated for `gpui-kit`'s API, so this is not a usable path without changes to `gpui-kit`. |

## Why the shell draws with the DOM

- GPUI for the web does not build with the repository's toolchains (above).
- The DOM is what the page already is: text stays selectable, searchable and readable by
  assistive technology; the browser lays out and scrolls; the HTML the server sent remains the
  page for every reader that does not run the shell, and the shell takes that HTML over
  instead of drawing its own.
- The shell is small and ships no fonts.

The cost: an interactive page shows with the view format's elements and styles (below), not
pixel for pixel as in a GPUI browser.

## Interactive pages in the DOM

The guest's batches are view batches (`docs/VIEW.md`): a snapshot, then patches. The shell
keeps the tree they build (`rweb_host::view::ViewReader`) and a map from node id to DOM node.
Each batch is applied to the tree first, within the format's limits (at most 128 levels, a text
node counting as one, and 20,000 nodes); only a batch the tree accepts is replayed on the DOM
(`dom::replay`), with `createElement`, `createTextNode`, `setAttribute`, `removeAttribute`,
`insertBefore` and `remove` (never markup): elements are created with their final attributes,
existing ones get only the attributes their changed properties affect, a removed subtree's ids
are forgotten, and `<main>` is not replaced, so elements keep their identity, focus and text
selection across batches. A snapshot after the takeover starts from an empty `<main>`, built
and put in within one task.

What each node is is defined once, in the view format's crate (`rweb_view::html`), and the
server writes an interactive page's first frame as HTML with the same definition
(`docs/SERVER.md`): the server's `<main>` is the elements, classes, inline styles and
`data-rweb-node` ids the shell builds from the same frame, which is what lets the shell adopt
it. What each node is (`rweb_view::html::attrs`, re-exported as `dom::attrs`, one function of
its properties):

- a box is a `div` with `class` `rweb-box` (`rweb-error` for a failure shown in place, which
  also has `role="alert"`); text is a text node; an element the shell does not know and has no
  fallback for is a `div` with `class` `rweb-unknown` and `display:contents`, so its children
  stand in its place;
- `.id(..)` is `data-rweb-id`; `.aria_label(..)` is `aria-label`; an element with a click
  handler, with or without an id, gets `role="button"` and `tabindex="0"`; every element has
  `data-rweb-node`, its node id;
- a paragraph is a `<p>`, a heading an `<h1>` to `<h6>`, strong text, emphasis and code are
  `<strong>`, `<em>` and `<code>`, a link is an `<a href>`, in text or around a box, and an image
  an `<img>` with its `src`, `alt`, `width` and `height` (`docs/VIEW.md`, sections 13 and 15);
- the style properties become inline CSS (`rweb_view::html::css`), in pixels, one group per
  property in the format's order: `flow` (`display:flex` with a direction), padding (one
  `padding` when all four sides are equal), `gap`, `grow` (`flex:1 1 0%`), full width and
  height, `align`, `justify`, text size, bold, border width (with `border-style:solid`), corner
  radius, cursor, and the three colors in hex (`#rrggbb`, or `#rrggbbaa` when not opaque). The
  style methods map to those properties as `docs/VIEW.md` section 9 says; anything else is
  left out.

**Links** are the platform's: the browser follows an `<a href>` as it follows one of a document
page, with a full page load (as every link here: "Gaps" below), whether it leads to this site or
another, before the shell is in, while a guest or the page's server runs the page, and with scripts
off. The shell takes no part in it: it listens for no click on a link, prevents none, and tells the
page of none, also when the link is inside a box with a click handler. An `href` was checked where the batch was read, so the
shell checks nothing again.

**Scrolling** is the platform's: a scroll container is a `<div>` with `overflow`, which the
browser scrolls with the wheel, touch and the keyboard, and at its end goes on with what is around
it. The shell takes no part in it, tells the page nothing, and it works with scripts off.

**Long lists** (`docs/VIEW.md`, section 16) are a `<div role="list">` with, for each row the page
holds, a `<div role="listitem">`. Once the shell has the page (`src/lists.rs`), it:

- leaves room for the rows that are not there, as margins of the rows that are and as padding
  below the last, and takes what the list says of them (its `list_rest`) out of sight;
- looks at where each list is once before a frame is drawn, when something was scrolled, resized,
  loaded or changed (`Shell::look`, which the loader calls), and asks the page for the rows it
  needs, by the same rule as the rweb browser;
- keeps the row at the top of the view where it is when rows above it come, go or turn out higher.
  For that the browser's own scroll anchoring is off (`overflow-anchor:none`) in what a list
  scrolls in. While the browser scrolls (a key glides to the end of the page, a finger's momentum
  runs out) the shell scrolls nothing itself: it leaves as much more or less room above the rows
  instead, and puts both right once the browser is done (its `scrollend` event, or, where there is
  none, no scrolling for a moment and until the browser draws next: a page that was busy hears of it
  only then);
- leaves that room before it measures anything of a page a batch changed, or in which the user
  opened or closed something, what is open over it included: a browser that lays the page out
  without it takes the user up to where there is content, and a glide ends halfway.

What a closed disclosure hides ("Behaviours in the DOM" below) is `hidden`, so a list there has no
place in the page: the shell neither measures it nor asks for its rows, and looks at the lists again
when the user opens or closes something. A row that is `hidden` has no height, and the room that is
due above it is the margin of the next one. Where a scroll container that was hidden is scrolled to
when it shows again is up to the browser.

A page the shell loads again is where the one before it was ("Where the page was", above).

Before the shell is in, with scripts off, and when the page stopped, a list is the rows it holds
with no room left for others, and then says how many there are in all and where they are. Going
back to such a page is a new load: where it is scrolled to then is up to the browser.

**Images** are the platform's too: the browser loads an `<img src>` by itself, from wherever the
page says, unlike the rweb browser (`docs/BROWSER.md`). Its box has the size the page says from the
first paint, and keeps it when the image does not come; the `alt` text shows in it as the browser
shows one. The shell makes no request for it.

A change of a heading's level is another element: the shell puts the new one in the old one's place
around the same children, which keep their identity. Every other change to text, a link or an image
is one attribute or one text.

## Controls in the DOM

The controls of the view format (`docs/VIEW.md` section 14) are the platform's own elements,
written the same by the server and the shell (`rweb_view::html::shape`):

| Control | Element |
|---|---|
| form | `<form method="dialog">` |
| text input | `<input type="text">`; what the page wrote is its `value` attribute |
| text area | `<textarea>`; what the page wrote is its text |
| checkbox, switch | a `<label>` around an `<input type="checkbox">` (`role="switch"` for a switch) and its text |
| radio group | a `<div role="radiogroup">` of `<label>`s, each around an `<input type="radio">` and its text |
| select | `<select>` of `<option>`s |
| button | `<button>`: `type="submit"` when it submits its form, `disabled` when disabled or pending, `aria-busy="true"` when pending |

The `<input>` inside a label is part of the label's node: it has no node id of its own, and the
view's children come after it.

**Attributes and live state.** The attributes say what the page wrote. What a control shows is
the element's live state (`value`, `checked`), and one function decides it:
`rweb_view::Controls::shown`, over the state the host core keeps for every client. The shell
sets the live state of every control once when it takes the page over, and after that of the
controls a batch touched, from that function. So a write that came too late, or one to the text
input the user is in, changes the attribute and not what the user sees, and a text input that has
the focus is never set: its text, caret and composition stay the user's.

**Events.** The loader listens on `<main>` and hands the shell `input` (typing), `change`
(checkbox, switch, radio, select), `focusin` and `focusout`, `compositionstart` and
`compositionend`, and Enter in a single-line input, which is a click on the button that submits
its form, if there is one that can be clicked. The browser's own `submit` is always prevented.
Typing during a composition is not reported until it is committed. A change the page's rules
refuse (over its length, a disabled or read-only control), or a toggle or choice made while too
many events wait for the guest, puts the element back to what the control shows.

**Before the guest runs.** The controls work from the first paint, since they are the
browser's. Before the shell's module is in, the elements hold what the user does; the shell
reads it from them when it adopts the frame (if an input method is composing then, it starts once
the text is committed). Until the guest runs, the shell keeps the edits itself and a submit
waits like a click. At the takeover, when the guest's first frame is the one shown, the guest is
told once of each value it asked to be told of, then gets the clicks that waited, so a submit
carries what was typed by then. When the first frame is another one, the page is built again: the
clicks that waited are dropped and the focus is lost, but a control that kept its node id and
element keeps what the user did in it, as after any snapshot, and the guest is told.

**Without scripts** a form shows, and can be typed into, but submitting it does nothing:
`method="dialog"` on a form in no dialog sends nothing and leaves the page where it is. An
action that works without scripts is a later step.

## Behaviours in the DOM

What a page declares and the browser carries out by itself (`docs/VIEW.md`, section 17) is, where
the platform has it, the platform's.

**State styles** are CSS. The server writes what a node declares as custom properties in its
`style`, the shell sets the same when a batch changes them, and the style sheet in the page's head
applies them for `:hover`, `:focus-visible`, `:active` and `:disabled`. They work before the shell is in,
without it and with scripts off, and no script runs for them.

**Disclosures.** A disclosure is a `<button class="rweb-disclosure" type="button">`. The server's HTML
says nothing of what it hides, so without the shell all of it is in sight. When the shell takes the
frame over it sets, on each disclosure, `aria-expanded` and `aria-controls`, on what it toggles the
`id` that one names, and `hidden` where the disclosure is closed: a page that starts with something
closed shows it until then. These are live state, as a control's `value` is: from one function,
`rweb_view::Controls::hidden`, after each click on a disclosure and after each batch. A click on one
is not one of the page's clicks: it does not wait for the guest or the server, needs no room among
the events that wait, and works before the page runs and after it stopped. The page is told of it
when the disclosure's `report` asks, as of a checkbox's change.

**The quiet time** of a text input is the shell's: nothing of it is in the DOM or the HTML. Its
clock is `performance.now()`, and there is one timer, asked for when the first edit waits and again
for what is left when the user typed on meanwhile. What is due is decided where it is for every
reader (`rweb_view::Controls`), and goes to the guest or up to the server as any `value` does. The
page's own timers ([below](#what-a-page-shows-over-itself-and-its-timers)) are on the same clock and
wait for the same timer.

**Keys.** The loader has one `keydown` listener for all the keys a page binds, on the document, first
to see a key. It asks the shell which node a key pressed on the page activates now
(`rweb_view::Controls::shortcut`) and clicks that node's element, so a key does what a click does,
links included, and then stops the event: nothing else is done with the key. A key pressed in
something of the site's own outside `<main>` is not the page's. No page can bind a key that web browsers
have for themselves (the list is the vocabulary's), so none is taken from the browser the page is in.
`secondary-` is command on Apple's systems and control elsewhere. Before the shell is in a key does
nothing. Each node says its key as `aria-keyshortcuts`, and there is no `accesskey`.

## What a page shows over itself, and its timers

A dialog, popover or menu (`docs/VIEW.md`, section 18) is what a disclosure toggles, so all of
"Disclosures" above is true of it: open or closed is the shell's own state, and opening one asks
nothing of the page.

**In the HTML** nothing is open or closed. A dialog is a `<dialog open>` that the style sheet leaves in
the page's flow, and a popover or menu a `<div>`: without the shell, and with scripts off, what they
hold is read where it is declared, in order. The shell hides them when it takes the frame over.

**What the platform does.** An open dialog is shown with `showModal()`: the browser draws it over the
page with a backdrop, makes the rest of the page inert and keeps Tab inside. An open popover or menu
gets `popover="manual"` and `showPopover()`: the browser draws it over everything else, a scroll
container or a list's row around it included. `manual`, because the browser would else close it by
itself by rules of its own: when it closes is one rule for every reader
(`rweb_view::Controls`), so the shell alone opens and closes. When the browser closes a dialog all the
same (a gesture for "back"), the shell hears the `close` event and takes it for Escape: the dialog is
closed, or, if it must be answered, shown again. A press on the backdrop is kept from the browser, which
would take the focus from what has it in the dialog.

**Without them.** A browser without `showModal` shows the dialog where it is in the page, and one
without the popover attribute has it placed by its style (`position: fixed` and a `z-index`), where a
container that cuts what it holds may cut it too. What a press, a key or a click does is the same,
since that is the shell's.

**Its place** is worked out from what the browser laid out (`rweb_view::overlay::place`: the side
asked for, the other one when there is no room, moved along to stay in the window), before a frame is
drawn: when it opens, after a batch, and as the user scrolls or the window's size changes. One whose
anchor is scrolled out of sight closes. No CSS anchor positioning is used: not every browser has it, and
two rules would differ.

**The focus** moves as the controls say when something opens or closes, and the shell moves it at no
other time. **Keys** are heard by the loader's one listener, which asks the shell first whether a key
does something in what is open (Escape, the arrows, Home, End and letters in a menu, Tab out of one).
Escape while a dialog is open is always the shell's. **Assistive technology** is told by `aria-haspopup`
on what opens a dialog or menu, `role="menu"`, and `menuitem` or `menuitemcheckbox` on a menu's
items: live state too, since without the shell it is no menu.

**A tooltip** needs no script: it is the element's `title`, which the browser shows to the pointer when it
likes, and the page's style sheet to the keyboard. Escape does not send that one away.

**Timers** (`docs/GUEST.md`, section 4) are the driver's; the shell gives it `performance.now()` and
one `setTimeout` for whatever is due next, a text input's report included. While the document's
`visibilityState` is `hidden` no timer of the page is run, whatever the browser does with its own; when
the page is shown again each that came meanwhile calls it once.

## Content Security Policy

The shell adds no policy. A site that sets one needs, for the shell:

| Directive | A page a guest runs | A page driven by its server |
|---|---|---|
| `script-src 'self' 'wasm-unsafe-eval'` | the loader and the glue; the shell's module and the guest's are compiled by the page | the same, without a guest's module |
| `connect-src 'self'` | the modules, server functions and origin requests | the shell's module, the page's stream, its events and origin requests |
| `worker-src blob:` | the guest's worker starts from a `blob:` URL of the loader's own text | not needed |

Of any page, with or without the shell: its images need `img-src` to name where they come from
(`'self'` for the site's own), and its boxes' inline styles and the style sheet in its head need
`style-src 'unsafe-inline'`.

## `unsafe` and the generated glue

The shell keeps `#![forbid(unsafe_code)]`. `#[wasm_bindgen]` expands to code with
`#[export_name]` and `unsafe` blocks, but the expansion comes from an external procedural
macro, and rustc does not report the `unsafe_code` lint inside such expansions. The shell's own
source has no `unsafe`; the glue's is wasm-bindgen's, as in every crate that uses it.

## Tests

Everything but the browser glue (`src/web.rs`, `js/boot.js`, `js/worker.js`) is plain Rust and
tested natively (`cargo test -p rweb-wasm-shell`). `tests/shell.rs` gets each page from the example's
server, builds the DOM a browser's parser builds from its HTML in a recording mount (so node
identity can be watched), and runs the guest on the native engine (Wasmtime, a dev-dependency
only): the example's real guests, built once per test process, and hostile ones written as
WebAssembly text. It checks the takeover (the server's nodes kept, a click's answer changing
one text node in place; clicks that waited delivered once; a different frame replacing the
page with the clicks dropped and counted; a changed DOM built again), hostile boot data (every
field), a module that is not served, does not compile, keeps another interface or has another
size, a guest that loops at start or in a click, grows past the memory limit or hands back
malformed output, requests the web answers `unsupported`, navigation with and without its
capability, and a `stale` answer loading the page again once. For controls it checks that the
server's HTML, the DOM and the tree of the example's form page agree, taken over, built from
nothing and after changes; that what was typed before the shell and before the guest is kept and
reported once; that a submit made then waits; that typing while a server's answer is held loses
nothing and the pending button does not submit; that a late write, or one to the input in use,
does not show; that a composition is left alone; and that a refused change goes back. For disclosures: that one
opens and closes before the guest runs, while it runs and after it stopped, with nothing sent; that
one that reports tells the guest, and a write based on that applies; that what is hidden is set
again on an element built anew and taken off one no longer toggled; and that a full queue does not
stop it. For a quiet time, with a clock turned by hand: that typing has one timer and is one report
once the user paused, that a report that is due does not wait for a call under way, and that a page
left, or one that goes elsewhere, is told of none. For keys: which node one activates before the
guest runs and after, that only one that types nothing does while the user types, and that a key the
page takes away or gives to another node is so at once. For what a page shows over itself: that a
dialog opens and closes before the guest runs, while it runs and after it stopped, and gives the focus
back; that a page made inert by one hears of no click; that one that must be answered stays and is shown
again when the browser closes it; that a menu is walked with the keys and its items say what they
are, and no longer once they are none; and that a popover is put beside its anchor and closes when that
is out of sight. For timers, with the same clock: that each calls the page when it comes and not once it is
stopped, that a page nobody sees is not called and is once after, and that a page that goes has no
clock left. For text,
links and images: that the example's page about an order is the same elements in the HTML, in the
DOM (taken over, and built from nothing) and in the tree, that a change to one is made on the
same nodes, a heading's level included, and that the page its card leads to, of the example's other
module, starts that module and calls the server as a page of it. For long lists, with a guest and
driven by the example's server by one test body: that the page of the archive is taken over as it is, with room for the
rows that are not there; that scrolling asks for the rows of the place once, keeps those that stay
as the same nodes, and keeps the row at the top where it is; that the DOM is made by the same calls
whether the rows come as uses of templates or node by node; that of the places passed while
an answer is held only the last is asked for; and that a list a disclosure hides is asked no rows
for until it is opened, also in a page that is loaded again. For a page
driven by its server, against the example's server in the same process with every answer in the
test's hand: that nothing is redrawn, compiled or fetched beside the exchange; that a server that
sends compressed frames all the same is told that its page is left, and its HTML stays; that a stream
asked for before the shell was in is the only one, and is given up by a page with no use for it; that clicks made
before it is live, or while an answer is held, go up in order, once each; that a lost answer's
click is not applied twice; that a page the server lost is loaded again once and says so, and
stays when it is lost again; that hostile streams and answers, one that never ends among them,
end at the last good frame; that a page left, live or not yet, is not kept on the server and
takes nothing that was on its way; that what is typed while an answer is held stays as typed and
goes up once, in its first report's place; that no request is over the size every server takes,
the rest going with the next, in order; of a long answer, with the browser's tasks in the test's
hand: that each output is shown in a task of its own, also when it comes in pieces that are there
already and when it is a held request's, that an answer of one turn and the first frame take no
other task, a held answer of one turn as little as another, that what the user does between two turns
goes up in order with the next request, and in place of the rest of a held answer, that a page left
there takes no more, that a refused patch and the view that makes it good are shown in one task, unless
that view is longer than what is read in a turn, and that an answer that takes long to show is shown to
its end; and, of one that watches, that what changes there shows with no event sent and in the same
nodes, that a click and a report that waited for its quiet time go up while a request is left with the
server, that leaving the page ends that request, and that a page that does not show leaves none until it
does. For a page that is loaded again, of either kind: that every
control of the form shows what the user had entered before the page is live, and its server or guest
hears of it; that it is kept only between the two pages; that what was typed in the new
page first stays; that what has no place is said, also by a page that stopped or never started; that
a page which cannot keep it stays; and that what is kept is not used for another address,
nor when it is not written as the shell writes it; and that a page far down a long list is at the same
row again, unless the user went on in it first. And that a form too large to submit is said in the
page. The shell's state and the DOM
model have unit tests; the rules both clients share are tested in
`crates/rweb-host/tests/server_page.rs`. What the loader does with the stream it asks for (one
request, read only as far as the name; handed over once; given up when the shell fails, or the page
is left before or after the name is in), that it takes away what the page before left when the shell
fails, and when it has the shell look at a page that scrolls, is
tested in Node, with the browser's objects in the test's
hand: `node --test apps/rweb-wasm-shell/js/boot.test.mjs`. The server's side is tested in `crates/rweb-server/tests/guest_module.rs`
and `examples/orders/tests/shell.rs`; the TypeScript server's in `sdk/typescript/test/shell.test.ts`,
and both write the pages of `crates/rweb-server/vectors/shell.json`.

The browser glue is checked in headless Chrome: `cargo run --release -p rweb-bench --
--shell-check --shell-dir target/rweb-shell` (after building the example server, the guests and
the shell as above) loads the interactive page cold, checks the first frame is there before the
guest runs; that the load's requests, in Chrome's network log, are exactly the page, the guest
module and the shell's files its head names, each once, every one started before the loader ran
(it sets the `rweb-loader` mark first); that the takeover keeps the server's nodes; that a mouse
click calls the server function and changes the text node in place; that Enter and Space on a
focused button each act as one click and a held key's repeats do nothing; that a document page
is HTML's own elements for a text (`h2`, `p`, `ul`), with no script and nothing loaded for it; that the page about an order is taken over as the server wrote it, its picture
shows in the box the page says and keeps that box when it fails, a click on a link inside a
clickable box is left to the browser with nothing sent to the page, and a link in a paragraph and a
card that is a link are followed, with the shell and without scripts; that the page that card leads
to, of the example's other guest module, asks for that module alone and once, is run by it and calls
the server, and that going back finds the first page interactive again; that the example's form,
typed into with the keyboard while the check holds the shell, then the guest, then the server's answer, keeps every character and the caret, submits
once on Enter with its button busy, takes text composed with an input method once, saves with the
button, and without scripts shows and submits nothing; and that a guest that loops forever on a
click is stopped with its frame and a notice while the page still answers. It loads the
interactive page driven by its server too: that load's requests are the page, the shell's files
and the page's stream, with no module and no worker; a click changes the text node in place;
clicks made while the check holds the stream, or an answer, go up in order, once each; an answer
the check loses is asked for again, its click not applied twice; a page the server dropped is
loaded again once;
malformed, oversized and endless answers put in place of the server's stop the page at its last
frame (its time bound passes when the check says so); a long answer, whose parts are all there when
they are asked for, is drawn before it is over, and a click made then goes up after it, and it goes on
with no frame and no timer, as in a tab behind another; leaving the page is told to the
server, and going back to it makes it live; and a link of the page about an order, driven by the
server too, is followed by the browser with no click told to the server. It asks the example server
how many pages it holds, and finds one for a view that went live, none once that was left, none for
a page left before the shell was in or whose shell could not be loaded, and none for a visit without
scripts. Of the form driven by its
server it checks that text typed before the page is live, and while the check holds an answer, stays
as typed with the caret after it, and goes up once; that Enter submits once, the server's answer
says what is missing, and the form filled in while another answer is held saves; that a text too
long for its input goes back with a notice; and that the form started again, and the form left and
gone back to, are empty before the shell is in and as they were filled in after, with nothing kept
any more and nothing submitted by itself, and work; and that, when the load that starts the form
again fails, no later visit to its address finds what was entered. On the page of an order's items, run by its
guest and driven by its server, it checks what the
browser carries out by itself, with a clock of the check's own for the quiet time: that a button
looks as declared under the pointer, pressed, focused and disabled, and a disclosure opens and closes
by mouse, Enter and Space, with no request for either; that typing sends one report once the user
paused; that a key clicks its button once when held, is typed where the user types unless it has the
platform's modifier, and is left to the browser when no page may bind it or its button is disabled;
that the server heard of nothing else; and that without scripts the looks show and nothing is hidden. On
the page of an order's shipping, both ways again, it checks what is shown over the page: that a menu opens
beside its button, is walked with the arrows, Home, End and letters, and closes on Escape and on a press
outside; that a dialog is in the middle, takes every press, keeps Tab and gives the focus back; that a
popover is beside its anchor; that a tooltip is in sight while the keyboard is on its button, in a menu
too; that none of this makes a request; that an item of the menu tells the page;
that a timer, with the check's own clock, calls the page each time it comes, not while the check says that
nobody sees the page, and once after; and that without scripts all of it is in the page, in order. Of the long list, run by its guest and by its
server, it checks that it is taken over as the
server wrote it with room for the rows that are not there; that, scrolled, it draws the rows of the
place while what is seen moves by what was scrolled and no more; that End and Home show its last row
and its first; that a link in a row drawn since is followed; that, scrolled on while an answer is
held, it shows empty room and asks once more, for the last place; that, loaded again far down since
its server lost it, it is where it was; and that without scripts it says that it is not all there
and leads to the rest. Of the page of an order's parcel, which its server
changes, it checks that a change shows with no event sent; that after the connection failed under the
request left there, it is asked again and nothing is missed or applied twice; that a reload, Back
and leaving keep no page on the server nor a request for one; and that a hidden page leaves no other
request and catches up when it shows. Then it runs the Zig
guest example's server
(`examples/zig-guest`, `cargo build --release -p rweb-example-zig-guest`; `--zig-server` names
another binary): its page has no first frame in its HTML, the guest draws it, counts and resets
clicks with the store answering, and adds, moves and removes rows that stay the same DOM nodes.
Last, the pages written in TypeScript (`examples/node-pages`, built with `npm run build` in
`sdk/typescript`; `--node-server` names another script, `RWEB_NODE` the `node` that runs it): the
basket's page counts a click and takes what is typed in its form, in the nodes that server wrote;
its articles are lists, a quote, a table with a header, code, with no script though the server
has the shell's files, the long one whole once its last part is in; and its 3D page is the same in
words, with no script and nothing loaded for it.
It skips, saying
so, when Chrome is not installed. CI does not run it (no browser there). It has been run only in
Chrome; other browsers are not checked by any tool here.

## Gaps

- 3D scene pages are not drawn by the shell; their HTML is the page, without the 3D.
- A page that has no guest module and is not driven by its server is HTML only in an ordinary
  browser.
- A page driven by its server that changes by itself keeps one connection open while it is shown.
  Over HTTP/1.1 a browser opens about six to one origin, for all its windows together.
- The store lasts as long as the page, not across loads.
- A key a page binds does nothing before the shell is in, while a click made then waits for it.
- A popover or menu is put in its place by the shell before a frame is drawn, not by the browser as it
  scrolls: scrolled by a thread of the browser's own, it may follow its anchor a frame late.
- A long list does not come back to the row it was left at when the user goes back to its page or
  loads it again themselves, unless the browser keeps the page itself: the rows are not there yet
  when the browser restores the place. Only a page the shell loads again does.
- Links and history are full page loads, on interactive pages as on documents, and nothing is
  fetched ahead (the rweb browser does).
- `cross-origin get`, the clipboard and the file picker are `unsupported` (they would need a
  prompt of the shell's own).
- Memory growth during a call, table growth and the WebAssembly feature set are not bounded by
  the web host (above).
