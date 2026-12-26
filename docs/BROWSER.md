# The desktop browser

`apps/rweb-browser` is a desktop browser for rweb sites, on GPUI. Each browser tab drives one
runtime tab (`Runtime::open_tab`, see `RUNTIME.md`): the browser runs an interactive page's
guest module, keeps the page's tree as the view format builds it (`VIEW.md`) and draws it, draws documents with
`rweb-flow`'s `DocumentFlow` and scenes with `rweb-3d`'s `Scene3dView`, and runs page tasks on
GPUI's foreground executor. Network I/O runs
on one background thread. A page a server answers with HTML instead goes to the HTML fallback
(see [HTML pages](#html-pages)). A document or 3D page
comes as its data (see [Pages drawn from data](#pages-drawn-from-data)), and an interactive
page runs as the guest module its server announces, or does not run (see
[Guest pages](#guest-pages)).

The crate builds in two layers:

- Without features (the workspace's minimum Rust): the model. Addresses, the URL bar, history,
  tabs, [desks and the stage](#desks-and-the-stage), what is kept of them
  [from one start to the next](#starting), prompts and pills, find,
  [search and AI services](#search-and-ai-services), devtools snapshots, the network thread, the
  command line, and which engine shows a page. Its tests (`tests/controller.rs`, `tests/draw.rs` and
  `tests/no_module.rs` against a scripted server whose interactive pages are
  `tests/fixture-guest`'s guest module, `tests/example.rs` against the orders example,
  `tests/guest.rs` with guest pages on the real engine against the orders example, a link from a
  page of one of its modules to a page of the other among them, `tests/providers_and_ai.rs` against
  a service on a loopback port that streams what each test lets go, and over real HTTP
  `tests/navigation.rs`, `tests/router.rs`, `tests/surfaces.rs`, `tests/stage_model.rs` and
  `tests/e2e_dual_engine_oauth_handoff.rs`) run with plain `cargo test`. The guest modules they need
  are built by the build tool once per test process.
- Feature `gpui`: the window (`rweb_browser::gpui`) and the
  `rweb-browser` binary. Feature `gpui-test` adds the headless window tests (`tests/gpui.rs`).

```sh
cargo run -p rweb-browser --features gpui -- [OPTIONS] [URL]
cargo run -p rweb-browser --features gpui -- [OPTIONS] --smoke URL [--smoke URL ...]
cargo test -p rweb-browser --all-features
```

## Running against the example server

```sh
RWEB_ADDR=127.0.0.1:3000 cargo run -p rweb-example-orders
cargo run -p rweb-browser --features gpui -- localhost:3000/orders
```

An address typed without a scheme gets `http://` for loopback hosts (`localhost`, `127.0.0.1`,
`[::1]`) and `https://` for everything else.

`--smoke URL` opens a window, loads the URL, draws one frame once the load settles, prints one
line and exits:

```text
ok http://127.0.0.1:3000/orders ready 37 first-frame 37
error http://127.0.0.1:3000/missing http://127.0.0.1:3000/missing answered 404
```

The fields are the URL, the runtime tab's state, the milliseconds from start to the drawn
frame of the settled page (interactive: `ready`), and after `first-frame` the milliseconds
from start to the first drawn frame that showed the page. The two are the same unless the
server's first frame of a guest page (below) was drawn before the page settled; then the smoke
run draws a frame as soon as that frame shows, and the first time is that draw's. The exit
status is 0 for `ok` and 1 for `error`. The frame is drawn directly rather than
waiting for the display, which does not draw a covered or hidden window. If nothing settles in
60 seconds the line says how far the load came.

What the milliseconds cover: the clock starts when the window's root view submits the URL,
after the process, GPUI, the network thread and the window itself have started; it stops once
one frame of the settled page has been laid out and painted into the window's scene
(`Window::draw`). It includes the request, the response stream, fetching, compiling and
starting an interactive page's guest module (or drawing a page's data), and that first layout
and paint (text shaping included); it does not include
presenting the frame on the display, which GPUI does not report to the application (and does
not do for a hidden window at all), so neither time is a presentation time.

`--smoke` may be given more than once. The URLs load one after another in the same tab of the
same process, each once the previous one's frame is drawn, as if typed into the URL bar; each
prints its own line, timed from its own start (the moment the previous line was made). The
second load of a URL finds whatever the first left in the process (the guest modules it
holds and compiled, see [Guest pages](#guest-pages)). The first failure prints its line and ends the run; the exit
status is 0 only when every line is `ok`:

```text
ok http://127.0.0.1:3000/orders ready 37 first-frame 37
ok http://127.0.0.1:3000/orders/1 ready 9 first-frame 9
```

The options set the HTML fallback policy for the process (see [`WEBVIEW.md`](WEBVIEW.md)):

| Option | Meaning |
|---|---|
| `--web-policy unrestricted\|app-shell\|zero-trust` | the mode; `unrestricted` (the default) shows any `https` HTML page |
| `--primary-origin ORIGIN` | `app-shell`: the application's origin, only ever served as rweb frames |
| `--allow-html HOST` | `app-shell`, `zero-trust`: a host (or `*.domain`) whose HTML pages are shown; repeatable |
| `--rust-only HOST` | `zero-trust`: a host (or `*.domain`) only ever served as rweb frames; repeatable |
| `--rust-origin ORIGIN` | an origin known to serve rweb frames from the start; repeatable |
| `--unlisted-html block\|external` | `app-shell`, `zero-trust`: an unlisted host's HTML page is blocked (the default) or opened in the system browser |
| `--web-ephemeral` | web surfaces keep nothing once a sign-in is handed back |

The policy is checked before the window opens; a bad one prints what is wrong and the usage,
and exits with status 2. So it is with the variables of the environment that say which
[searches and AI services](#keys-and-configuration) there are.

Without a URL the window opens with an empty tab and [the composer](#the-composer) over it.

`--smoke-click KEY` makes a smoke run go on past each page's first frame: once the page runs, it
clicks the element of key `KEY` (a widget id of the page), waits until what the page drew in
answer is on a drawn frame and nothing of the page is under way, and adds ` click MS` to the
line, the time from the click to that frame. A page without such an element, or one that stops,
fails the run:

```sh
cargo run -p rweb-browser --features gpui -- --smoke-click refresh \
  --smoke http://127.0.0.1:3000/orders/1/actions
```

`--no-fetch-ahead` turns fetching ahead off for the process (see
[Fetching ahead](#fetching-ahead)), and `--no-connect-ahead` turns connecting ahead off (see
[Connecting ahead](#connecting-ahead)). `--smoke-links` makes a smoke run follow each URL after the
first as a link of the page shown, instead of typing it; with fetching ahead on, the link's
answer is fetched ahead first, as a pointer resting on the link has it, and the URL's clock
starts when the link is followed, once that fetch ended (to another origin, once the connection
opened ahead is open):

```sh
cargo run -p rweb-browser --features gpui -- --smoke-links \
  --smoke http://127.0.0.1:3000/orders/1 --smoke http://127.0.0.1:3000/orders
cargo run -p rweb-browser --features gpui -- --smoke-links --no-fetch-ahead \
  --smoke http://127.0.0.1:3000/orders/1 --smoke http://127.0.0.1:3000/orders
```

To run the orders example's interactive pages as its guests:

```sh
cargo run -p rweb-guest-build -- rweb-example-orders-guest
cargo run -p rweb-guest-build -- rweb-example-orders-fulfillment-guest
RWEB_ADDR=127.0.0.1:3000 cargo run -p rweb-example-orders
cargo run -p rweb-browser --features gpui -- --smoke http://127.0.0.1:3000/orders/1/actions
```

The example's server offers the two modules the build tool wrote (`target/wasm32-unknown-unknown/
guest/`, or the paths in `RWEB_GUEST_MODULE`), says so when it starts, and does not start
without both. The smoke run's milliseconds also cover fetching, verifying, compiling and starting
the page's module; its first-frame time is when the server's first frame was drawn.

## Pages drawn from data

A document or 3D page comes as its data (`PROTOCOL.md` section 4.9): the server answers it with
a stream of its route header and its `Document` or `Scene3dDesc`, rendered on the server from
the loader's result, and the tab draws it: the document flow for a document, the scene view for
a scene, with scroll, find, links, back and forward. Nothing is fetched, compiled or run for
these pages, on a first load or a repeat (a repeat asks the server again); the URL bar's
progress says `loading the page` until the data is in. A page whose render failed on the
server comes as the server's error alone (`500`), which the error page shows.

Tab and shift-Tab go through the links of a document in the order of its text, beginning with the first
one in view, and going back with the last (`FLOW.md`, "Links with the keyboard"). Each is scrolled into
sight and has the ring that what has the focus in an interactive page has, and Enter follows it as a
click does, once however long it is held. After the last link, and before the first, Tab goes on to the
browser's buttons or into the next square. When the focus comes back to the document, the link that had the
ring has it still while it is in view. Else Tab goes to one near what is: what find found, or where the
user scrolled to. Another page begins without a ring.

A scene comes in the form any language can write ([`SCENE.md`](SCENE.md)) from a server that writes
it, in Rust or in TypeScript, and as the encoding of the Rust SDK's type from any other; a scene that
has no such form comes in the SDK's encoding from every server that can write one (`PROTOCOL.md`
section 4.9). The scene view gets the same `Scene3dDesc` either way, so a page fetched ahead in one
form and loaded in the other is not drawn again. One that breaks the form is not shown in part: the
error page says what is wrong with it.

A document comes in parts from a server that writes them (`PROTOCOL.md` section 4.12), as a view tree
any language can produce. The browser reads the tree back into a `Document`
(`rweb::doc::content::ContentReader`) and draws that with the document view, not with the elements of
interactive pages, so a page of any length scrolls, selects, finds and copies as `FLOW.md` says. The
first part is drawn at once; the parts after it are appended (`DocumentFlow::append`), one frame of the
window at a time, while the URL bar says `loading the rest of the page`. What the user does meanwhile
holds: the page does not move under a scroll, a selection stays, also while it is dragged, and an
active find counts the matches of each part as it comes, without jumping to them. Going back to a page
that comes again goes to the place it was left at once that is here, and has it at the top of the view as soon
as enough of the page is below it, unless the user scrolled or went to a link or a match before. A page whose
rest does not come stays as far as it came, and a row above it says so.

Page code of a document or 3D page has nothing to do but produce its value: its function is
synchronous and every capability method is `async`, so in Rust it can only build the value,
which is what the server sends.

## Fetching ahead

The browser fetches a page before the user follows a link to it, so that following it draws at
once, and only from the page's own origin:

- **When.** When the pointer has rested on a link for a moment (80 ms), and, half a second after
  the page finished loading, for the first four links in view, one after the other: the links of
  a document, and those of an interactive page (see [Text, links and
  images](#text-links-and-images)), by the same rules; and those of an interactive page again
  half a second after it was last scrolled. Only for a tab on screen: a tab behind
  another fetches nothing ahead. Where a [stage](#desks-and-the-stage) has several squares on
  screen: for the pointer in any of them, for links in view in the active one. Never for the page shown, a
  link in the results of a web search or in an answer of an AI service, a link to another origin, or anything
  but a page (no module, image, server call or form). The keyboard's focus on a link starts no
  fetch.
- **What.** The page's frame-only answer, marked as fetched ahead (`PROTOCOL.md` section 4.8):
  a document or scene page's data, or an interactive page's first frame. The request carries
  the cookies a navigation by that link would carry; what its answer sets is not stored. A
  server may decline it, and the browser drops that quietly.
- **Following the link.** The held answer is drawn at once, before any request, and the load
  starts as it would have: the held answer is never the page. When the load brings the page,
  it takes over. A document or scene: the load's value replaces the held one only if it
  differs, and the place in the page is kept; a document whose first part was held goes on from
  there. An interactive page: the held frame is treated as
  the server's first frame (below): the load's own first frame, if the same, changes nothing,
  and if not replaces it, the clicks that waited being dropped; clicks on the held frame wait,
  and what takes over gets them or drops them by the same rules. Devtools count every
  replacement.
- **Never.** A held answer runs nothing, starts no guest, compiles nothing, prompts for
  nothing, changes neither the history nor the URL bar nor the console, and is never written to
  disk. It never answers a reload, back or forward, or a typed address, and it goes when the tab
  leaves the page it was fetched from, when the tab closes, and first when the tab is over its
  soft memory bound.
- **Limits.** Always on (`RUNTIME.md`, Limits): per tab at most 2 fetches in flight and 8
  answers held (1 MiB), in all 6 and 32 (4 MiB); an answer is held 30 s at most; a link is
  fetched again no sooner than 10 s after; over a bound the oldest held answer goes first.

`--no-fetch-ahead` turns it off. Devtools list what the tab fetched ahead from the page shown
(`fetched ahead: /orders/2  held  1.2 KB`), or say `fetch ahead: off`. What a site can learn
from it is in [`SECURITY.md`](SECURITY.md#fetching-ahead).

## Connecting ahead

The browser opens a connection to another origin when the user may be about to go there, so that
the navigation finds the name resolved, the TCP connection made and TLS negotiated:

- **When.** When the pointer has rested (80 ms) on a link of a document or of an interactive page
  to another origin, if the policy lets that link be followed in this browser; and when the text
  in the URL bar is an address on an origin a tab of the window has shown a page of (its history
  says so), as Enter would open it. Only for a tab on screen, and never for links that are only in
  view, nor for a link of an answer of an AI service.
- **What.** The handshake, to the origin only. No request, no cookie, and no TLS session that
  would tell the server who the user is.
- **Then.** A navigation to that origin takes the connection, or waits for it while it opens.
  If it fails, the navigation opens its own. If the user goes elsewhere, it closes after 30 s
  unused like any other connection.
- **Limits.** At most 4 wait for a navigation at once, 12 are opened in a minute, and one in a
  minute to an origin.

One function decides all this and what is fetched ahead for a link of the page's own origin:
`Tabs::may_go` (module `ahead`). The URL bar, the links of the document view and those of
interactive pages call it, and whatever else sees where the user may go should call it too, also
for a link that is only in view (`MayGo::InView`).

`--no-connect-ahead` turns it off, and devtools then say `connect ahead: off`. A connection
opened ahead shows in the transfer log only by the request that took it, which came on a
`reused connection`. What it reveals is in
[`SECURITY.md`](SECURITY.md#connecting-ahead-and-tls-sessions).

## Guest pages

An interactive page's frame stream is, in this order (`PROTOCOL.md` section 4.3): the guest
module's announcement (`GUEST_MODULE`), the route header, the server's first frame when it
rendered one (`FIRST_FRAME_ZSTD`), the page's input (`GUEST_INPUT`), and, when the announcement
says so, the module's bytes (`GUEST_BYTES_ZSTD`). When the stream of the page a navigation
lands on announces a guest module, the tab starts on the module at once, while the rest of the
stream arrives. It takes the module from those it holds in memory, or reads the bytes it kept
from an earlier process (below); else, when the stream says the
module's bytes follow, it waits for them there; else it fetches the module from
`/_rweb/guest/<hash>` on the page's origin (with the origin's cookies, at most the announced
size, and no more than the 16 MiB module limit). It verifies their length and BLAKE3 hash
before the engine sees them, and compiles them.

**One module, several pages.** The runtime knows each module by its origin and hash, with one
state (absent, fetching, compiling, ready or failed), whichever tab asked for it
([`RUNTIME.md`](RUNTIME.md), guest pages). Tabs that need a module at the same time share it: it
is fetched once and compiled once, and each starts its own instance of it. A tab that closes or
goes elsewhere meanwhile leaves the others theirs; when the last one goes, so does the work. A
module that could not be had fails for the tabs that waited for it, each says so, and the next
load of a page that needs it tries again. An origin may offer several modules, each with some of
its pages: following a link from a page of one to a page of another brings the other with the
page, and the first is still there on the way back.

**The module in the page's stream.** Each full page request lists the origin's guest modules
the browser holds (`X-Rweb-Guests`: at most 16 hash prefixes, nothing about other origins), and
a server may answer a first visit with the module's bytes in the page's own stream, as its
last frame, after the page's input (`PROTOCOL.md` section 4.7). The page then becomes
interactive without a request of its own for the module. Bytes the stream promised and did not
bring (it ended, failed or was cut, or another navigation overtook it) or that do not check are
fetched from the module's address once; after that the failures are as below. Bytes of an
older navigation never reach a newer one's guest. The runtime holds the page once its input
(`GUEST_INPUT`) arrived; a stream that announced a module and ended without its input is a
truncated stream, and the load fails. The guest starts when both the compiled module and the
held page are there: the tab makes an instance and calls its start with the page's input
(`GUEST.md`). The navigation finishes when the start call returned (the guest drew its first
frame) or the guest failed; the requests its start made are answered afterwards, as the page's
tasks. Meanwhile the URL bar's progress says "loading the page's module", then "starting the
page's module", and the page area shows the server's first frame when the stream brought one
(below), and is blank otherwise.

The process has one guest engine (Wasmtime, crate `rweb-guest`), shared by every tab, made at
startup (a browser that cannot make it does not start). It keeps 16 compiled modules, by hash, and
drops the one a page asked for longest ago, so
a module already compiled in this process starts without compiling again. A compile spreads
over all cores but one; one module compiles at a time, and the others wait their turn, in
order. Compiled code is never written to disk.

Verified modules are held in memory, by origin (the last 16 of every origin together, at most
32 MiB), and their bytes are kept on disk (`modules/v1` in the browser's cache directory, see
[Storage](#storage); one directory per origin, a file per module named by its hash), so a new
process reads them instead of fetching the module again. They are written whole (a temporary file, then a
rename), at most 128 MiB in all, the least recently used dropped first. Bytes read back pass
the same check as a fetched module (at most the announced size, then the hash); a file that
fails it is removed and the module is fetched. Where the browser keeps no cache directory (no
home directory), nothing is kept.

A running guest produces the page: its tree is drawn, clicks in the page area go to it, its
requests (server functions, origin fetches, the store, navigation) are carried out by the
runtime's host code, its log lines and panic messages go to the page's console, and
its prompts and pills are the page's. Its state lives in the guest: back and forward to its
page start the guest again from the page's input.

A tab moves its guest through one state, kept in one place (`rweb_browser::guest`):

```text
announced ──▶ fetching ──▶ compiling ──▶ starting ──▶ running ──▶ stopped
    │             │             │             │
    └─────────────┴─────────────┴─────────────┴──▶ failed (at a step, with why)
```

The first three run alongside the stream; the page is bound to the guest when the runtime
holds it, and the guest starts once it is compiled and bound. Each move is made in one place
(`GuestCell::advance`); the module documentation of `rweb_browser::guest` has the table.

- **Failed.** The guest did not run, and the page does not either: clicks on it do nothing and
  are not queued, nothing is retried by itself (beyond the module's address asked once for
  bytes the stream promised and did not bring), and loading the page again starts over. The
  page area shows the server's first frame when one came, marked not interactive, or else the
  error page; the notice line says why, in plain words. One that the user stopped before there was a
  first frame is a stopped page ([Where there is no page](#where-there-is-no-page)). One step each:

  | Step | When |
  | --- | --- |
  | offer | The page came with no module and its server does not drive it, or it came with a module this browser cannot use: an older contract, over the size limit |
  | newer | It came with a module that is made for a newer browser: a newer contract, a newer vocabulary level |
  | request | The request for the module did not complete, with the kind of that failure ([RUNTIME.md](RUNTIME.md)) |
  | fetch | The module's address answers with something else (a status) |
  | verify | Its bytes do not hash to the announced hash |
  | compile | It is not valid WebAssembly, imports what the host does not offer, lacks an export, or does not instantiate |
  | start | Its start call traps, gives up (a code other than 0), runs out of time or memory, or hands over output the view format refuses, before it returned: the guest stopped before its first frame |
  | interrupted | The user stopped the load before the guest ran |
  | load | The load ended without the page after its stream announced the module: the stream failed or was cut short, the server answered an error, or the connection died |

  A run belongs to one load. When the load ends without the page held, the run fails at
  `load` in the same move, decided in one place (`after_load` in `rweb_browser::tab`, reached
  however the load failed): the work preparing its module is dropped with it (a compile
  waiting for its turn never starts), and an answer that comes later is refused, since the run
  no longer fetches or compiles. The page area shows the tab's own error, as for any load that
  failed, not the server's first frame, and devtools (`page: guest module <hash> (not run: the page's load
  failed: …)`) say what the tab's error says. The notice line says nothing of it. A stream of another major is
  refused at its header, before any module is announced, so no guest is ever on its way for it.

- **Stopped.** The guest ran, then stopped (a trap, its time or memory ran out, a request it
  had no grant for, malformed output): its last frame stays with a row above it that says so, clicks
  do nothing, and it is not started again; reload loads the page again.
- **Closed or left in the middle.** Each navigation begins a new epoch of the tab's guest, and
  every step writes with the epoch it began in: a tab closed or navigated while its module is
  fetched or compiled drops what the fetch or compile brings back, and the guest it was
  starting is stopped. A load stopped once the page was held fails as interrupted (above);
  stopped before, the tab goes back to the page it showed, if it still has that.

**The server's first frame.** The stream of a guest page may carry the page's first frame, as
the server rendered it (`FIRST_FRAME_ZSTD`, `PROTOCOL.md` section 4.8), after the route header
and before the page's input. The tab draws it as soon as it arrives, before the module is fetched
or compiled, and the page counts as shown from then (the smoke run's first-frame time). A
frame whose bytes are not a snapshot the view format accepts is not drawn. It moves through
one state, part of the guest's run and moved in the same place:

```text
shown (clicks wait) ──▶ taken over: the same frame (clicks delivered) | replaced (clicks dropped)
```

- **Shown.** A click on the frame waits in a queue (at most 64, the guest's own bound on
  queued events; one more is refused with a diagnostic). Links, the URL bar, back and forward
  are navigations and never wait. Its controls work at once: typing, toggling and choosing
  change what they show and wait for nothing, while a submit or a click on a button waits as a
  click does.
- **Taken over.** When the guest's start call returns, its first frame is compared with the
  server's, byte for byte as the view format encodes their trees. What the user entered in the
  controls is carried over either way, in every control that kept its node id and element (the
  text, the focus and the caret stay where they were), and the guest hears of it first. The
  same: nothing is redrawn, and the waiting clicks go to the guest, in order, each once. Not
  the same: the guest's frame replaces the server's and the clicks are dropped; devtools show
  it and count the replacements in the tab. Neither is an error.
- **Not interactive.** When the guest cannot run, the frame stays, marked as not
  interactive: the clicks that waited are dropped, and later clicks do nothing. Its controls
  keep what the user entered, to read and copy, and no longer change.
- **Gone.** A navigation or a close begins a new epoch: the frame goes with the run, its clicks
  are dropped, and nothing of the old page's frame lands on the new one.

Devtools show the frame's state (`server first frame: …`) and the count.

**Stale.** A server function the guest calls may be answered `stale` (a `409` with a short
plain-text body, `PROTOCOL.md` section 7): the schema hash the call carries, from the page's
input, is not one the server has now. The server derives each function's hash from its name
and the guest module that runs the page (`PROTOCOL.md` section 8), so a new module makes every
page of the one it replaces stale on its next call, and no page of another. The tab then loads the page again, once per module,
which brings the server's current announcement and input, and the notice line says `The site
was updated; the page was loaded again.` If a page of a module the tab reloaded for already is
answered `stale` again, the notice line says the page is out of date (`This page's code is
older than its server's; load the page again to update it.`) and nothing reloads by itself.
The rule and its words are the host core's (`rweb_host::guest::stale_step`, `OUTDATED`), which
the browser follows in `BrowserTab::reload_if_stale` and the wasm shell follows too.

## Page controls

An interactive page's forms, buttons, text inputs, checkboxes, switches, radio groups and
selects are drawn with the browser's own controls. Who owns what, and when a page's write to a
control applies, are the view format's rules (`VIEW.md`, section 14); the tab keeps them in one
place, `rweb_view::Controls`, and everything the window draws of a control is read from there
(`PageFrame::shown`). What the user does takes one path, `BrowserTab::act`.

- **Text inputs** are the window's text fields, one per node, kept while the page changes
  around them. The field owns the caret, the selection, the undo history, scrolling and an
  input method's uncommitted text; the page is told of committed changes only, and the Enter that
  commits one is no Enter of the page's. One that is disabled takes no focus, from a
  press or from Tab: it is a place in what is around it, which has the press, and the wheel goes through its
  text. A page's write
  reaches a field only when it applied and the field does not have the focus. A single-line
  input takes no character past the page's length bound; other text the page's bounds refuse is
  taken back out of the field. A required one has a mark beside it and says so in its name;
  nothing is enforced. Enter submits from a single-line input and adds a line in one
  of several lines.
- **Buttons** show hover, pressed, disabled and busy (while the page says the button is
  pending). A disabled or busy one takes no click. To assistive technology a button, a link, a checkbox,
  a switch and a clickable box in a menu are called their label, or else what is in them, of which each says
  its own label or its text; one with no words in it has no name. A text that is in none of these and in no
  paragraph is read by itself. What a page declares for a state (`VIEW.md`,
  section 17) is laid over what it is drawn with, by the window's own hover, pressed and focus.
- **Disclosures** are buttons that say whether they are expanded. What a closed one hides is not
  laid out, takes no focus and is not told to assistive technology. One works before the page's
  guest runs and after it stopped.
- **Dialogs, popovers and menus** (section 18 there) are drawn over the page when they open, each as
  large as what it holds and at most as the page area, in which it scrolls. A dialog is in the middle over
  a backdrop that takes every press and turn of the wheel; what is behind it takes no key and is not told
  to assistive technology. A popover or menu is beside its anchor, wherever that was laid out in the same
  frame, and is not cut by a scroll container it is declared in. All of it is clipped to the page area: a page
  never draws over the tabs, the bars, a prompt or outside the window (`SECURITY.md`).
- **Tooltips** show below their node once the pointer rested on it for half a second, and at once where the
  keyboard puts the focus: one at a time, over everything of the page's and clipped to the page area.
  The pointer goes through one. Any key and any press send it away; Escape, too, still does what else
  it does.
- **A quiet time** is counted by the window: one timer, for the input that waits and for the page's own
  timers.
- **Timers** a page asks for (`GUEST.md`, section 4) run while its tab is on screen. Those of a page behind
  another tab wait, and each that came meanwhile calls it once when its tab is on screen again. A window that is
  covered, minimized or on another desktop counts as shown: the toolkit does not say so.
- **Keys** a page binds are looked at before the window's own controls see them, while the focus is in
  the page or nowhere. A key on a link follows it.
- **Checkboxes, switches and radio groups** change on a click on the mark or its label. A
  **select** is drawn as the list of its options, all visible.
- **Keyboard.** Tab and Shift+Tab go through the controls and clickable boxes in the page's
  order, past the disabled ones; Enter or Space presses the one with the focus. When the
  element with the focus goes away, the focus goes back to the window. A page cannot move it, but for a
  dialog or menu it opens, which has it while it is open.

What is weaker than the platform's own fields:

- **Input methods.** Composition works in the field, without the system's spelling and grammar
  checks, automatic correction, text replacement or dictation controls.
- **Selection.** The mouse and keyboard select within one field. A selection does not run from
  a field into the page's text, and an interactive page's other text cannot be selected.
- **Clipboard.** Cut, copy and paste carry plain text.
- **Undo** is per field, and is emptied when the page writes the field's value, or when the
  browser takes a refused edit back.
- **Accessibility.** Controls give their role, name and state. A radio group is a series of
  separate stops for Tab, without arrow keys, and so is a select, which has no pop-up and no
  typing to find an option. Which message on the page belongs to which input is not told. The key
  of a checkbox or switch is not told either; a button's, a link's and a box's is. That a button opens a menu
  or a dialog, and which, is not told before it does: the toolkit has no way to. Nor is the tooltip of a
  checkbox or switch, but for one in a menu.
- **Not there.** Autofill, saved passwords, password, number and date inputs, and choosing a
  file.

## Text, links and images

An interactive page's text, links and images (`VIEW.md`, section 15) are drawn and used as a
document's are, whether the page runs as a guest or on its server.

- **Text.** A paragraph or heading is one text, laid out with the document view's shaping, line
  breaking and painting (`FLOW.md`): a word is broken over lines where a document's is, across
  its styles. White space is as in HTML. A heading takes a size from its level, relative to the text
  around it, unless the page sets one. The text of a page can be found ([Find and copy](#find-and-copy)),
  not selected.
- **Links.** A click on a link, or Enter or Space on one with the focus, is followed by the browser
  as a document's link is, by the same call (`Tabs::follow`, see [Links beside](#links-beside)): the same
  checks, the same place in the history, another site as another site. The page is
  told nothing, not even that there
  was a click, also when the link is in a box that takes clicks, and also when the page is slow,
  has stopped or never ran. A link in the server's first frame is followed at once: it waits for no
  module. A relative link, or image, is read from the page's own path (of a page fetched ahead, from
  where it is, not from where it was followed). Tab reaches links with the page's controls, in its
  order. A `mailto:` link leads nowhere, as in a document.
- **In view** (for fetching ahead) are the links whose text or box is inside the page area, and
  inside every scroll container around them.
- **Images.** An image comes from the page's own origin, with the cookies of any request to it, and
  one on another origin is not asked for. It is at most 8 MiB (`RuntimeLimits::max_image_bytes`)
  and PNG or JPEG, at most 4096 pixels on a side, read by the decoder a model's textures are read
  by. Its pixels are charged to the origin's GPU memory before they are decoded, and given back when
  the page no longer shows it or is left. A page's images load in its order, six at a time, once
  each however often it shows one. The image's box has the size the page says from the first frame,
  empty until the pixels are there; when they cannot be shown its alternative text is in the box,
  and devtools say why. A document's images are loaded the same way, by the same code, the first 256
  of them (as many as an interactive page may have), and a document says no size: its image's place
  grows when the pixels are there (`FLOW.md`).
- **Blocks of a text** (`VIEW.md`, section 19) in an interactive page, such as a description beside a
  form: a list has a mark or a number before each item, a quote a line beside it, code is as it was
  written, a table is as wide as its longest row and ends its shorter rows with empty cells. A cell's
  alignment places its text as one piece: where that is broken over lines, each line begins at the same
  place. A picture has no size until its pixels are there. A page that is nothing but a text comes as
  content and is drawn by the document view instead ([Pages drawn from data](#pages-drawn-from-data)).
- **Accessibility.** A heading gives its level, a link its name (its words, or its label), an
  image its text; one without text is not mentioned. Lists, items, quotes, tables, their rows, header
  cells and cells have those roles.

## Server-driven pages

An interactive page may keep its logic on its server (`PROTOCOL.md`, section 11). Its stream
brings a first frame and a token, and no module: the browser fetches, compiles and runs nothing
for it. The tab goes through the same states as for a guest, with nothing between announced and
compiled, and the page starts when the runtime holds it; from then on clicks go up to the server
and what it draws comes down. Prompts, pills, the console, links and the checks on what the page
draws and asks for are a guest page's.

- **While an answer is on its way** the tab shows as loading and the URL bar says so, and nothing
  else is added: a button is busy when the page draws it `pending`. Clicks and submits made
  meanwhile wait (at most 64) and go up together in the next request, in order, and so does what
  was typed: the newest text of each input, once. Typing never waits. What the page writes to an
  input the user is in, or has typed in since, is dropped ([`VIEW.md`](VIEW.md), section 14).
- **A form too large to send** (over 1 MiB) is refused here with a diagnostic, before anything is
  sent; the page stays as it is.
- **A page that changes by itself** (an order's state, what somebody else wrote) shows the change
  without the user doing anything: the browser leaves a request with its server for that
  (`PROTOCOL.md`, section 11.9). The tab does not show as loading meanwhile. What comes is a frame
  like any other: it takes nothing the user typed, opened or has the focus in. When the connection is
  gone the browser asks again, with pauses that grow to 30 seconds, and the page stays as it is and
  takes input. A tab behind another leaves no request; it catches up when it comes to the front.
- **The connection failed**, or no more of the answer came in time (30 seconds): the request is sent
  once more, and the server sees to it that it counts once. If that fails too, the page stops: its
  last frame stays with a row above it that says so, and clicks do nothing.
- **The server refused** the user (signed out since, say), or ended the page: the same. The server's message
  is in devtools.
- **The server no longer has the page** (it was left alone for too long, or the server
  restarted): the tab loads it again, once per navigation, and the notice line says `This page was
  started again: its server no longer had it.` Its last frame shows meanwhile and takes input.
  What the user typed or chose stays: it moves to the fresh page's controls of the same form, kind
  and name, with the keyboard focus, the caret and an input method's text. What has no place there
  is said on the notice line, each with its control's name (the first 200 characters; devtools
  have the whole). A click or a submit that the lost page may have run is not sent again. If the
  page cannot be loaded, or the user stops the load, the last frame stays with what they entered,
  not interactive, with why; if its address brings another kind of page, what they entered is on
  the notice line. If the page started again is gone too, it stays as it is, not interactive, and
  the notice line says so (`This page's server does not keep it live; it does not respond to
  input. Load it again later.`); nothing reloads by itself.
- **Leaving** (another page, a closed tab) tells the server, without waiting for it. Closing the
  window does not: the server drops the page when it was idle for long enough. Back and forward
  load the page again, as for a guest.

To see one, run the orders example with `RWEB_SERVER_DRIVEN=1`: its six interactive pages (an
order's actions, its delivery form, the page about it, its items and its shipping, and the archive)
then run on the server, from the same source. The page of an order's parcel (`/orders/42/parcel`)
always does, and changes while you look.

## Chrome

From the top of the window, where one tab shows. Where a [stage](#desks-and-the-stage) has several
squares on screen, each has its own header, prompts, notice and page area, and the bar, the find row,
the comparison and the devtools drawer are the window's.

1. **Bar.** The desks, a dot each: the one in front a longer one, one with pages a filled one, an empty one
   a ring; then the tabs of that desk, a pill each, with the [title](#titles) of its page and a button that
   closes it; and `+`, which opens [the composer](#the-composer). The pill of a tab on screen is filled, that
   of the active one most, and that of a docked tab is an outline. A click on it shows the tab
   ([below](#the-stage-in-the-window)), and one with the middle button closes it.
   [From the keyboard](#the-keyboard-in-the-window) the desks are one stop of Tab, and the tabs another.
   Closing the last tab leaves one empty tab, with the composer over it, and a closed tab
   [can be had again](#closed-tabs).
   At the end of the bar are, in a narrow window with several
   squares on its stage, a button that shows two of them or one; one that brings the docked tabs on the
   stage or puts it back as it was, or gives the active square all of it; and `···`, which opens the
   [menu](#commands). The bar is above the stage at first. The user drags it below that or beside it, as a
   rail, or has a command put it there.
2. **Find row**, while find is open, which only the user closes: a field, what was found, previous,
   next and close. Tab goes from the field to the buttons beside it, and then into the squares. The row is
   above the stage, and beside the bar where that is a rail. While a page asks for something in a square
   that would be too low for an answer with the row there, the row is left out. See
   [Find and copy](#find-and-copy).
3. **Header.** One row, as high whatever it shows. Back, forward and reload, with stop in the place of reload
   while something loads: always there, fainter where they lead nowhere, and no stop of Tab then; the badge of
   the engine and the URL bar (a conversation has no history, and in the place of reload what asks its service
   again); some room with nothing on it; [how large the texts of its page are](#the-size-of-text) where that is
   not as usual (`125%`), which a press undoes; while find is open, how much it found in this square (`3 hits`,
   or `2 of 3`, or that it was `not searched`); the lock (nothing new of a locked page goes to a service, and
   nothing new of a locked conversation to another one: its own service gets it with each question, and a
   conversation that was told of either before keeps what it has); and, of several squares, a button that shows
   this one alone, one that puts it in the bar and one
   that closes it. One square alone has the bar for that. Of several squares the active one has the header
   that is easiest to read. In a narrow one parts are left out, one after the other
   (`rweb_browser::header::HeaderRoom`): the button for the bar, that for the square alone, the room, the
   button that closes it, the path, forward, how the connection is protected, back with reload, and last the
   button that stops a load. That of a [conversation](#a-conversation) has its first question in the place of
   the address. The size of the text and what find found have the room of the path, where that is enough for
   them, and none of the host's: else the one behind is left out, and then the other. The badge, the host as far as it goes, and the lock are always there. The second click
   of a double click on reload does not stop the load that the first one started.
4. **URL bar.** Shows which engine shows the page, or which service a conversation is with (a badge: `Rust`,
   `HTML` or the name of the service), a word or two for how the page
   came (`rweb_browser::urlbar::Label`), the host in bold and the path after it. A host with less room than it
   needs is cut at its beginning, for its end says whose site it is and anyone can choose how theirs begins.
   - What it says of how the page came has a place of its own and is true at any time. It is `https`, or
     `dev http` for plain HTTP to loopback, and `https` has the colour of a connection that is protected only
     once the page came. A page that shows keeps it while it is loaded again. After a load that ended without
     its page it is `Not loaded`; `Not updated` while that page as it was before still shows; `Not secure`
     where whoever answered did not prove to be the site; `Not complete` of a document whose rest did not
     come; `Not opened`; or `Crashed` (`rweb_browser::trouble::in_a_word`). No word of a server is ever in the
     header: why, and what the server said of it, is in [the page area](#where-there-is-no-page), or in the
     row below the header where a page still shows.
   - Until something came back from the site (`BrowserTab::is_reached`) the badge says `Page`, faintly. A
     click on it opens what is known of the page right below the header: that it is made for rweb and drawn
     by the browser, or a web page shown by the system's web view, and whether the connection is protected or
     goes to this computer only; in a debug build, an HTML page's offers "Open web inspector" too. Below that
     is [what of the page can go to another service](#from-a-badge). Escape, its button or a click beside it
     closes it, and so does its square's leaving the screen; [Overlays](#overlays) says what it does to the
     keyboard. The badge is derived from the tab each time it is drawn.

   It is in one of four states, derived each time from what the user is typing and how the tab's load
   stands, never stored:
   - `Idle`: the page's address.
   - `Editing { text }`: the user is typing; [a line below says what enter does](#the-address-field),
     escape goes back. The menu of the field, with which one pastes, is part of that.
   - `Loading { progress }`: connecting, then loading the page, then, for an interactive page,
     loading and starting the page's module (or loading the HTML page in a web surface), with
     a line along the header's lower edge that says how far it has come. While nothing came back that
     is not known: a piece of the line runs along it, or stands where the system asks for less motion.
   - `Failed`: the load failed or the page was blocked. An address that is refused is no such state:
     it stays in [the field](#the-address-field), with the reason below it.

   **Reload**, its key and every "Try again" ask for the address the header shows, also where that did not
   come and an older page still shows. Where a redirect led to another site and its page is not all here, the
   header shows that site's address (`BrowserTab::asked`), and they go the whole way to it again. Of a page that
   an earlier run of the browser left and whose site leads elsewhere now, they ask for the
   [address that was left](#starting).
5. **Permission prompt** (see [below](#permissions)).
6. **What went wrong**, where a page still shows (`rweb_browser::strip::Strip`): what did not come, why, and
   what the user still sees: "Could not open /orders/9999: this page does not exist. You still see /orders."
   "Try again" is beside it where that can help, as in the page area. The same row says that a page came only
   in part, and that the user stopped a load. Its words are chosen by the kind of what happened, and none of
   them is the server's (`rweb_browser::trouble::as_a_clause`). Where nothing shows, the page area says what
   went wrong, and there is no row. [How a conversation stands](#how-a-conversation-stands) is said over the
   field of its next question.
7. **What the page may do** (see [below](#permissions)).
8. **Notice line.** Says that the site was updated and the page loaded again, or that the page
   is out of date (see [Guest pages](#guest-pages), Stale); why a page's module did not run;
   that an address opened in the system browser; that an HTML page's navigation or frame was
   not allowed; why a link leads nowhere, or why nothing of the square could be asked. The browser's words
   come first, then what a page had a say in, such as an address, without line ends or characters that turn
   text round, at most three lines of all of it (`rweb_browser::tab::said_in_a_row`).
9. **Page area.** An empty tab has a button there that opens [the composer](#the-composer). Documents scroll,
   their text in a column of at most 820 pixels at 100 percent ([The size of text](#the-size-of-text)), and so
   do conversations, each with the [field of its next question](#reading-a-conversation-and-asking-on) below
   it; interactive pages are laid out in the area's flow, and scroll when they are taller
   ([Scrolling](#scrolling)); scenes fill it. An interactive page's renders arrive as view batches (a
   snapshot, then patches), which the tab applies to its tree (`rweb_runtime::view::ViewReader`) within the
   format's limits; the window draws that tree, each node as one function of its properties says
   (`page::draw`: a box with its `BoxStyle`, text, or, for an element the browser does not know and has no
   fallback for, its children in its place; a property it does not know is ignored; the controls as [Page
   controls](#page-controls) says). A click sends the clicked node's id back to the page. A batch the tree
   refuses never changes what shows: the last good frame stays, with a row above it saying so, and the tab
   reads as failed until a render draws again; a page past a limit on its first frame shows the error page.
   While the page has failed since it last showed, the last good version stays with a row above it saying what
   failed, also when that is a stream of another protocol major, which is refused at its header (`PROTOCOL.md`
   section 6). Where there is no page, the browser says why in plain words ([Where there is no
   page](#where-there-is-no-page)). An HTML page shows in a web view placed exactly over the area (on macOS;
   elsewhere a page saying this build cannot show it); under the web view, and while it is hidden, the area
   names the page's title and address.
10. **Comparison**, while several squares were asked the same: a strip, or, once it was opened, a panel with
    [what they answered](#comparing-answers).
11. **Devtools drawer**, while open. It takes at most half of what the bar leaves of the window, and less
    where the rows above the page of a square that is alone need more. Its first row says which page it is
    about; below that are three columns, or one where there is no room for them.

Plain HTTP is refused off loopback, in the URL bar and in links and `Navigator.go`.

### Titles

A tab is called what its page calls itself (`BrowserTab::title`, `rweb_browser::title`): a document's title, or
else the first heading of the first level, also of an interactive page; an HTML page's title. One that says
nothing, or nothing that can be seen, is called by the last two parts of its path and its host
(`orders/42 · shop.example`), or by the host alone. Never by what stands behind a `?` or a `#`, which can hold
what only the user is to see. Tabs of one desk with the same title have the last part of their path behind it
(`Tabs::titles`).

### Tips

Every button of the browser that shows only a sign, the badge, a tab and a desk say what they are while the
pointer rests on them: after half a second, and at once on the next one while the pointer goes along them. A
button whose word says all has no tip; the one that says how large the texts are has, for it does not say that
a press undoes that. A press, a key, a turn of the wheel, an overlay that opens, a drag and
another window that comes to the front send the tip away, and it comes back only once the pointer was
elsewhere. A turn of the wheel before it shows, or what glides on after one, only has the wait begin anew.
Which one shows is `rweb_browser::tips::ButtonTips`'s to say, and nothing of it moves or fades.
These are not the [tooltips](#page-controls) of a page, which are the page's words and lie over it.

- **What it says** is what the button is called for who cannot see it, and nobody is told of it a second
  time. The shield adds what the lock does: nothing new of a page goes to AI services then, and nothing new
  of a conversation to others, while its own service gets it with each question. It adds nothing while
  another lock holds the square back whatever its own is (`Tabs::is_held_back`): that of a square the
  conversation was told of, or of the one a passage is from whose results it shows. A desk adds how many tabs
  it has. A tab says the title of its page, of a very long one the beginning, and then the address, whose
  origin is always there to be read: a long path gives way first and then the title, and a host too long for
  all of the room is cut at its beginning. A page without a title of its own is called by its address, which
  is said once.
- **The key** of a command stands after that where it does the same as a click there: on a button of the
  active square, and of the stage where its move is the very one of the button. The button that closes a
  square is called by its key too, which closes the active one: the tip has it on that alone.
- **Where** (`tips::Room`): never over a page, where a web view would be over it. Below a bar at the top it
  lies in the row that is there, that of find or the headers. Below the stage and in a rail it stays in the
  bar, and that of a button in a header, in the row of find, beside a notice or in the first row of the
  devtools drawer stays in that row, over what else is there. That of a sign in an overlay stays in the
  overlay, under which no web view shows. The pointer goes through it.

### Where there is no page

A document or a scene that the user leaves stays while the next page of its origin loads, and when that is
stopped or fails. An interactive page does not, and neither does the page before it come back. Where
there is no page to show, the page area is the browser's, in words that `rweb_browser::trouble` chooses, and
nothing else does. It chooses them by the type of what happened (`TabError`, and in it the `FetchErrorKind`
of a request that failed) and never by an error's text. The host in them is the one of the address the user
went to, or of where a redirect led from there (`BrowserTab::asked`), and so is the path of a page that does
not exist. What a server wrote is quoted as the server's, on one line of bounded length, in quotes that it
cannot end.

- **Waiting.** Nothing for the first second, so that a page that is there soon is not announced. Then
  `Connecting to <host>…` while nothing came back, and `Loading…` once the server has answered, if only
  with its status and headers. From ten seconds on without an answer `<host> has not answered yet.`, with a
  button that stops the load. The time is that of the runtime's clock since the load began
  (`BrowserTab::wait`). A redirect to another origin goes on with it, and it is that host which is waited for
  then. A tab is drawn for this by a timer that is set to when the next change is due, and has none while
  nothing would change or while it is not on screen.
- **Stopped.** `You stopped this page` and which address was not loaded, with Try again, and Back where the
  tab has somewhere to go back to. This is a state of the tab (`LoadState::Stopped`), not an empty tab:
  reload loads the address, going anywhere else ends it, and the history is as it was. An HTML page in a
  web view is not among these: whether its load can be stopped is up to the web view (`WEBVIEW.md`), and the
  tab says what that reports.
- **Failed.** A title, one sentence, what the server said, if it said anything, and Try again where that
  can help. It cannot help where the same question gets the same answer: a page that does not exist, may
  not be seen, is too large or is nothing this browser can show, a rule that keeps it out, a server that does
  not prove to be the site, or a browser that is out of date itself. What kept an interactive page's module
  from coming is said as if it had kept the page. Some of the titles:

  | What happened | Title | Try again |
  |---|---|---|
  | Nothing listens at the address | `<host>` is not answering | yes |
  | The name leads to no address | There is no site called `<name>` | yes |
  | The answer, or the next part of it, did not come in time | `<host>` took too long | yes |
  | Whoever answered has no certificate that is valid for the host and trusted | The connection to `<host>` is not secure | no |
  | The connection broke or could not be made, or what came cannot be read | This page could not be loaded | yes |
  | The server answers with a status that is no error, and with no page | This page could not be loaded | where it says that it is at work on it (202) |
  | The server answers 404 or 410, or the page's stream says so | This page does not exist | no |
  | 401 or 403 | You may not see this page | no |
  | 500 to 599 | This site has a problem | yes |
  | The site speaks an older protocol major | This site is out of date | yes |
  | It speaks a newer one | This browser is out of date | no |
  | The page's code failed before anything showed | This page did not start | yes |
  | The page is made for a newer browser | This page cannot run here | no |
  | It came with nothing that this browser can run | This page cannot run here | yes |
  | The page is over a tab's memory bound | This page is too large | no |
  | What came is no page of any kind the browser shows | This browser cannot show this page | no |
  | The page made the browser panic, or a web page's process ended | This page crashed | yes |
  | The [fallback policy](#html-pages) keeps it out, or redirects lead round in a circle or to where the browser does not go | This page was not opened | no |

  Below them is a line, `Details`, that opens the text of the error as it was written. It is closed at
  first, and again for every new error.

  Where a connection is not secure nothing of the request was sent on it, and the browser offers no way
  around that. `rweb_browser::trouble::is_not_secure` tells it from the other failures, for the header.

All of it scrolls where a square is small, with the pointer or with the keys that scroll a page, and a button
that Tab goes to is scrolled into sight. The focus comes back to such a button as it does to a control of a
page, when its square is the active one again. Assistive technology is told the title and the sentence
together, and each button by its name.

### History

Each tab has one history across origins and engines (at most 100 entries). Following a link to
another origin closes the runtime tab and opens one for the new origin; back returns across the
switch. Back and forward within one runtime tab reuse its kept pages with no network; each entry
remembers which engine showed it and where its page was scrolled, and restores it. Which engine
shows an entry is decided again on every visit. A navigation that ends somewhere else after the
server's redirects records where it ended, except in a page an earlier run of the browser
[left](#starting). A place is of the page at its address: one that a site leads to from there begins at its
top.

A navigation started while another is in flight drops the older one: its response, however
late, changes nothing, whichever engine either went to.

### Closed tabs

`secondary-shift-t`, or "Reopen Closed Tab", has the tab again that was closed last, however it was
closed, and then the one closed before it. The last ten are kept (module `closed`): of each its history,
with the place in every page it was left at, or its conversation; how large its text was, whether it was
locked, which squares it leaves out, its desk and its place in the bar. A tab that never went anywhere is not
kept, nor is a conversation in which nothing was asked.

It is a new tab: its desk comes to the front, it is at its place in the bar, or as near to that as there
is, and it shows beside the squares on the stage, or in the place of the only one. It is locked before
anything loads, if it was. A conversation is there as it was, with what waits to be asked about and what the
user picked for it. An answer that was under way was stopped when it was closed, and its service is asked
nothing until the user asks. For all others it is the tab it was: a square that leaves it out leaves it out
still, what the user picked of it for a conversation is picked, and a lock that is put on it now holds back
what a conversation was told of it before it was closed (`AiConversation::came_back`).

In any other tab the page it showed is loaded, as going back to it from another origin does, and is scrolled
where it was left; back and forward go where they went. Nothing that ran in the closed tab is kept. Its pages,
their code, its web view and what was allowed for a page alone went when it was closed, so a page asks
again for that, and what was typed in it is gone. For a tab that is not had again nothing is loaded.

What is kept is in memory only and goes with the window: a tab that was closed is not there again at the next
[start](#starting).

### Starting

Started without an address, the browser has the desks and tabs again that were open when it was used last.
They are as they were left: the desks and which is in front, the tabs of each in the order of the bar, the
squares on its stage with their sizes, the active one, which tabs are locked, how large [the text of
each](#the-size-of-text) is, and which squares each leaves out. Of a tab its history is there, with the place
in every page it was left at, so back and forward go where they went. A desk with a single tab has that on its
stage. One that the user added is not there with nothing on it, unless it was in front.

- **What loads.** The squares of the desk in front, and in a narrow window only those that show. Every other
  tab waits, and loads when it is on screen for the first time; until then nothing is asked of its site. A
  page is loaded as going back to it is, and scrolled to where it was left, also when it does not come at
  first and is loaded once more ([Scrolling](#scrolling)). A tab is called what its page
  [called itself](#titles), or by where that is, until the page is there, also while it loads and when it does
  not come. A locked tab is locked before anything of it loads.
- **A search is not asked again** by a start: it is a service, and is asked for what the user asks it for. A
  square that was left at the results of one says "This search was not repeated", and one at a page that the
  results for a passage led on to on their site "This page was not loaded". Both have a button to load them
  (`Trouble::waits`), as `secondary-r` does. One that is not on screen loads as well when the user brings that
  very tab there: by its pill, with the keys that go from tab to tab, or by dragging it. When it only comes
  with its desk or its stage, or in the place of a square that went, it goes on waiting, and so does a square
  that is there already and becomes the active one. A search is known by the address that was asked for
  (`history::OfSearch`), also where its site led on from there, and where the browser has another search by
  then. Only where a web view was led on by itself nobody says so.
- **Where a site leads elsewhere**, as to the page to sign in at, the tab shows that page from its top, and
  its header and pill say what is there. The page it was left at is not lost by that: with its place and its
  title it is what is kept for the next start, however many there are, what is loaded again (`secondary-r`),
  and where back leads once the user went on from there. That is over when that page comes
  (`history::Left`). A page that moved for good is therefore asked for at its old address with each start,
  until the user goes on in that tab.
- **What does not come back** is all that ran or was typed in a page: its state, what is in its fields, what
  it was allowed. Cookies are [in memory only](#cookies), so a page behind a sign-in asks for that again (a
  web view on macOS [keeps its own](#storage)). Nor do the [closed tabs](#closed-tabs), what a desk
  remembers of the stage before, and what is typed in the browser's own fields.
- **A conversation** comes back as one with the same service in which nothing was asked. Its first question is
  in [its field](#reading-a-conversation-and-asking-on), and nothing is sent before the user presses Enter.
  Where the user only had a passage explained the field is empty, for these words are the browser's and mean
  nothing without the passage. The answers are gone, the questions after the first too, and what went with
  them. One that was told of a tab that is locked, or was when it was closed, does not come back: what was
  asked in it can say what that tab does. For the same reason one that does is off limits with the tabs it was
  told of, as before: when the user locks one of them now, nothing of it goes to another service, and it does
  not come back the next time.
- **The results of a search** for a passage that was selected in a tab are off limits with that tab, as
  before, also when it is locked only now. What they are for is in their address, so that goes for them
  wherever they are. Where the search is one of the user's own that is not there any more, it goes for the
  pages at those very addresses, until it is there again. What the results led on to on their site is off
  limits with that tab too, in the tab where they did, and so is what that leads on to.
- **A tab that was closed** is not there again, and what it was to the others is: the results for a passage of
  one that was locked when it was closed stay off limits, and what a conversation left out it goes on leaving
  out, with the results for a passage of that. (`desks::Described::closed` counts such tabs, and says nothing
  else of them.) But only what is in the history of an open tab is known as such results. Once no tab has them
  the next start knows nothing of that passage, and the same words looked for again are the user's own.
- **A window with nothing** but an empty tab has [the composer](#the-composer), as on a first start.
- **With an address**, that one page shows alone, and nothing is kept of what is open in that window. What was
  kept before stays as it is, for the next start without one. The same holds of a smoke run.
- **Two browsers at once.** The first that is started without an address has the tabs. A second one starts
  with an empty window, keeps nothing, and says so on the standard error. It waits up to a second before
  that, for the first one may just be ending: a browser that is quit and started again at once has its tabs.
- **To start with an empty window**, remove `session.json` ([below](#storage)) while the browser is not
  running.
- **An address that does something** when it is asked for, or that is good once, as a link from a mail can be,
  is asked for again like any other when its square is on screen at a start.

A start takes no longer for the tabs that wait: they are a history and a title, and no page.

`Tabs::described` says all of that plainly (`desks::Described`, with a `tabs::Holds` for each tab), and
`Tabs::have_again` makes tabs of it, of which none has loaded anything (`BrowserTab::waits`). The desks know
nothing of a file, and trust nothing of a description: what does not fit is left out. A program that shows a
`BrowserWindow` has none of this unless it gives the window a file (`BrowserWindow::with_session`).

### The size of text

"Larger Text" (`secondary-=` or `secondary-+`), "Smaller Text" (`secondary--`) and "Normal Size"
(`secondary-0`) are for the page of the active tab, and are in the [menu](#commands) too. The steps are 50, 67,
80, 90, 100, 110, 125, 150, 175 and 200 percent (module `text_size`). A header says it while it is not 100, with
a button that has it back to that: "Text 125%, back to normal". In a header without room for a path, or where the
host leaves none, the button is left out, and the command does the same.

- **It is the tab's**, and not the page's: whatever address the tab goes to, back, forward, reload, in the bar
  and on another desk it stays. A tab that was closed has it again when it is [reopened](#closed-tabs), and so
  has each tab when [the browser starts again](#starting).
- **A new tab** has the size of the one it is opened from: for a link, wherever that opens and however it was
  opened, a result of a search or the source of an answer; for a passage that is looked for or asked about, the
  same question to another service, and what is asked in its address field and opens beside it. Who needs larger
  text in the one needs it there too. An empty tab, and one for what is asked for in
  [the composer](#the-composer), or of several services at once, begins at 100. A tab that is there already
  keeps the size it has: the next result of a search opens in that of the last one, and the composer goes to an
  empty one.
- **An HTML page** is shown larger or smaller by its web view, pictures and all. A web view that is made for the
  tab later, for a reload or after it slept, is so from its first page on. Not every platform has web views
  that can do that ([`WEBVIEW.md`](WEBVIEW.md#per-platform)): there the three commands are shown and cannot be
  done now, and the header has no button. The tab keeps its size for the next page.
- **A document**, and what is said in [a conversation](#a-conversation), has all its text, the room
  around that and the column it stands in at the size (`FLOW.md`, "Another size of the text"). Its images have
  the size they have, up to the width of the column.
- **An interactive page** is the same page, larger or smaller, whether it runs as a guest or on its server:
  each length it says of a node, its images and controls, and what the browser adds, the room in a button or
  a tooltip, its dialogs, popovers and menus. A line that is there stays a pixel thick at the least. The
  page is told nothing of it. `page::Draw::at` is the one place where its lengths become those of the
  window. Of the toolkit's controls a few lengths are in pixels and stay: the line around a field
  and its corners, and the switch, of which the nearest of its three sizes is taken. The corners of a checkbox are as round at every
  size, so it gets no smaller than at 80 percent: it would be a circle then, as a radio button is. A field of
  several lines that nobody is writing in is as far into its text as it was; where its lines break elsewhere
  at the size, it is near that.
- **A scene** stays as it is. What the browser says over it goes with the size. So does all that it says
  [where there is no page](#where-there-is-no-page).
- **The reader stays where they are.** The first line in view begins at the same height at the other size, or
  the line that has its first letter then, for a long text breaks elsewhere. Where no line begins in view, as
  in front of a picture that fills it, that part of the picture stays. That is so in a document, in a
  conversation, whose answer is followed on as it comes, in an interactive page and in every scroll
  container and dialog of it, also in one that is out of sight. What scrolls from side to side is as far
  along as it was. What is at its top stays there. A container is not as much higher as its text is longer:
  where the first line of the page is in one, the container has it in sight, whatever it has to scroll for
  that. Several steps before the next frame are one, and a size that comes back shows what it showed. Where the
  user went away in between, or quit, the line can have begun a little before its letter: then that much is
  above it. A document goes on from the place it was gone back to, so that is so once; in an interactive
  page it can be with each time, until a line begins with the same letter at both sizes. What is selected, what
  find found and the hit it is at, the link with the keyboard's ring, and a field with its caret and what is
  being composed in it are as they were, and nothing scrolls for them.
- **The history** keeps the size with the place in a page ([Scrolling](#scrolling)): a page that is gone
  back to at another size begins with the line it was left at, or with that part of the picture. If that is in
  a container, it is in sight there. A size that is chosen before the page is as far down as it was changes
  nothing of that.

The browser's own rows, menus and fields stay as they are, and so does the bar at the side of a page. An arrow
key and a wheel that turns by lines move an interactive page as far as ever, and a document or a conversation
by a line of its text, at its size. `BrowserTab::text_size` says the size, and `BrowserTab::set_text_size` and
`set_text_percent` change it, of which the last refuses what is none of the steps. A window's pages are drawn
by `BrowserWindow::text_size`, and `BrowserWindow::set_text_size` is the way to change that of one.

### Scrolling

An interactive page taller than the page area scrolls, up and down. Where it is scrolled to is the
browser's (`rweb_browser::scroll::Scrolls`): the page is not told, and cannot ask or set it.

- **Input.** The keys above, the wheel, and two fingers on a trackpad. A bar at the right side says
  where the view is while there is more than it shows; it cannot be dragged.
- **The focus.** What gets the focus with the keyboard is brought into view, by the least it takes;
  so is a text field typed in after it was scrolled away. What the pointer pressed stays under it.
- **Find.** A match gone to is brought into view in the same way, once, unless it is in view already:
  whoever scrolls away from it is left there.
- **Scroll containers** (`docs/VIEW.md`, section 16) scroll what is in them, up and down or from
  side to side. The wheel moves the innermost one under the pointer that scrolls its way and is
  not at its end, so at its end the next turn moves what is around it. The keys above do the same
  from what has the focus outwards; they move only what scrolls up and down. A container that
  holds more than it shows, and shows nothing that takes the focus, takes it itself, so it can be
  reached and scrolled with the keyboard, Space included. The focus, or a match, is brought into view in
  every container around it. Where a container is scrolled to is not kept in the history: it is at its top when
  the page is gone back to, but for a line in it that the page begins with at another size of the text.
- **History.** The place is kept when the page is left, and restored when the user goes back or forward to
  it, in its history entry, as a document's is, or [starts the browser again](#starting). So it is when a
  page is loaded again of which only a part came, or whose program did not run. Any other visit begins at
  the top, and so does a whole page that is loaded again. In a page with long lists the place is a row and
  not a number of pixels. Its lengths are the page's own, those at 100 percent, and the entry has [the size of
  the text](#the-size-of-text) too, with the line the page began with, or the part of a picture
  (`history::LeftAt`): at another size that is where it begins again, if the page still has that text or
  picture there. What the page says there is not in what is kept when the browser quits: an interactive page
  whose size is another than that of its place is as far down then as it was, in its own lengths.
- **A place that is not there yet** is waited for. The view is as near to it as it can be, and what is kept is
  the place and not where the view is meanwhile, so nothing is lost when the user leaves or quits then. An
  interactive page waits until the row it was left in was drawn, which can be higher than its list says, and
  until there is enough below the place: a page may get its content only after it started. At another size than
  it was left at it waits for its line in the same way, also where it ends too soon for that until its text is
  larger again. One that is as far down as it was, and does not have that line, goes on with the first line in
  view when its text gets a third size, and does not go to the line if that comes later. Nor does a page follow
  its line once it is there: what comes above it after that, as a `picture` whose size is known only with its
  bytes, moves it down. A document waits while it [arrives](FLOW.md#a-place-that-was-kept).
  When the user scrolls, or does something with what is there (as to press in a document, or to go to a link or
  a match, also one that is in view), the page stays where they have it. But a document that is too short at its
  size for the line it was left at, and in which they only went to what is in view, has that line at its top
  again at a size that has room for it. A page that has less to it than it had is at its end, and still kept
  where it was left, until they do.
- **Another width.** The line at the top of a document stays there when its square gets another width. But
  one that is shown where an earlier run of the browser left it stays at that place when the window gets
  another width, until the user scrolls or gives the square another one: a window that fills the screen does
  so only once it is open. An interactive page keeps its row, or its distance from the top.

**Long lists** (`docs/VIEW.md`, section 16) are drawn as they say: each row at its place, with
empty room for those that are not there, and the page is asked for rows when one within the height
of the view above or below it is missing. At most one question goes out per frame drawn. A list
that holds what is needed asks for nothing, however far it is scrolled within that.

- **The place** is a row, and how far into it the view begins (`scroll::Scrolls`), and the offset
  is worked out from it in the layout of each frame, with the real heights of the rows drawn. So
  nothing moves when rows above the view come, go, or turn out higher than they were thought to
  be. The end of a list whose last rows were never drawn is where they were thought to end: after
  End, once they are there, it may be a little further.
- **While rows are on their way** the user goes on scrolling, over empty room if they outrun them.
  No row is drawn where another belongs.
- **A page that does not run** (its server's first frame while its module is on its way, one that
  could not start, one that stopped) has its lists as the rows they hold, and what they say of the
  others: how many there are, and the link to them.
- **The focus** leaves with a row that is taken out while it has it.
- **What a closed disclosure hides** (section 17 there) is not drawn. A list that is hidden, itself
  or with what it is in, is asked no rows for; when it shows again it is asked for those in view, and
  its rows are as high as they were. A row that is hidden has no height. A container that is hidden
  stays where it is scrolled to. When a list the page was scrolled into is closed, the page stays as
  far down as it was, or is at its end. The focus leaves what gets hidden, and the keys then scroll
  the page. A page gone back to that was left in a list which is closed now is at the end of the
  list above that one, or at its top when there is none.

### HTML pages

Every address goes to the Rust engine first. When the server answers with an HTML page, the
fallback policy decides: the page is shown in a web surface (an isolated web view, placed over
the page area), opened in the system browser (the tab stays where it was), or blocked (the page
area says why; nothing of the page is read). The web view is WebKit's on macOS, part of the
`gpui` build; Windows and Linux builds have no web view backend yet, and there a page the policy
would show says that this build cannot show it. A redirect to another origin is
followed as a new navigation there, as a cross-site one when the site changes (at most 10 such
redirects, and never round in a loop).

When an HTML page goes to an origin known to serve rweb frames (the end of a sign-in at another
site, say), the browser stops it, brings the web view's cookies for that origin into the
profile's jar, closes the web view and opens the address in the Rust engine. A request of the
page for a new window opens in the same tab (or outside, as the policy says). When the web
page's process ends, the tab shows it crashed; reload opens it again. Each window keeps at most
8 hidden web views live; past that, the least recently used sleeps and is made again when its
tab comes back. The rules are in [`WEBVIEW.md`](WEBVIEW.md#in-the-browser).

On macOS:

- The window tells each web view where its tab's page area is on every frame, and moves it only
  when the area or the display's scale changed: window resizes, a square's new size, the find row,
  prompts and the devtools drawer change the area, never cover it. What is clipped of an area does
  not count.
- Nothing is drawn over a page area but an [overlay](#overlays) of the browser's, and what the user drags,
  with the mark of where it goes. Meanwhile the web views are hidden and the areas show the page's title
  and address instead (no image of the page). They show again once each is in its place. Text field menus
  and the file dialog are windows of their own, above the web view.
- A web view is shown exactly while its tab is on screen, from when the window has drawn the tab's
  square and told the web view its place. While the tab flies there its card is drawn and no square,
  so the web view shows once it landed. It is as large as what shows of the page area while its
  square goes to its place. Where that square crosses another one on the way, over it or under it, the
  web view hides as it sets off: it would be over the header of the other, and over what a page asks for
  there. It shows again once they are apart. Where one tab alone takes the place of another, it
  shows there at once. Making another tab the active one moves the keyboard focus back to the
  window; closing the tab, or handing the page back to the Rust engine, closes it.
- A click into a web page is the platform's, and the window is not told of it. It asks which web view
  has the keyboard focus before it acts on a key, when a web view sent something and when the pointer
  is over the window's own parts again, and makes the square of that one the active one.
- The shortcuts work while the web page has the keyboard focus. Command keys reach the
  browser's own key handling before the page's; the window takes them from the page when its
  own URL bar or find field was focused before the click into the page, and sends the edit keys
  (`secondary-c`, `-x`, `-v`, `-a`) on to the page. The application's menus offer the
  same commands ([Commands](#commands)). An overlay takes the keyboard from a web view and gives it back
  when it closes. A web view that cannot be made shows the page as not shown, and reload tries again.
- The web page cannot open windows (the tab judges the address instead), ask for permissions
  (refused) or download files (cancelled).

### Overlays

What the browser itself draws over the squares is an overlay, and one is open at most: the engine
popover of the badge, the sheet of shortcuts (`secondary-?`), [the composer](#the-composer), the browser's
menu, the menu of [what was pressed](#the-menus-of-the-right-button) with the right button, or the question
before it [quits](#quitting). It is drawn over all of the window and has the keyboard from the moment it opens:

- Tab and Shift-Tab, and Up and Down, go through its buttons and to nothing else, and in a menu Home and End
  go to the first and to the last. No page hears a key, and none takes the focus, whether it loads, opens a
  dialog or goes.
- Escape closes it, and so does a click beside it, with any button, which does nothing else: no page hears
  of it, and no other square becomes the active one. A tooltip goes when it opens.
- What it is about takes it along: the popover goes with its square, the menu of a tab with the tab, that of
  a page or a link with the square, or when something else takes the place of that page: another one, an HTML
  page, or what is said of a failure. It goes too when the next address fails and this page shows still, for the
  tab is not at its address any more, but not when the rest of the page itself does not come. While that is on
  its way the menu stays, unless it is of another site: then the page is gone from the start, and a link of it
  leads nowhere there.
- Then the keyboard is where it was: in the page, or the web view, of the active square, in the field of
  find, on an answer to what the page asks for, on a tab or a button of the browser's, or in an address, which
  is typed on. Where nothing had it the keys are the page's again, and a document that shows has it.
- A [command](#commands) closes it and gives the focus back before it does anything, whether it comes by
  its key, by a row of the overlay or from the application's menus. So it does what it does with none
  open. One that cannot be done now does nothing, and the overlay stays. A key that opens an overlay
  puts it in the place of the one that is open.

The composer has a field of its own: cut, copy, paste and select all are that field's while it is open,
and so are Left and Right while the caret is in it, and Up and Down while there is a line for it that way.
On its buttons Left and Right go to the next one, as Up and Down do.

The engine popover is below the header of its square, and inside the window however small that is. The
menu is beside its button, which is the last one of the bar at whatever edge that is, and leaves the
button in sight. The sheet is in the middle of the window, in up to three columns. Where the window is too
small for all their lines they scroll: with the wheel, by themselves to the row that a key goes to, and with
the keys that scroll a page, but for those that go from row to row, and Space while a row has the focus,
which it presses. The question is in the middle too.

A row keeps its place whether it can be done now or not, so that a hand finds it where it was. One that
cannot is no button then: it is faint, no key stops at it, and its label ends with "not available now".

### Quitting

"Quit rweb" (`secondary-q`, the menu, the sheet of shortcuts, the application's menus) ends the browser, and
so does the frame around the window when it closes that. Either closes every tab: what runs in the pages is
gone, and what is typed in them. So while more than one tab holds something, on all desks together, the
browser asks first: "Quit and close 7 tabs?", with "Cancel" and "Quit". A tab in which nothing was opened or
asked yet holds nothing. With one tab or none that does, it ends at once.

Below the question is what becomes of the tabs (`quitting::afterwards`):

- "They open again the next time you start rweb.", as [the next start](#starting) has them, and how many
  conversations lose their answers: "2 conversations lose their answers.". Where some cannot be kept it says
  how many are: "Only 5 of them open again the next time you start rweb.". A conversation that was told of a
  locked tab is not: "1 conversation is closed for good: it was told of a locked tab.";
- "They are closed for good." of a window that keeps nothing: it was started with an address, or while another
  browser had the tabs, or the file with them could not be had or was [left as it is](#storage);
- "They may not open again: what is open could not be saved." while the file cannot be written. It is written
  as the question comes up, so that this is known.

- "Cancel" has the focus and shows it, so Enter cancels, as Escape and a click beside the question do. The
  focus is then where it was: in the page, in find, on an answer to a prompt or on a button of the browser's.
  The second click of a double click is no answer, and the menu of a text field closes as the question
  comes up.
- `secondary-q` or the frame's button once more changes nothing while it asks. Another command closes the
  question, as any [overlay](#overlays), and does what it is for. "Quit" always quits.
- It is for the tabs there are now, also if one goes while it asks.
- A smoke run is never asked.

Nothing is asked when the platform ends the program by itself: "Quit" in the Dock's menu on macOS, the end of
the user's session there and on Windows. GPUI tells of that only once it is decided. What the
[browser keeps](#storage) is written then too. Of a signal that ends the process nothing is told, and what
changed in the last two seconds before one is not kept, nor a title that changed in the last quarter of a
minute.

## Desks and the stage

Several pages can show at once, as squares on a stage. What follows is the model of it, without a
window; what the window makes of it is [further down](#the-stage-in-the-window). In the window the
pointer drags tabs, squares, gutters and the bar, the buttons in the bar and in the header of a square do
the rest, and there is a [command](#commands) for each of it but one: a square alone goes to the bar, and
leaves the stage empty, only by the menu of its pill or dragged there, and only while another tab is in the
bar: the only page of a desk stays where the user sees it. A program does it with
`BrowserWindow::apply_stage`.

A window has desks, three at first and at most nine, one of them in front. A desk has its own tabs,
in the bar's order, and its own stage. Some of its tabs are squares on the stage, at most four; the
others are docked in the bar. `Tabs::desks` says which, and `Tabs::apply` is the one place that
changes it: it takes a `StageMove`, and answers with what the window has to carry out
(`StageEffect`: what flies, which tabs came and went, what a tab has to load) or with why it cannot
be done (`StageRefused`), and then nothing changed. The window keeps no second copy of any of it.

- **The split tree** (module `bsp`). The stage is halved, and each half may be again. A split has an
  axis and a ratio (0.18 to 0.82), so the squares never overlap and always fill the stage.
  `Desks::layout` gives the rectangle of each square and the gutters between them. One square alone
  goes from edge to edge, with no border and no round corners. Several are framed, and so is one in a
  narrow window or while a tab is pulled out of the bar.
- **Dropping.** `detect_drop` says what a tab dropped at a point does: near an edge of a square (the
  outer 26 %) it splits it on that side, in the middle the two change places. A tab brought on the
  stage without a drop goes beside the square that was active. `spatial_neighbor` finds the square
  the focus goes to with an arrow.
- **A wide stage.** Where the stage is at least 2140 pixels wide (the window's width, less a bar at its
  side), three squares are three columns of a third each. So they are when they are spread evenly or come
  from the bar together, and a third square that comes without a drop beside two side by side is a new
  column at the right edge, while the two share the rest as they did.
- **A full stage.** A fifth square docks the one that has been on the stage for longest, never the
  active one nor the one it goes beside (`StageEffect::AutoDocked`). One that was dropped on a side goes
  there; any other takes the very place of the one that goes, so the rest stay as they are.
  `Desks::would_dock` says which square a move would dock. No page is closed for it, and it is as it was
  when it comes back.
- **What the stage was before.** When one of several squares gets the stage alone (`StageMove::Solo`), or a
  new tab does (`StageMove::OpenGroup`), the desk remembers the stage: how it was split, with its sizes,
  which square was active and which ones a narrow window showed (`Desk::before`). `StageMove::Spread` puts
  exactly that back, and the square that was alone goes to the bar if it was not one of them. Closing the only
  square puts it back too, unless
  another one had the stage alone right before that: then this one has it again, also when a tab of another
  desk was moved to this one meanwhile. So a new tab that is closed
  again leaves the stage as it was, whatever that was. It is remembered while there is one square,
  whichever that is, or none, and forgotten once the user has several there again some other way. A tab
  that is closed is taken out of it, and one square is no stage to go back to. Without it `Spread` brings
  the first docked tabs, as many as there is room for, and spreads the squares evenly.
- **What was put away last.** A docked tab remembers the stage it was taken from last. `StageMove::BringBack`
  puts it where it stood there: on the same side of the same squares, with the share of the room it had. When
  a square is on the stage that was not there then, which may have its place, it comes as any tab does
  without a drop. `Desk::put_away_last` says which tab it is; of several that went at once it is the one
  that was active. It is also the one that comes when the only square is closed and no stage is remembered.
- **Results of a search.** `StageMove::OpenSearchResult` opens a result beside its search, which
  keeps 44 % of the room and stays active. The next one opens in the same square, whose history goes
  back to the one before. `force_split` opens it in a square of its own. The link is read from the
  search page (`BrowserTab::read_link`) and opened as one that page's user followed
  (`BrowserTab::open_link`), so it carries the cookies a link carries: to another site, none that is
  `SameSite=Strict`. This is for a search page the Rust engine shows. The links of an HTML page are
  its web view's: `read_link` refuses, and a result clicked there opens in the search's own square.
- **A link in a tab of its own.** `StageMove::OpenLink` opens a link of a square beside that square, where
  it is the active one, or in the bar, and then the stage stays as it is. Which link of
  a square opens this way is in [Links beside](#links-beside).
- **Another desk.** `StageMove::MoveToDesk` takes a tab to the bar of another desk, where it is the last one.
  It is the same tab: its page goes on, and its lock and what it was told not to read stay. The desk in
  front stays in front, with what closing the tab would leave there.
- **The lock.** What a link of a locked square opens is locked too, before it loads. A locked square is read
  by nothing but the user: `Tabs::read_square` is what hands one square to another, or to what acts for the
  user, and it refuses (`ContextRefused::SquareLocked`). It refuses too what is not on screen, what the
  reading square was told not to read, and anything to a square that was closed meanwhile or whose desk is
  not in front. So nothing new of a locked square goes elsewhere. What a conversation was told of it before
  stays there, and [its service gets that again](SECURITY.md#ai-services) with each question.
- **A narrow window** (at most 740 pixels) shows the active square, or it and the next one, one above
  the other; a search result that would not show beside its search is active instead of it. The desk's
  splits stay as they were for when the window is wide again. A bar on the left or the right is at the
  top meanwhile.
- **Motion** (module `flight`). A tab flies between the bar and the stage along a curve that depends on
  the edge the bar is at, and a square goes to its new place on a spring, at once while a gutter is
  dragged. `StageMotion::settle` is told what the stage is and what flies in one call, and has each card
  begin where its tab is by then and look as that does, so one sent back in the air turns round there,
  and one whose tab is on the stage again without a flight is gone. `StageMotion::crossing` says which
  squares lie over each other at a time. All of it is computed from the times the caller gives; nothing
  there reads a clock. What the window draws of it is [below](#the-stage-in-the-window).

What is on screen (`Desks::on_screen`) decides the rest: what is fetched and connected to ahead, what
may be read across squares, what the stage's find counts, and which web views are to show
(`Tabs::web_on_screen`). `WebSurfaces::set_shown` shows them all, each in its own square
([`WEBVIEW.md`](WEBVIEW.md)). A tab is hidden (`BrowserTab::set_hidden`) exactly while it is not on
screen, on whatever desk it is.

### The stage in the window

`BrowserWindow::apply_stage` makes a move, and what hangs on it follows: pages are made, hidden and
closed, web views shown and hidden, timers set, a search result loaded.

- **Drawing.** Every tab on screen is one square, with its header, its prompts and its page. One alone
  fills all that the bar and the find row leave of the window, as [Chrome](#chrome) says. Several are framed, where
  `Desks::layout` says (`BrowserWindow::stage_layout` in the window). That is worked out from the window's
  size and not measured, so the first frame after a move is right. Their corners are round and their
  borders thin, that of the active one stronger, and strongest that of the one whose pill the pointer or the
  keyboard is on. A stage with nothing on it has dots, and says how a page comes there.
  The find row is above the stage and has a fixed height. [The comparison](#comparing-answers) of answers and
  the devtools drawer are below the stage and take at most half of what the bar and that row leave, so that in a
  short window too the headers and prompts are there: the drawer gives way to the comparison. `stage_layout`
  reckons with that for one square too, which is higher than it says only where the drawer gives way to the rows
  above its page.
- **What moves.** A square whose place changes goes there in a fraction of a second, and what is in it
  is laid out once, as large as it will be there: a page keeps its place and is cut where its square
  ends meanwhile. Nothing of it closes for that, a menu whose anchor is cut off neither. Beside a page
  that is smaller by then its square has the ground of the page, as far as the page goes, where that has
  one of its own (`PageOutput::ground`), and is white else. A tab that comes on the stage or leaves it flies between
  its pill and its place as a card with the engine's badge and the title, over everything; its square is
  drawn once it landed. It lands on its pill also where the row of them was scrolled meanwhile, or at
  the end of the row the pill is beyond. A pill that caught a card has a ring for a moment. Nothing
  flies where one page alone takes the place of another, nor over another desk, nor for a tab that is
  closed. When the window is resized, the drawer opens or the bar goes to another edge, the squares are
  in their places at once, and so is a tab that was on its way. `BrowserWindow::is_moving` says whether
  anything is on its way, or a ring shows: no frame is asked for while neither is. The system's setting
  for less motion is followed on macOS, Windows and Linux desktops, as GPUI Kit reads it: everything is
  in its place with the next frame then. A change of it is noticed at once on Linux, and elsewhere when the
  window is the one in front again. A program that embeds the window can say so itself
  (`App::set_reduce_motion` of GPUI).
- **The pointer on the way.** Where squares cross, or a card is over the stage, only the uppermost hears of
  the pointer: a click never counts for a button, or an answer to what a page asks for, that something
  lies over. A press on the card of a tab that comes has that tab be there at once, as the active square, and
  does nothing else; one on a card that goes to the bar does nothing. Over the bar a card takes no press: a
  second click on a pill counts there.
- **The bar** has a fixed height, or a fixed width as a rail (`Desks::bar_edge` says at which edge it is).
  Its pills all have one width: as much as there is room for, from 90 to 190 pixels, or that of the rail; a
  title that does not fit is cut. Only where the least does not fit do they scroll, and an end of the row that
  hides something fades. The rest of the bar stays in sight. While the pointer is on the bar a tab that is
  closed there leaves the others as wide as they are, so the button that closes the next one comes to the
  pointer. The pill of the active tab is scrolled
  into sight when another tab becomes the active one and when the bar changes, and one the keyboard comes to
  is too. It stays in sight when a button comes behind the row. One that the user scrolled away is left there
  until it is clicked, or a key of the row goes to it. What shows of a bar's row stays where it is when a pill
  before it comes, or goes. Pills far out of sight are not made, and their room is kept, so that a frame takes
  little longer for them; assistive technology is told of all.
- **What goes on in a tab** shows on its pill while it is not on screen, each by a form of its own: a large
  dot when its page asks for a permission, a `!` when its page did not come, a ring while it loads or the
  service of its conversation answers, and a small dot when the page or the answer came since the tab was last
  seen (`Tabs::meanwhile`). The request waits, and nothing is granted. The dot of a desk has a ring around it
  while a page there asks (`Tabs::asks_on`). A locked tab has a shield. The browser draws these after the
  title. The title, and what stands before it, are all on a pill that a page or its site chooses, and no sign
  of the browser's ever stands there.
- **The icon of a site** (module `site_icon`) stands before the title, 16 pixels a side, once it is there.
  Until then, and where a site has none, the first letter of its host stands there, so no title moves. The
  browser asks for `/favicon.ico` on the page's own origin when a page of it came and shows, after the images
  and models of that page, and once for every origin, however many tabs show it. An answer is waited for as
  long as a tab is at the origin. What came of it is held in memory, and never on a disk: for at most 64
  origins, of which those no tab shows go first. Where there was none it is asked for again when the user has
  a page of the origin loaded again. ICO, PNG and JPEG are read, told by the bytes: at most 256 KiB and 256 by
  256 pixels, and of an ICO the smallest picture of 32 by 32 or more, or else the largest. Anything else is no
  icon, and the developer tools say why. An icon as dark or as bright as its pill lies on a plate of the
  opposite colour; on the grey pill of a square beside the active one, that is only an icon with hardly any
  colour. Only a window made `BrowserWindow::with_site_icons` asks, as the browser's own is, and never in a
  smoke run.
- **Desks beyond the third** are there while they have something: one left with nothing but an empty tab goes.
- **Dragging** (module `drag`). A tab is dragged by its pill, and a square by its header too, where there is
  no button on it; by the address as well, which a click opens. A card with the tab's title goes with the
  pointer, after the badge of the engine that shows its page. The square it is stays where it was, faint,
  and a mark shows where on the stage the tab will be if it is let go of now, and says what comes of it:
  near an edge of a square it goes on that side of it (`Left`, `Right`, `Above`, `Below`), and in the middle
  the two change places (`Swap`), or a tab from the bar has the square's place, which goes to the bar (`Take
  its place`). A narrow window says what is seen there: whether the tab comes above or below that square, or
  takes its place, though that may stay on the stage. On an empty stage it has all of it. A square that has
  to go because the stage is full is faint meanwhile and says so itself: `Goes to the bar`. Where the tab comes in the very place of that one,
  the one is said below the other, and the card lies over nothing that is said. While a
  tab comes from the bar, a square alone on the stage has a frame, to show where the tab can go. A square
  whose header is let go of over the bar is docked, and the bar says that, unless it is the only tab of its
  desk. Beside the squares and on a
  gutter the nearest square counts, so a tab thrown to the edge of the window goes there. The gutter between
  two squares gives one of them more room, under the pointer. The bar itself goes to any edge of the window,
  taken hold of where nothing is on it: a mark as large as it will be there shows which. A window with no
  room for a rail has it at the top or at the bottom.

  Anywhere else nothing comes of it, and Escape gives it up: a gutter goes back to where it was. So does
  a release that the window does not hear, with the next move of the pointer. Meanwhile no page hears of
  the pointer, or of a key it bound, and no web view shows, since it would be drawn over the card. A
  gutter is beside the web views, which stay and follow. When the stage changes meanwhile, by a key or a
  page, what is dragged is dragged on, unless its tab is gone. A gutter is let go of where it is, and Escape
  does not put it back any more, when there are other squares or when they get other room: the window
  changed its size, or the devtools drawer opened.
- **Clicks.** A click on a pill makes its square the active one. A docked tab takes the place of the active
  square, which goes to the bar, so the stage stays arranged as it is (`Desks::to_show`); with command
  (control on Linux) held it comes beside the squares. A click on a dot brings that desk to the front, with
  its squares and what was active on it. A double click on a header shows its square alone, and the next one
  puts the stage back as it was. A double click beside the squares spreads them evenly, but for a narrow
  window, which shows them even anyway; on an empty stage it puts back what was there before, or brings the
  tabs in the bar. The button that closes a tab is no part of its pill to the pointer: a press on it that is
  let go beside it does nothing. Nor does the second of two quick clicks on it when the first was on something
  else, which may have brought the button under the pointer. So a double click closes one tab, and who clicks
  on closes one more with each click; one that closes a square does not lock the one that is left. The right
  button on a pill or on a page has a [menu](#the-menus-of-the-right-button).
- **The button at the end of the bar** says what it does: "Back to your 3 squares" while the desk remembers a
  stage of three, "Show Tabs Side by Side" while tabs wait in the bar and more squares can show, and else
  "Show Only This Square". A square alone has no button for that in its header.
- **The buttons of the mouse that go back and forward** do that in the square under the pointer, wherever on it
  that is, and make it the active one as any press does. On the bar, on a gutter and beside the squares they
  do nothing, nor under an overlay or while something is dragged. Those pressed on a web view are the
  platform's.
- **A page stays.** What belongs to a page (where it is scrolled to, its selection, the text and the
  caret in its fields, its menus, the camera of a scene, what its code holds) is the tab's. It is the
  same wherever its square goes, in the bar and behind another desk.
- **A press** with any button of the mouse makes its square the active one, and then does what it does
  there. Whatever it is on, a menu open in another square closes. One on a row or a button of the
  browser's, on the devtools drawer, on a gutter or beside the squares leaves the focus where it is in the
  square. A button in a header acts for its own square, also when the keyboard comes to it from another one.
- **An address** is [typed](#the-address-field) until Enter or Escape, until the pointer is pressed beside it, in whatever square on
  screen or part of the window that is, or until a key goes on from it into its page: Tab does, over the
  buttons beside it in the header, from which shift-Tab leads back to it. Only the button of the
  menu and the engine's badge can be pressed meanwhile: what they open can be of use for it. It is there
  again, half typed, when a key, a command or a move of the stage left its square and the user comes back.
- **The keyboard** is the active square's. Tab goes from the last control of a square, or the last link of
  a document, into the next one, which is then the active one, as is one with the keyboard on something of the browser's in it: a button of
  its header, an answer to what its page asks for. So a command is for the square where the user is. When a
  square becomes active, or the active one is on screen again, the
  focus goes to where it was in it: a control, a field with its caret, the document, an address half typed.
  The page does not scroll for that, and stays where it was read. A dialog that opened in a
  square that is not active stays in it and gets the focus when the square is made active, unless the
  user goes to something in it themselves. Text that an input method was composing stands as it is when
  the field loses the focus. While the user types in the find row no move of the stage takes the focus
  from it. What they ask or search for from a selection does: they go on in what that opened.
- **From the keyboard.** `secondary-alt` and an arrow go to the square on that side of the active one, and
  `secondary-alt-enter` shows it alone and then puts the stage back, as a double click on its header does.
  `secondary-d` docks the active one of several squares; beside one alone, or on an empty stage, it brings
  back the tab that was put away last, so pressed twice it changes nothing. `secondary-shift-d` brings that
  tab back at any time. `ctrl-tab` goes along the bar to the next tab and round at its end
  (`Desks::to_step`), and shows each as a click on its pill does, so every tab has
  its turn. All else that the
  pointer does with squares and with the bar is a [command](#commands): the active square moves to a side,
  or grows and gives way there, has the stage alone, the squares are spread evenly, or the bar goes to an
  edge. Enter on a pill does what a click on it does.
- **The short ways** of the keyboard are [below](#the-keyboard-in-the-window).
- **On the way.** A square that is not drawn yet has no focus: the window has it, so every shortcut works,
  and the active square has it again when it lands, unless something else was given it meanwhile. A key
  that may be for the page has the active square land at once, and then does there what it does: what is typed
  or pasted right after a click on a pill reaches the page that was called, and Tab goes on from what had the
  focus in it. The browser's own shortcuts leave it on its way, but for those that bring the user into it (its
  address, find, a prompt, and `f6` to its address, to a prompt or to the field of a question). A key held
  down since before the square took off does nothing in it. An address half typed is there again too.
- **An empty stage** has no active square: the active tab is one in the bar, which nobody sees. No key
  scrolls its page or copies from it, closes it or stops its load. A command for a page (reload, back,
  forward, the address, find, the engine popover) brings it on the stage.

### The keyboard in the window

- **A document** has the keyboard as soon as it is there, while nothing else has: after the start with an
  address, after one was typed or given up, in a new tab, and also when it comes late. So the keys that
  scroll do that at once, and `secondary-a` selects all of it. It takes the focus from nothing that has it, not
  from an address that is being typed or a button, and not under an overlay. Tab goes on from it to the
  next square, or to what is the browser's.
- **`f6`** goes to the next part of the window, and round: from the page to "Deny" of what it asks for, to
  the address, to the field of find while its row is there, to the active tab in the bar, to the field for the
  next question of a conversation, and to the page again, where the focus was, or to what a conversation
  says. `shift-f6` goes the other way. It is there wherever the focus is, also in a
  dialog of a page that keeps Tab, but for a web view, which has every key without `secondary` for itself.
  What is beside one of these counts with it, and in an empty tab its address is where a page would be. As a
  command does it closes an overlay first. The order is that of `rweb_browser::around::Part`.
- **Escape** on a button of the browser's gives the keyboard back to the page, once nothing is open that it
  closes. On an answer to what a page asks for it answers nothing. In the field for the next question, and on
  all that is below a conversation with that, it gives it to what was said, and what is typed stays.
- **Tab and the browser's own.** After the last control of the last page Tab goes on through the browser's
  buttons in the order they have in the window: the desks, the row of tabs and what is behind it before the
  headers, or after them where the bar is below or right of the stage; and square by square the header, the
  answers to what its page asks for and the rows below them. Then it is at the first control of the first
  page again. Shift+Tab goes the other way. On a button the keys that scroll a page do nothing. A dialog
  that opens in the active square while a button of the browser's has the focus takes it, so that Escape
  closes it. It takes it neither from an answer to what a page asks for nor while an address is typed, nor
  while something of the browser's is open over the page, and has it once that is over.
- **In the bar** the arrows, Home and End go along the desks, and along the tabs, round at both ends. Tab
  stops at one of each, the one in front or the active tab, and goes on from there. Enter or Space brings the
  desk to the front, or shows the tab as a click on it does, and Enter with `secondary` beside the squares.
  Delete closes the tab and goes to the next one, one tab for each press; on macOS the key that deletes
  before the caret does too. Once the last one is closed the composer is there, and after that the address
  field of the empty tab. `shift-f10` opens the
  [menu](#the-menus-of-the-right-button) of the tab, and the keyboard is on the tab again after that, or on the
  next one if a row took it away; a row that shows the tab gives it to the page.
- **For who cannot see it** every stop of Tab that is the browser's has its role and its name, which for a
  document is its [title](#titles). The desks and the tabs are two lists of tabs, and what a page asks for is
  an alert that says it. A pill is called by the title of its tab alone; that the tab is locked, and what goes
  on in it, is its description, in the browser's words. A menu is one, with its rows, and what is on or off,
  as a chip or a service in the composer, is a check box. The list has every tab of the desk, and one can be
  shown, or an answer given, from there also while it is scrolled out of sight.

## Search and AI services

The user can ask web searches and AI services from [the composer](#the-composer), from
[the address field](#the-address-field), [in a conversation](#a-conversation), about
[a selected passage](#a-selected-passage) and [from a badge](#from-a-badge). A search opens its results as
any page opens. An AI service is asked by the browser itself, and answers in a conversation that has a
square of its own. Nobody is asked anything before the user has that done, and who gets what stands there
before they do. What no service is told, whatever the user presses, is in
[`SECURITY.md`](SECURITY.md#ai-services).

| Service | Prefix | What it is |
|---|---|---|
| Kagi | `!kagi` | a web search |
| Google | `!g` | a web search |
| DuckDuckGo | `!ddg` | a web search |
| Search | `!search` | a web search of the user's own, once they [say where it is](#keys-and-configuration) |
| Claude | `@claude` | an AI service, which needs a key |
| Gemini | `@gemini` | an AI service, which needs a key |
| ChatGPT | `@gpt` | an AI service, which needs a key |
| Local | `@local` | an AI service on this computer, which gets no key |

Where the user names no search it is the one of their own that is asked, or DuckDuckGo while they have none
(`ProviderRegistry::search`). Where they name no AI service it is the one on this computer, unless they
[choose another](#keys-and-configuration) (`ProviderRegistry::ai`).

The model of all this needs no window: `rweb_browser::providers` has the services and what typed text means,
`rweb_browser::ai` the conversations, `rweb_browser::synthesis` what of a square is read and how answers are
compared, and `Tabs` what opens where and what goes along.

**What typed text means** is decided in one place, `ComposerInput::parse`:

- prefixes at its start name the services the rest goes to, whatever is selected; a word that only looks
  like one (`@property`) is part of the query;
- without a prefix, and with one service selected at most, whichever that is, one word that reads as an
  address is opened: a scheme with `//`, a loopback host, an IPv4 address (`0.13.6.1` is a version), a name
  whose last part is letters (`shop.test/orders`, not `1.100` or `and/or`), or any name with a port and a
  slash after it (`printer:631/`; `john3:16` and `16:9` are looked for). Text that starts with a scheme and
  has a space in it is refused like any URL the browser cannot open, unless an AI service is selected: a
  search is not told a URL by mistake;
- all else is a query for one to four services.

An address that is refused has a sentence of its own for each reason (`address::Refused`): plain HTTP to
another computer, with the same address over HTTPS to try; another scheme than those of the web; and what is
no address at all.

### The composer

A field for a search, a question or an address, over the squares. `+` opens it, and `secondary-t`,
`secondary-k` where the page with the focus did not bind that key for itself, and the button of an empty
tab. It is there too when the browser [starts](#starting) with nothing but an empty tab in front, and over a
desk that has nothing but an empty tab when that comes to the front, or when its last tab was closed or went
to another desk; not while something is dragged there, or find or another overlay is open. A new tab with
its address field is the command New Tab. Find stays open below it and what it found stays marked; [the
comparison](#comparing-answers) closes (`BrowserWindow::open_composer`).

Beside the field is a button that says what Enter does, in two words: "Open", "Search", "Ask Claude",
"Ask 3". Below it is a row of web searches and one of AI services. A press on one chooses it alone. The `+`
on it, or a press with command (control on Linux), adds it to the others, four at most, and `−` takes it out
again; one always is chosen. At first that is the user's own search, or DuckDuckGo where there is none. An
AI service that needs a key and has none says so there. **What is lit is who gets what is typed**, as
`ComposerInput::parse` has it: with `@claude` before a question that one alone, whatever was chosen.

Before anything is sent a line says all of what Enter does:

- "Asks Claude, over the internet. Only what you type is sent.": who gets it, where each AI service is, and
  that none of the pages that are open go with it. What a service needs before it can be asked is below;
- "Opens https://main.rs/, beside the active square." for an address, whichever service is chosen. A long
  one is cut in its path and never in what says which site it is. Below that is a row that does the other
  thing: "Search DuckDuckGo for “main.rs” instead". Down goes to it from the field;
- for what cannot be done, why.

Whether a key is there is looked up when the composer opens, once for each service, and nothing of the key
is kept.

Until Enter is pressed nobody is asked anything: there are no suggestions, and no connection is made ahead for
what is typed. Then an address or one service opens in the active tab if that is empty, else in a square beside
it. Several services take the stage, a square each, and the squares that were there go to the bar. "On a fresh
desk" has it open on a desk with nothing on it, a new one if there is none. The focus goes to the new square,
wherever it was before: into the page, or into the field for the next question. So it does from the popover of
the badge. A service without its key says in its square which one is missing, and the others are asked. When
nothing can open, the composer stays, with the reason and with what was typed.

A question can have several lines: Shift and Enter make one, and what is pasted keeps its own. The field
grows with them, up to six and as long as the window has room. A search looks for them as one line. The
Enter by which an input method ends a composition only does that.

Escape closes the composer and drops what is in it. A click beside it, or whatever else takes its place,
only leaves it: what was typed is there when it opens again, all of it selected, and what was chosen. No
page can open it, type in it or press in it. It is near the top of the window and as wide as fits, up to a
limit; where the window is low, what is below the field scrolls and the field stays.

### The address field

A click on the address, `secondary-l` and Enter on it open the field with all of the address selected, so
that what is typed takes its place; `secondary-l` again selects what is typed. A press in the open field is
one in a text: it places the caret, and nothing is selected any more. An empty tab opens its field
by itself when it becomes the active one, unless the composer opens over it, and once that is closed. What is
typed there stays while the user presses in that empty tab or goes to its button with Tab.

What is typed is the user's until they go somewhere: by Enter in the field, back and forward, or a reload.
A redirect of the load, or a page that goes to another one by itself, takes neither the field nor what is in
it. A press beside the field ends the typing at once. The line below the header goes with it only when the
button is let go, for the page moves up then, and what the user pressed is still under the pointer until that.

What is typed there is an address, a search or a question, as `ComposerInput::parse` says with the user's
own search selected, or DuckDuckGo while they have none. `Tabs::says` puts in a line below the header what
Enter does with it, by the same rule, and what a service lacks that it names. Nobody is told of it before: a
connection is [made ahead](#connecting-ahead) only for an address.

| The square shows | An address, a search | An AI service (`@claude ...`) |
|---|---|---|
| nothing yet | opens in it | is asked in it |
| a page | opens in it | is asked in a new square |
| a conversation | opens in a new square: what the user was told stays | is asked in a new square |

Several services take a new square each, as from the composer. What Enter can do nothing with stays in the
field (`Typing::Refused`), with the caret behind it and the reason in the line, until the user edits it or
leaves the field; for plain HTTP to another computer there is a button that opens the address with HTTPS.
Enter in an empty field closes it.

### A conversation

A conversation (`AiConversation`) is with one service. It is in a square like any other, which can be
docked, locked, moved and searched, and its tab has the first question for its title, or the name of the
service while nothing was asked. It has no address and no history, and of it only the service and the first
question are there at [the next start](#starting). It begins only in an empty tab, and what is opened from
it opens beside it.

**Its header** has the service on the badge and the first question in the place of the address, in quotation
marks: whatever was asked, it is not an address the user could take it for. A press on it opens
[the address field](#the-address-field). There is no back and no forward. While an answer comes there is
Stop, and Try again while `secondary-r` [does that](#how-a-conversation-stands).

**Its requests.** Each question is one request, with everything said before: the questions with what went
with them, and the answers. The answer is drawn as it comes. It goes on when its square is in the bar,
behind another desk or locked, and its tab in the bar shows that, and afterwards that it came. It ends when it
is stopped, when its tab or the window closes, and when another question is asked meanwhile: what had come of
the answer stays then, as it does when it is stopped. What came of one that failed stays to be read, and is
not sent again: the service is not told what it had said then. Nothing is asked again by itself.

The requests go over a network thread of their own (`rweb_browser::ai::network`), which starts with the
first question: the native fetcher and its TLS, as for pages, but with no cookie jar. It waits up to five
minutes for an answer to begin and for each next part of it, as a model may have to be read from the disk
first.

For a program `AiConversation::ask` makes a request (`Ask`), `Ask::send` sends it, and what the
`AnswerStream` brings goes to `AiConversation::apply`. Dropping the stream ends the request. No two requests
have the same generation, so what still arrives of an older one is dropped.

**Who speaks** is said in the document, and nothing else of the browser's is. The conversation is a document
(`to_document`), so it is selected, copied and searched as one. A question is a heading of level 2, which no
heading of an answer has: its first line, with the others in bold below it, or the start of that where it has
more than 120 characters, and then all of the question in bold. There is a rule before each but the first;
`last_question_block` is that rule, where the view goes when a question was asked. Below the question is the
passage it is about, as a quotation, then in italics who answers and with how many squares ("Claude, with 2
squares", and "Claude, with the start of 1 square" where that was too long to go as a whole), and then the
answer, whose headings are two levels down. An answer that is not the last one and is not whole says so there:
"Claude, stopped by you", "Claude, cut at its longest answer", "Claude, broke off", or "Claude, no answer". No
title of a page is in the document. While an answer grows only the blocks at its end change, so the view keeps
the layouts of the others, the place and the selection.

**An answer** is read as Markdown: headings, lists, tables, code, quotations and links to addresses the
browser opens. HTML in it is text, and an image is a link, never loaded.

### How a conversation stands

`AiConversation::standing` is one `Standing`, made each time of what the conversation holds.
`Standing::says` has the words for it, a sentence or two, and `Standing::act` what the user can do: stop,
try again or start another. The words go by the kind of what happened and have nothing in them that the
service or the system said, which is in the [developer tools](#devtools) of the tab and nowhere else. The
window has them in one strip between the conversation and the field of the next question, with the button at
its right. There is no strip while there is nothing to say. A screen reader is told what it says as that
changes, but not of each second.

| It stands | What is said | What can be done |
|---|---|---|
| nothing has come yet | "Waiting for Claude…", after 5 seconds with the seconds | Stop |
| the answer comes | "Claude is answering…", and what Enter does when it would ask something: with text in the field, or a passage that waits | Stop |
| the user stopped it | "You stopped this answer." | Try again |
| the request did not complete | what kept it from that (`FetchError::kind`): nothing answers there, no site has the name, it took too long, or the connection broke, which can be after the question went there | Try again |
| whoever answered did not prove to be the site that was asked | that, and that nothing was sent | |
| the key is missing, or is none | the variable to set, and that nothing was sent | |
| the service did not take the key, pointed elsewhere, declined, is too busy or had an error | which of these | Try again |
| the answer broke off, has no text, cannot be read, or is longer than what is given or kept of one | which of these | Try again |
| the conversation takes no more questions | that it is full | Start another |
| a square whose text would go with the question is locked or left out now | that, in the place of how the last answer ended (`Standing::for_who_asks`) | Start another |

"Try again" (`retry`) asks the last question again when it has no whole answer. What there is of one goes
then, whether the user stopped it, it broke off, or it was cut at the longest the service gives or the
browser keeps; a whole answer is never dropped. When the question cannot be asked, for its key or for a
square that was locked or left out since, what there is stays. A question without a key waits in the
conversation, and goes with `retry` or with the next one once there is a key.

`secondary-r`, its command and the button in the header ask it again too, where the strip has "Try again"
(`Tabs::can_reload`). They do not when the answer was cut at the longest, and the button is not there then.
That is a long text which does not come back, and a reload is a habit. "Try again" beside the words that say
so drops it. Without a key, or while a square is kept back, nothing offers it: it would change nothing. The
buttons come to the place of those that stop an answer, so a press just as that ended, or the second one of a
double click on Stop, asks nothing.

"Start another" (`Tabs::start_another`) opens an empty conversation with the same service beside this one.
It is told nothing of this one unless the user has that go along, leaves out what this one leaves out, and
begins with nothing picked. What is typed goes over to it, and a passage that waits.

### Reading a conversation and asking on

**What is read keeps its place.** A new question goes to the top of the view as soon as there is enough below
it, unless the user scrolls meanwhile. Once its answer is over it stays where it came to. Nothing else moves
the text: not an answer that comes, and not what comes and goes below the conversation. When the strip goes,
its room stays empty for who reads the end, until they scroll or the square changes its size. While an answer
comes a mark stands behind its last word. It is drawn over the document and is not in its text, so nobody
copies it; it does not blink, and the window draws nothing while nothing comes, but for the seconds of a long
wait.

**The field of the next question** has the focus when the conversation opens. It grows with what is typed,
up to six lines, or fewer in a low square. `shift-enter` makes a line, and pasted text keeps its lines.
Enter asks: while an answer comes it stops that. What is not taken stays in the field, with why. While the
field is empty it says what it is for: "Ask Claude about 2 squares". Escape goes from it to the text above,
and Tab from there through the links to the field again. Who stops an answer or asks again with the keyboard
goes on in the field, and so does who leaves the address field with nothing opened.

**What waits in the field** when a conversation opens, as the question that an earlier run of the browser asked
or what the user typed before the conversation had a field, is there with the caret at its end and in sight,
also when it is longer than the field. An earlier question has no character that does not show or that turns
text round: the user reads what Enter sends.

**In a low square** the conversation gives way to what is below it, and then the rows of that go, one after
the other (`rweb_browser::footer`): first what the service has from before, then who gets what, which is then
said in a few words beside the field ("to Claude, with 2 squares"), then why a question was not taken, then
how it stands, where the user can do nothing about that, then the chips, and last how it stands with the
button for it. The field is always there. No row is drawn in part, and the keyboard comes to nothing in one
that is not drawn. Of how it stands as many lines are there as there is room for beside the others.

What a press on a chip changes is said below the field, and moves neither that nor the chip that was pressed:
there is room for the longest that the line on who gets what can come to say, and all of that part stays as
high as it is until the pointer has left what is below the conversation, the user types or asks, or the
conversation leaves the stage.

### What goes with a question

A question typed in a conversation can go with the text of the other squares on screen. One that is asked
from the composer, from the address field or from a badge has none of that.

Over the field is a chip for each of these squares, which says whether its text goes along (`Tabs::chips`).
A press has it go, or not any more (`Tabs::press_chip`). The second click of a double click never has one go:
it can have come there since the first, as when a passage was taken out beside it. Then it does nothing to one
that goes either. The chip of a page has its title, or the end of its path, and always its host, for a page can
call itself anything: the title is cut before the host, and that at its beginning, where it is long. What the
browser says in a chip is cut last. Pages whose chips can look
the same where there is little room are told apart by the last part of their paths where that is short ("Order
/42"), or by a number behind a dot, in the order of the squares. On that of another conversation its service
stands before the question, as several can have been asked the same: "ChatGPT: When is high tide?", with the
number that a [comparison](#comparing-answers) gives it where one service was asked that twice. Of one that
began with a passage it says how that starts too, for the browser's own question about one is always the same.
Where the chips have no room side by side the row scrolls, and an end of it that hides something fades: what
says whose one is, and why it does not go, is there before its title.

| The chip | What it says of the square |
|---|---|
| filled, with `✓` | its text goes with the next question |
| an outline, with `+` | nothing of it goes, and a press has it go |
| dashed, "told of a page that is off" | it is a conversation that was told of a page which does not go |
| dashed, "locked" | the user locked it, or one that it was told of |
| dashed, "no text" | the browser reads no text there |

- **For a service on this computer** the squares go from the start, and a press leaves one out.
- **Over the internet** none does before the user pressed its chip. That is said by the address the request
  goes to (`AiService::stays_here`) and not by the name of the service. What the user picks is the page the
  square shows then, at its whole address, for that conversation alone. It goes with each question there
  until they take it back, and while the square is on screen. What the square shows next was not picked;
  back at the page, it goes again. Another conversation begins with nothing picked, also one that is started
  in the place of this one.
- **A conversation beside it** can say what the pages said that it was told of. So it goes only while none
  of these is left out, and over the internet only when they are picked too.
- **A lock** wins over all of this, also when it is put on after the last frame.
- **What a conversation was told of** (`AiConversation::squares`) it is locked and left out with, also what it
  was told of in [an earlier run](#starting) of the browser.

Taking a square out holds for a question that waits with its text, for a key or after a failure: neither
that question nor a later one is asked then, until the square goes again or another conversation is started.

**What is read** (`collect_screen_context`) is what the page draws: the text of a document, of an interactive
page, or what was said in a conversation, without what the browser says there. It is not what a closed
disclosure, dialog or menu hides, what stands for an image, or what is in a text field; nor text that is too
small for anybody to read, or in a box that is lower than a line. It is not only what is on screen: of a long
page it is the text from its beginning, up to 16 KB of a square and 64 KB of all of them, whatever part of it
shows. Where there is more it ends with an ellipsis, and the line under the question says that only the start
went. A 3D page and a page in a web view have no text the browser reads. With the text goes the address of the
page without its query, and for a title its host and path, or the first question of a conversation: never what
a page calls itself. While another page is on its way to a square, it is the one still there that is read, and
it is told with its own address.

**A line below the field** says who gets what: "Goes to Claude, over the internet: your question, this
conversation and the text of 2 squares." It is made of one count (`Tabs::goes`) of what the request is made
of. From the second question on everything said before goes again, with the text of the pages that went with
it. Without a key it says "Nothing is sent while the key is missing."

When the service has the text of a page from before of which nothing new goes, because its square is locked,
left out, not picked any more, in the bar, closed or at another page, a second line names it: "Claude has the
text of shop.test/orders from before, and gets it again." It names three at most, and how many more there are,
and a passage once its square is locked. Several that are called the same are counted: "the text of 2 pages at
shop.test/item", for what follows a "?" in an address is not said. A conversation is named with its service
there where another one began with the same question. Beside it is "Start another". The chip of such a page
says it too: "Claude has it", or "locked, but Claude has it". Of what went with a question that was stopped
before a word came of it, or that failed, it says "Claude may have it", unless it is known that there was no
connection to the service.

### A selected passage

At a text that is selected in a document or in a conversation are two buttons, above it, or below it where
there is no room above. They are never over the selected text, nor where the pointer was let go
(`rweb_browser::offer`), and go once one was pressed, until something else is selected. The commands
"Ask About the Selection…" and "Search for the Selection" do the same, for the keyboard and where the
buttons have no room.

- **"Ask Claude…" sends nothing.** The passage waits as a chip over the field of a conversation
  (`Tabs::have_wait`), with the caret in the field. That is the first conversation beside it which takes a
  question and is not answering, or a new one with the AI service the user has for that (`Tabs::ask_place`):
  the button names it. Enter asks about the passage what the user typed, or, in the empty field,
  "Explain this passage", which is what that says then. It goes with that one question. A press on its chip
  takes it out, and another passage takes its place.
- **"Search DuckDuckGo"** does look for the text at once, in a square beside. The user's own search is
  called "Search" there. The results have the words of the passage, so nothing new of them goes
  elsewhere either while the square it is of is locked.

The user picked the passage by selecting it, for a service on this computer as for one over the internet.
The page around it does not go for that. The chip of the page and that of the passage have nothing to do
with each other: with the page's off the passage goes, and nothing else of the page. Only while its square
is locked, or one its conversation was told of, it goes nowhere: it stays where it waits, and a question
goes without it.

A passage has 1024 bytes at most; a longer one is cut and ends with an ellipsis, and its chip says "cut". A
search takes up to 280 characters: at a longer text there is no button for one. In a locked square it says
"Locked" in the place of the buttons.

### Links beside

A link opens where `Tabs::follow` says, whether it is of a document, of an interactive page or of an answer:

| The square shows | The link | It opens |
|---|---|---|
| results of a web search | a page of results of the same search | in the same square |
| results of a web search | any other | beside them, in the square where the result before did |
| a conversation | any | in a new square beside it |
| any other page | any | in the same square |

With the middle button, or with command (control on Linux) held, a link opens in a new square beside,
whatever the square shows. So it does with `secondary-enter` where the keyboard is at it, unless an
interactive page has that key for itself. Then the user goes on in the square they read, which stays the
active one. In a window so narrow that it shows one square, the new one is a tab in the bar for them.

**The results of a search** open one after the other in one square, the search's companion, whose history goes
back to the result before, and the search stays the active square. It is by the address that the browser knows
which page has results, and of what (`ProviderRegistry::search_of`), so it does not matter how the user came
there. The links of an HTML page are not the browser's to open: [there](#not-built) a result opens in the
search's own square. Nothing is [fetched](#fetching-ahead) or [connected](#connecting-ahead) ahead for a link
of theirs, as the search would be asked for more, or told of a choice, that nobody made.

**A link of an answer** leads only to a whole address that the browser opens; any other is the text it has.
Where it leads stands in the place of the line on who gets what, while the pointer is on it or the keyboard is
at it: its address, whatever the answer calls it. Of the two it is the one the user moved last, and while they
type it is neither: then the line says who gets what, wherever the pointer lies. A link is followed only when
that was said before the press, for the text can change or go on under a pointer that lies still. Else it is
said then, as for a tap, and the next press follows it. It opens as a link of a site nobody knows, in a square
that is the active one then, and nothing is [fetched](#fetching-ahead) or [connected](#connecting-ahead) ahead
for it.

Another square that a link of a locked one opens in is locked too, before anything loads there. A link that
leads nowhere, or out of the browser, says so on the notice line of its own square.

### Comparing answers

When conversations on screen began with the same question, a strip below the squares says who was asked:
"Asked the same: Claude, Local". Its button, "Compare the Answers", opens a panel in its place. The command
of that name does it too, and a button beside the field of each of these conversations that is wide enough.
While fewer than two have answered the strip waits for that, and nothing opens.

The same question is one with the same words, whatever their case and the spaces between them, and about the
same passage if about one. What is compared is the answer to that first question. One that was stopped, cut
or has not come is left out, and the panel names those that are there: "2 of 3 answers: Claude, Local". A
conversation that is locked, or was told of a locked square, is compared with none. Where several questions
were asked more than once, it is about the one that most of the conversations have.

**The browser compares them itself** (`synthesis::compare`), by their words, on this computer: statements
with nearly all of the same words, the same numbers and as many negations are one. It knows what is said
alike, not what means the same, and says so. On the left is what is in all answers, on the right what is not
in all, each with whose it is, and eight of each at most. When another of these conversations answers, it is
made again with that answer. One by a service goes then, for it is of fewer.

**An AI service compares them** when the user presses the button that names it, "Ask Claude to compare". It
is the one that is asked when they name none. Meanwhile the browser's own comparison is there to read, and
Stop goes back to it. Then there is what the service says that all of them say, and where they differ. When
it does not answer with a comparison or cannot be asked, the browser's own stays, and a line over it says
why in the browser's words. It is not asked when one of the answers was told of a square that one of these
conversations leaves out.

Beside that button is what the service gets (`ToCompare::says`): "It gets the question and the 2 answers,
over the internet. The answer of Local can quote shop.test/orders." The second sentence is there when the
service is over the internet and an answer was told of something that the user did not pick to go there. It
names up to three pages, by host and path, or conversations, counts those that are called the same, and says how
many more there are. All of it shows,
on as many lines as it takes, and the press sends what it says or nothing. A press as soon as it is there
sends nothing either, and the button is not where the one was that opened the panel.

Two answers of one service are told apart by a number, in the order of their squares: "Local 1" and "Local 2"
(`Answerer`), on the badges of these squares and on their chips, in what is shown of them, in the line on what
goes and to the service that compares them. The numbers are of all that were asked the same, so they stay when
another one answers.

The panel takes its room from the squares and lies over none of them: at most two fifths of what the bar and
the find row leave. In a low window the developer tools give way to it. `up`, `down`, `pageup`, `pagedown`,
`home` and `end` scroll it while it has the focus, which it gets when the command came from the keyboard.
Escape and Close close it, and so does the composer when it opens. Whatever takes one of the squares away (a
lock, the bar, a closed tab) ends the comparison, with the request of a service that is making one.

### From a badge

The popover of a badge has a button for each thing of its square that can go to another service
(`Tabs::elsewhere`). Each says who gets what, whether that is over the internet or on this computer, and
what the service needs first:

- of the results of a web search, the same words with each other search, in the same square;
- of a conversation, the question it began with, to each other AI service, in a new square: the question and
  the passage it was about, and nothing else of what the first service was told;
- of any square, a conversation with each AI service beside it. Nothing is asked.

Nothing goes before one is pressed. Of a locked square, and of a conversation that was told of one, the
popover says "Locked: nothing new of it goes elsewhere" and offers none of these. That is asked again when a
button is pressed (`Tabs::go_elsewhere`), and so is whether the square still shows what was offered.

### Keys and configuration

Which services there are, and their keys, is said by variables of the environment the browser is started in:

| Variable | What it says | Without it |
|---|---|---|
| `ANTHROPIC_API_KEY` | the key of Claude | Claude cannot be asked |
| `GEMINI_API_KEY` | the key of Gemini | Gemini cannot be asked |
| `OPENAI_API_KEY` | the key of ChatGPT | ChatGPT cannot be asked |
| `RWEB_AI` | which AI service is asked where the user names none: `claude`, `gemini`, `chatgpt` or `local` | `local` |
| `RWEB_SEARCH_URL` | a web search of the user's own: a URL with `{q}` where the words go, once in its path or query | there is none |
| `RWEB_LOCAL_URL` | where the AI service of this computer answers | `http://127.0.0.1:11434/v1/chat/completions` |
| `RWEB_CLAUDE_MODEL`, `RWEB_GEMINI_MODEL`, `RWEB_CHATGPT_MODEL`, `RWEB_LOCAL_MODEL` | the model that is asked for | the ones in `rweb_browser::providers::models` |

```sh
RWEB_SEARCH_URL='http://127.0.0.1:4000/find?q={q}' RWEB_LOCAL_MODEL=some-model \
  cargo run -p rweb-browser --features gpui
```

A search URL is `https`, or `http` to this computer, so a rweb site can be one. `RWEB_LOCAL_URL` is of this
computer in any case; what listens there speaks OpenAI's chat completions, as most such programs do, and
gets no key.

A variable that is empty counts as not there. One of those that begin with `RWEB_` that cannot be used ends
the program before it opens a window, also in a smoke run: it prints which one it is, what is wrong with it
and the usage, and exits with status 2 (`ProviderRegistry::configured`). Of an address it prints no more than
which site it is of, as there can be a password or a key in the rest. A key that is missing, or cannot be
one, ends nothing: that is said where its service would be asked. It is looked up there, and when the
service is asked (`SecretLookup`, here `EnvSecrets`).

The tests ask services on a loopback port that speak each format. No request has been made to the real ones.

## Permissions

A page gets only the capabilities its signature declares (the route header lists them). Ordinary
ones (requests to its own origin, its key-value store, `Navigator`) need no prompt. Elevated ones
need the user's consent: the clipboard and the file picker are asked for when the page loads (the
page renders meanwhile, and a use waits for the answer), and cross-origin requests are asked for
per other origin at the first request to it ("wants to send requests to https://api.example.com").
A second request while a prompt shows waits behind it; a prompt of a page the tab has left is
dropped, and an answer to it is ignored.

- The prompt is drawn by the browser in the chrome, below the header of the square whose page asks and
  above its page area. It can be read and answered however small the square is: the page area gives way
  to it, then the other rows do. Where that is not enough what is asked scrolls, with what allows it behind
  it, and beside that **Deny** stays in sight, in any square of 64 pixels or more. Tab goes from **Deny** to
  the other two, and what it goes to is scrolled into sight. It says how many more wait. A prompt that comes
  moves no focus, and Tab goes from a control
  of the page where it went without one. Only while nothing has the focus does the next Tab go to **Deny**,
  once for each question; `f6` goes there too, and Escape back without an answer. After an answer from the
  keyboard the focus is back where it was in the page, also when the page asks for something else then. So it
  is after a key that takes a permission back or a notice away.
  A page's elements are laid out inside the page area and clipped to it, and their styles have
  no positioning, so a page cannot draw over the prompt or draw something that looks like it
  in its place.
- An answer is for the request it was given to, and counts only once that was in sight for half a second, in a
  square that rests on the stage. A press meant for the page, for the request before or for what was there
  while a square was on its way does nothing, and neither does the second click of a double click. The
  buttons look the same meanwhile.
- It names the host, port included, and what is asked: "app.test wants to read your clipboard".
- **Allow on this page** lasts until the tab leaves the page. **Allow until quit** lasts for the
  origin until the browser exits. **Deny** makes the page's call return an error for the rest of the page's life.
- What was granted stands in a row under the header, each with **Stop allowing** beside it: "This page can read
  your clipboard", or "app.test can read your clipboard until you quit". The button takes it away at once:
  the token the page holds stops working and its next call fails. The second click of a double click
  takes nothing more away, though another one may be there by then.
- Nothing is persisted: grants live in memory.

Clipboard reads and writes go through the window's clipboard; the file picker is the platform's
open dialog (one file, at most 4 MiB, as text).

## Find and copy

`secondary-c` copies the selection of a document. `secondary-f` opens find, or gives its field the focus
when it is open. What the field holds from before is selected, and is searched for at once when find
opens.

There is one query for every square on the [stage](#desks-and-the-stage). It is looked for in each
document, a [conversation](#a-conversation) among them, and each interactive page
on screen, whatever the case of the letters, and all that is found is
marked.

- **What was found.** The find row says `3 of 7` where one square is on screen, or `7 hits` while none
  is the current one; with several squares it says `3 of 7 hits · 2 squares`, counted through them in
  their order. Each header says it of its own square: `2 of 3` where the current hit is, on a ground of
  its own, and `3 hits` elsewhere. Without a hit (`No hits`) the buttons for the next and the previous
  one do nothing. Of one page the first 100,000 are kept. Where there are as many there may be more, and
  a number that this is about has a `+`: it is that or more (`100000+ hits`; of a hit in a square after such
  a page, `100002+ of 100007+ hits · 2 squares`).
- **In a narrow window** the field gives way to what the row says, and stays where it is while it is typed in as
  long as that is no longer than a count of one page. What the row says is cut only once the field is as short
  as it gets, and then at its end. The buttons are always there.
- **What is read out.** A screen reader is told what the row says once the user has typed nothing for a
  second (`find::HitsTold`), and else as it changes. What a header says is there to be read and is not told.
- **What was not searched.** Find sees neither into an HTML page nor into a 3D scene. The header of such a
  square says `not searched`, and the row adds how many there are, `2 web pages not searched`, so that
  nobody takes them for pages without a hit. Where nothing else is on screen it says `This page cannot be
  searched.` A tab without a page is none that was left out.
- **A prompt comes first.** In a short window the row can take the last room a prompt needs. It is left out
  then until the page has its answer, or the window is higher. Find stays open meanwhile and what it found
  stays marked; `escape` closes it. The keyboard is find's still, and what is typed goes into no page and
  presses nothing in one; the field has it again with its row. `f6` goes past find meanwhile, and Tab to the
  prompt.
- **While the user types** the active square goes to its first match from where they are reading: from
  the match they are at while that is in view, so that a word is found where its first letters were, and
  else from the first line in view. It is the first of all when there is none from there on, and one that
  is in view already scrolls nothing. Where the hits that are kept of a page all come before the reader
  nothing is gone to, for the next one may be one that is not kept. No other square scrolls. Text that an
  input method is composing in the field is searched for once it stands, at the latest when the field loses
  the focus: then nothing scrolls, for a press in a page is about what is under the pointer.
- **Enter and shift-enter** in the field, or the buttons of the row, go to the next and the previous
  match, through the squares in their order and round. The Enter by which an input method ends a composition
  only does that. The square it is in scrolls to it, the active one
  stays the active one, and the focus stays in the field. In a page they go through the hits that are kept.
  There is one current match on the whole stage: a
  document's own keys for the next and the previous one (`secondary-g`, `secondary-shift-g`) move the
  same. While there is none, as in a page the user came to since, they go from the first line in view.
- **It stays open** until the user closes it, with escape or the button of its row. What comes on the
  stage meanwhile is searched too: another page, another tab, another desk, more of a page that comes in
  parts, an interactive page that changed. The current match stays that while it is still in the page, in
  the same place of its text, and nothing scrolls for a page that changed. A page gone to has none, nor
  does an interactive page that its server started again. What find marked goes when it closes, in every
  tab, and the focus goes back to where it was in the active square if the field had it. The field keeps
  the focus meanwhile, unless the user asks or searches for something: "Ask Claude…" and "Start another" have
  the caret where the question is typed, and a search for a selection goes on in its results.

In a document find looks through all of its text but the descriptions of images, which the images are
drawn over. In an interactive page it looks through the texts the page shows: each paragraph, heading and
block of code as one, each text that is by itself, the options of a select or of a group of radio buttons,
and the description of a picture that has no source. Not in what is closed, what the user typed or what
stands for an image that does not show; of a long list, in the rows that are there. The marks are drawn
behind the text in a document's colours and move nothing on the page. The page is not told of any of it,
but is asked for the rows of a long list that find scrolls to, as for any others.

The model of it needs no window. `Tabs::stage_find` is the query with what was found, moved by
`Tabs::apply_find`; `find::find_in_page` searches a page, and `find::PageFind` is what was found in one
and where find is in it. `Tabs::to_search` says which squares are still to be searched: those not searched
for the query yet, and those where what shows may have changed since. The window answers each with what
came of it (`find::Searched`): what was found, that the page was left out, or that there is none. Then it
is not asked for again until it changes. `Tabs::found_in` and `Tabs::find_label` count what was found in
what the squares show now, and `Tabs::find_step` says which match is next, or only in which square where
that has no current one: where the reader is in a page its window knows. A search that ends when its
query, its square or its page is gone counts for nothing.

## Devtools

`secondary-alt-i` opens the drawer for the active tab. It shows only what the tab already has
and grants the page nothing. Its lists are in three columns, or below each other where there is no room for
that beside the bar:

- **Page and resources.** What produces the page: `page: drawn from the server's data (no
  code)`, `page: guest module <hash> (running; module in the stream)` (or how far it came, and
  where the module came from: in the stream, from memory, from disk, fetched), `page: guest
  module <hash> (failed: it could not be fetched: …)` when it did not run, `page: driven by its
  server (running)` for one whose logic stays there, or `page: none (the server offered no guest
  module for it)`; the tab's memory against the soft and hard limits;
  GPU memory for the tab and its origin against the origin's budget; bytes received; which
  engine shows the page (`rust` or `web`), the HTML fallback policy's mode, and how many
  origins are known to serve rweb frames; the server's first frame and how it stands; the guest
  modules of the page's origin and how each stands, whichever tab asked for it (`module <hash>:
  ready`, `fetching`, `compiling`, or `failed` with why); and the
  pages fetched ahead from the page shown and how each stands (`fetching`, `held` with its
  size, `used`, `dropped` with why, `declined`), or `fetch ahead: off`; `connect ahead: off`
  when that is off; and each image of the page that cannot be shown, with why (`image /logo.svg:
  not shown: …`), and how many more a document names than load; and why the site has no icon (`icon
  /favicon.ico: not shown: …`).
- **Console.** What the page's guest logged, oldest first, with a count of the lines dropped to
  keep the tab's console within its bound.
- **Network.** Each request, its answer (status, and whether it came on a connection that was
  open already, from an earlier request or opened ahead: `reused connection` or `new
  connection`) and each frame received,
  with its time since the load began and its size on the wire, and where each guest module
  came from. For a page driven by its server, each exchange, with the bytes that went up and
  came down (never its token). Pages fetched ahead are not here: the first section lists them.
- **Cookies.** The cookies that go to the page's host: name, host-only or `Domain`, path,
  `Secure`, `HttpOnly`, `SameSite` and expiry, and the value unless the cookie is `HttpOnly`.
- **Diagnostics.** The current error and the page's recent diagnostics. Of a conversation, why its last
  question has no whole answer: the host that was asked, the status and what the service said, or what the
  system says of the connection (`api.example.com: the service answered 429: Slow down`), on one line of a
  bounded length, with an ellipsis for a word that has a part of the key in it. Its requests are not under
  Network.

The console of a guest page shows its `log` records: lines of output as `out`, lines of error
output and panic messages (`panicked: …`) as `err`, at most 64 lines per call and 4096 bytes per
line, within the tab's console bound.

## Commands

What the user can have the browser do is one list, `rweb_browser::gpui::COMMANDS`: what each command is
called, its keys, its action and whether something would come of it now. All that shows commands is made
from it, so a title and a key are said once:

- **the application's menus** (rweb, File, Edit, View, History, Squares, Desks), which macOS draws. They
  have every command, with the first of its keys, and one that cannot be done now does nothing;
- **the sheet of shortcuts** (`secondary-?`): every command, with its keys as the platform writes them
  ("Ctrl+R or F5"), a row for each desk there is and one line for the others, the keys that are no command,
  and in sections of their own the keys of a tab in the bar, and what the pointer does: what is dragged, double
  clicked and clicked with command or control held. The row of a command is a button. The sheet opens wherever the focus is, also in a
  dialog that keeps Tab, so every command is there for who uses the keyboard alone;
- **the browser's menu**, which the last button of the bar opens: a few of the commands, always the same, in
  the same places. It has "Reopen Closed Tab", "Find" and "Developer Tools"; "Larger Text", "Smaller Text" and
  "Normal Size"; "Make Squares Equal" and
  "Compare the Answers", the one of them that cannot be done yet; the look that is not there now, a sign for
  each edge the bar can be at, and "New Desk"; and "Keyboard Shortcuts" and "Quit rweb". "Go to the Permission
  Prompt" stands above them while the page of the active square asks for something.

What a command for the stage does is a `StageCommand` (module `commands`), which says what move of the
[stage](#desks-and-the-stage) it is now, or that nothing would come of it. A menu asks the same, so it
offers nothing that would be refused. Nor does a narrow window offer what it would not show: to make squares equal that
it shows equal anyway, to move one to a side where it shows no other, or to bring tabs on the stage when it
shows as many as it can.
"Put Square in Bar" is offered while there are several squares. Its key does more: where it would leave no
square it does what "Bring Back Last Square" does. These have no key of their own:

| Command | What it does |
|---|---|
| New Tab | Opens an empty tab alone on the stage, with the focus in its URL bar |
| Ask About the Selection… | Has [the selected passage](#a-selected-passage) wait for a question about it to an AI service |
| Search for the Selection | Looks for it, in a square beside |
| Compare the Answers | Opens [the comparison](#comparing-answers) of what several squares answered, or closes it |
| Next Square | The next square on screen is the active one, after the last one the first |
| Show Only This Square | Docks the others |
| Show Tabs Side by Side | Puts the stage back as it was before one square had it alone, or brings tabs from the bar while there is room and spreads the squares evenly |
| Make Squares Equal | Spreads the squares evenly |
| Move Square Left, Right, Up, Down | The active square changes places with the one there, or goes to that side of the nearest |
| Make Square Wider, Narrower, Taller, Shorter | The nearest gutter that way moves by a twentieth of its split |
| Lock Square, Unlock Square | [The lock](#desks-and-the-stage) of the active square |
| 1 Square, 2 Squares | What a narrow window shows |
| New Desk | Adds a desk and goes to it |
| Bar at Top, Left, Bottom, Right | The bar goes to that edge. A narrow window has it at the top or the bottom |
| Go to the Permission Prompt | The focus goes to "Deny" of what the page of the active square asks for, and Tab goes on to the other answers. From the sheet too while a dialog of the page keeps Tab |
| About This Page | The engine popover of the active square |
| Light Look, Dark Look | The browser's own rows are black on light, or light on black. Pages stay as they are. The next start has [the same](#storage) |

Cut, copy, paste and select all are for the text field that the caret is in, or was in when an overlay
opened, and for the selection of a document. By their keys, from the application's Edit menu and from a row
they do the same. In an HTML page the platform does them; from a row, once the web view has the keyboard
again. Nobody can ask such a page whether it has a use for them, so there they are always offered.

### The menus of the right button

The right button opens the menu of what it is pressed on, and `shift-f10` that of what has the keyboard: a tab
in the bar, else the page of the active square, or the link in it that has the focus. On a button in a header
it is that of the page below it, and on a desk or a button in the bar there is none. It stands where the
pointer is, or right below what has the keyboard, and stays inside the window. Which rows it has and what
each does is the module `about`; each acts on what was pressed, also when another square is the active one by
then:

| On | Rows |
|---|---|
| a tab in the bar | "Show Beside", or "Put in Bar" for a square on screen; "Show Only This"; "Lock" or "Unlock"; "Move to Desk 1" and so on, a row for each desk; "Close" |
| a page | "Copy" while something is selected in it, else "Back", "Forward", "Reload" and "Copy Address" |
| a link | "Open Beside", "Open in the Bar" and "Copy Link" |

"Open in the Bar" leaves the stage as it is, and what a locked square opens is [locked](#desks-and-the-stage)
too, as is what a conversation opens that was told of one. In a conversation "Reload" [asks
again](#how-a-conversation-stands), and there is no address to copy. What is copied is the whole address, or
where the link leads. A link that leads nowhere this browser goes, as one to write a letter, opens nothing and
is not copied.

A page has no part in it. An interactive page is not told of the right button, cannot keep the menu from
opening, not even with a dialog of its own, and nothing it says is in the menu. A text field keeps the menu
it has, which the platform or the window's own library draws; right beside its text, on its rim, the page's
opens. An HTML page keeps its own too: there the button and the key are the web view's. In a 3D scene the
button moves the scene, and the key opens the menu of the page.

## Shortcuts

`secondary` is command on macOS and control elsewhere, and `ctrl` is control everywhere. What a key does
to a page, or to its URL bar, it does in the active tab. While the stage is empty that is a tab in the bar,
where nothing says which one it is: `secondary-w`, `secondary-c` and the keys that scroll do nothing then.
The others are about that tab.

| Keys | Action |
|---|---|
| `secondary-t` | [The composer](#the-composer): search, ask, or open an address |
| `secondary-k` | The same, where the page with the focus did not bind it |
| `secondary-w` | Close tab |
| `secondary-shift-t` | Open the tab [closed last](#closed-tabs) again |
| `ctrl-tab`, `ctrl-pagedown` | The next tab in the bar, after the last one the first |
| `ctrl-shift-tab`, `ctrl-pageup` | The tab before it |
| `secondary-r`, `f5` | Reload, or try again after a failure or a stop. In a conversation [try again](#how-a-conversation-stands), unless that drops an answer cut at its longest |
| `secondary-.` | Stop the load, or the answer of an AI service |
| `secondary-[`, `alt-left` | Back |
| `secondary-]`, `alt-right` | Forward |
| `secondary-l` | Open [the address field](#the-address-field), with all of the address selected |
| `secondary-=`, `secondary-+` | [Larger text](#the-size-of-text), one step |
| `secondary--` | Smaller text, one step |
| `secondary-0` | The usual size of text again |
| `secondary-f` | [Find](#find-and-copy) in every page on the stage |
| `enter`, `shift-enter` | While typing in the find row: the next match, the previous one |
| `enter`, `shift-enter` | While typing in the composer, or the next question of a conversation: ask, a new line |
| `tab`, `shift-tab` | In a document: the next link, the previous one; after the last and before the first, what comes next in the window |
| `enter` | In a document: open the link with the ring; without one, while find is open, the next match |
| `secondary-enter` | Open the link the keyboard is at [in a square beside](#links-beside), as the middle button does; in an interactive page where the page did not bind it |
| `secondary-alt-i`, `f12` | Devtools |
| `secondary-?` | The sheet of shortcuts |
| `shift-f10` | The [menu](#the-menus-of-the-right-button) of what has the keyboard: a tab in the bar, a link, else the page |
| `secondary-d` | Put the active one of several squares in the bar; beside one alone, bring back the tab put away last, to where it stood |
| `secondary-shift-d` | Bring that tab back, however many squares there are |
| `secondary-alt-left`, `-right`, `-up`, `-down` | The square on that side is the active one |
| `secondary-alt-enter` | The active square alone, or, when it is alone, the stage as it was before, or the tabs in the bar beside it |
| `secondary-1` to `secondary-9` | Desk 1 to 9, where there is one |
| `f6`, `shift-f6` | The next [part of the window](#the-keyboard-in-the-window), the one before it |
| the arrows, `home`, `end`, `enter`, `secondary-enter`, `delete` on a tab in the bar | Go along the tabs, show the tab, show it beside the squares, close it |
| `secondary-c` | Copy |
| `secondary-x`, `secondary-v`, `secondary-a` | Cut, paste, select all, in a web page (macOS) |
| `secondary-q` | [Quit](#quitting), after a question if several tabs hold something |
| `escape` | Close what is open, one thing at a time: what is dragged is given up, then an overlay of the browser's closes, a dialog, popover or menu of the page with the focus, find, the comparison, the address being typed. Then, on a button of the browser's, back to the page; from the field of the next question, to the conversation; or clear the selection of the document that has the focus |
| `up`, `down` | Scroll the page by a line |
| `pageup`, `pagedown`, `shift-space`, `space` | Scroll the page by the height of the view, less two lines |
| `home`, `end`, `secondary-up`, `secondary-down` | Scroll to the beginning, to the end |

The keys that scroll are a page's after what has the focus: a text field keeps every one of them,
and `space` presses a focused button, disclosure, checkbox or link, and a box that is clicked. While a
button of the browser's has the focus they scroll nothing; the arrows, `home`, `end` and `delete` are keys
of the row of tabs while it has it ([above](#the-stage-in-the-window)).

On a keyboard where a digit needs Shift, the key of a desk needs it too. Where plus is the key of the equals
sign with Shift, that key makes text larger with it and without, and so does the plus of the pad with the
digits. A key that a second press undoes
(`secondary-d`, `secondary-?`, `secondary-alt-i`, `f12`, `secondary-alt-enter`) is one press however long it
is held down; the others go on, as `ctrl-tab` along the bar. While something is dragged, `escape` and the keys
of commands do what they do, and no other key does anything.

They are bound from the vocabulary's list of keys no page may bind (`docs/VIEW.md`, section 12), so a
page that names one of them for itself is refused when it is read. Some are not in it, for a page can
name none of them: those with `alt`, a function key, plus, minus and equals, and `ctrl` with Tab or a key that
scrolls. The window takes these before anything else hears of a key, so they do the same in a text field, in a dialog
that keeps Tab and, but for `f6`, while something is dragged. A key of the browser's that does nothing now, as that of
a desk that is not there, reaches no page either. The keys an interactive page may bind (section 17
there) count while the focus is in the page or nowhere in the window, not while it is in the URL bar, in
find or on a button of the browser's.

`secondary-k` is not in that list either, and it is the one key that a page may take from the browser: many
pages have a field of their own to look for something, and this is its key. So it is not bound, and the
browser takes it only after the page did not. It does nothing while a dialog, popover or menu of the page or
an overlay of the browser's is open, or while something is dragged, and a web view with the keyboard keeps
it, for what an HTML page does with a key is not known.

While the page has a dialog, popover or menu open and the focus, the keys that do something in it come
before all of these: `escape`, and in a menu `up`, `down`, `left`, `right`, `home`, `end`, `tab` and
what types a character; in a dialog `tab` and `shift-tab` go round what is in it, and the keys that
scroll move it and not the page. None of them has `secondary`, `ctrl` or `alt` or is a function key, so
every shortcut of the browser's own that leaves, closes or reloads the page works whatever the page has
open.

## Storage

Three things are written to disk: the bytes of verified guest modules, how the window was left, and what was
open in it.

The modules (per origin, under `modules/v1/<partition>/`, see [Guest pages](#guest-pages)) are in

- macOS: `~/Library/Caches/rweb`
- Linux and others: `$XDG_CACHE_HOME/rweb`, else `~/.cache/rweb`
- Windows: `%LOCALAPPDATA%\rweb`

The partition name is derived from the origin, so one origin's modules never serve another's.
The guest modules are held to 128 MiB in all. Files an older version of the runtime kept in
the same directory, under `v1/`, are removed when the browser starts
(`rweb_runtime::cache::sweep_old_layout`): exactly those files and the directories they leave
empty, at most 4096 entries looked at per start, so a large tree goes over several starts.
Compiled code and pages fetched ahead are never written. Grants, cookies, TLS sessions, each origin's
key-value store, and [conversations](#a-conversation), but for [the first question](#starting), with what
the user picked for them, live in memory and end with the browser. So does what is kept of [closed
tabs](#closed-tabs).

**How the window was left** is one small file, `window.json`, in

- macOS: `~/Library/Application Support/rweb`
- Linux and others: `$XDG_DATA_HOME/rweb`, else `~/.local/share/rweb`
- Windows: `%APPDATA%\rweb`

It says whether the browser's own rows are light or dark, at which edge the user put the bar, how large the
window was while it was neither maximized nor full screen, and whether it was maximized. The next start opens
the window like that from its first frame on, also when it is given an address. On X11 only the window
manager can maximize it, once it is there: one that does not know of that leaves it as it opened. Where the
window was is not kept: it opens in the middle of the screen, no larger than that. Nor is full screen.

- **Writing.** The file is written two seconds after the last change and when the browser quits, and only if
  something was changed. A new file beside it takes its place, so it is whole at any time; only the user may
  read it, and a folder the browser has to make for it is for the user alone too. If it cannot be written,
  that is said once on the standard error, and nothing else comes of it. A browser that is stopped as it
  writes leaves its new file (`window.json.<number>.new`) there, and one that writes a day later or more
  removes that. Where `window.json` is a link to a file, that file is written and the link stays.
- **Several browsers.** Each one writes only what was changed in it, and what another one changed stays in the
  file. Of two that changed the same the last counts. A window that is open does not follow the file.
- **Reading.** It is read once, before the window opens: a regular file of at most 64 KiB, and nothing else. A
  field that is missing or makes no sense is as on a first start, and the others stand. A file that cannot be
  read is as none, with one line on the standard error. The next change writes over it.
- A smoke run neither reads nor writes it, and a program that shows a `BrowserWindow` has none unless it gives
  the window one (`BrowserWindow::with_file`, `gpui::window_options`).
- To start as the first time, remove the file while the browser is not running.

**What was open** is another file in the same folder, `session.json`, which has what [the next
start](#starting) shows:

- the desks and which is in front, and of each the tabs in their order, the tree of its squares with their
  sizes, and the active tab;
- of each tab the addresses of its history, which of them is the current one, where each page was scrolled
  to, with the size its text had there, whether the tab is locked, [how large its text is](#the-size-of-text)
  where that is not as usual, which tabs it leaves out, and what its page [calls itself](#titles), if it does;
- of a page that a search was asked for, or that the results for a passage led on to, that it is one;
- of a page that is the results of a search for a passage, and of what these led on to on their site, of which
  tabs that passage is. One of them can be closed: of such a tab it has whether it was locked, and nothing
  else;
- of a conversation the service, the first question, in the user's words, and of which tabs it was told. One
  that was told of a [locked](#desks-and-the-stage) tab is not there at all.

Nothing else is in it: no answer, no other text of a page, no other question, nothing that was typed and not
asked, no cookie, no key. A question that waits for the key of its service was asked, and is there. An
address is there as it is, with its query. That can hold what signs somebody in, and has what was looked
for: a passage that was selected and looked for stands, word for word, in the address of its results. A
locked tab is there as any other ([`SECURITY.md`](SECURITY.md#what-was-open)).

- **Writing.** As the other file: a new one takes its place, for this user alone, about two seconds after a
  change and when the browser quits, and never on the thread that draws the window but then. A change is the
  user's or a page's: a tab, a square, an address, a place a page is scrolled to. A title alone is written
  after a quarter of a minute, for a page can change that as often as it likes. If the file cannot be
  written, that is said once on the standard error, the one from before stays whole, and it is tried again
  as long after that, and as the browser asks whether to quit. When something else removed the file while
  the browser runs, or put another in its place, what is open is written there again, at the latest when the
  browser quits.
- **Reading.** Once, before the window opens: a regular file of at most 4 MiB. It has a version. What makes
  no sense in it is left out and the rest stands: a tab without an address the browser opens, a square of no
  tab, a desk past the ninth. A file that cannot be made sense of is as none, with one line on the standard
  error, and the next change writes over it. One that may be read another time is left as it is, and the
  browser starts with an empty window then and keeps nothing: one that a newer version of the browser wrote,
  or that is larger than this one ever writes, one that the system did not let it read, and a link to a file
  that is not there, for the disk with it may not be.
- **Limits.** 4 MiB, 1000 tabs. Of more the entries of the histories go first that are farthest from the
  current one, then the tabs at the end, and the question before the browser quits says how many open again.
- **One browser at a time** has the file. It holds a lock on an empty file beside it, `session.lock`, which
  the system lets go when the browser ends, however it does. That file stays. Where it was removed meanwhile
  a browser has the lock of the one that is there before it writes. If another browser has that, it writes
  nothing and says so, and the question before it quits says that the tabs may not open again.
- A browser that is started with an address and a smoke run read and write neither `session.json` nor
  `session.lock`.
- A browser that was stopped as it wrote leaves its new file (`session.json.<number>.new`), which says as much
  as the other. The next one that has the lock removes it as it starts. Where `session.json` is a link to a
  file, the new one is beside that and has the name of that.
- To start with an empty window, remove `session.json` while the browser is not running.

The window can be no smaller than 440 by 300 pixels: the header of one square alone has its address and the
buttons of its history then.

Web views on macOS keep their own storage, apart from all of that: with `--web-ephemeral` each
web view has a non-persistent store that ends with it; without it, web views use WebKit's
default store for the program, which WebKit keeps on disk (cookies, caches, site data of HTML
pages).

## Cookies

The browser keeps one cookie jar for the process (its profile) and hands a clone to the
network thread, where the runtime's native fetcher applies it to every request a page's origin
is sent, each redirect hop included, and stores what every response sets (but what an HTML
page's answer sets: a web view asks for that page with its own cookies). A navigation a link or
a redirect on another site's page started, or one an HTML page of another site handed back,
carries no `SameSite=Strict` cookies. The window reads the
same jar for devtools. Requests to other origins (`CrossOriginHttp`) carry no cookies. Page
code never sees a cookie. The rules and limits are in [`RUNTIME.md`](RUNTIME.md#cookies) and
[`SECURITY.md`](SECURITY.md#cookies).

## Limits

The browser uses `RuntimeLimits::DEFAULT` (see `RUNTIME.md`). Per tab: 48 MiB soft and 96 MiB
hard memory, 64 live tasks per page and chains of at most 10,000 tasks spawned without waiting,
a 64 KiB console, 50 runtime history entries. Per origin: a 1 MiB key-value store, 64 MiB of
GPU memory. Per load: 16 MiB server function responses, 32 MiB model files, 8 MiB images. The browser adds: at most 100
history entries per tab, the histories of the last ten tabs closed in each window, 1000 tabs and 4 MiB in the
file of [what was open](#storage), interactive pages within the view format's limits (at most 20,000
nodes nested at most 128 deep, a text node counting as a node and a level; a page past them
keeps its last good frame with a row that says so, or shows the error page), 6 images of a page loading at
once and 256 in all, at most 64 queued clipboard, file or
system-browser requests, at most 64 diagnostics kept per tab, at most 10 redirects across
origins per navigation, at most 8 hidden web views live per window and at most 256 web view
events waiting for their tabs. Fetching ahead: the runtime's bounds (above, and
[Fetching ahead](#fetching-ahead)); the native fetcher keeps at most 6 connections open per
origin and 32 in all, each closed after 30 s unused, and opens few ahead
([Connecting ahead](#connecting-ahead)). Guest pages: a module of at most 16 MiB, one compiling at a
time per process, and the guest contract's limits per page (`GUEST.md`, section 6). The
cookie jar holds at most 50 cookies per domain and 3000
in all. Searches and AI services: a query for at most four services, of at most 16 KiB (2 KiB with a web
search among them); 64 turns per conversation, questions and answers, of at most 256 KiB each; 16 KiB of a
square's text and 64 KiB of all; a passage of 4 to 1024 bytes, and of at most 280 characters to look for;
1 MiB for one event of an answer; five minutes until an answer begins or goes on; and eight entries for each
side of a comparison.

Closing a tab closes its runtime tab or its web view: its memory is released, its prompts go,
and its GPU account is closed, with the scene's models released as its view is dropped. Its history stays
for as long as it [can be had again](#closed-tabs). A tab that waits since [the start](#starting) has none of
these yet.

## The window test

`tests/os_webview_window.rs` runs the sign-in round trip in a real window with the real web
view (macOS, `gpui` feature, not part of `cargo test`'s default run: it skips unless asked):

```sh
RWEB_WINDOW_TEST=1 cargo test -p rweb-browser --features gpui --test os_webview_window
```

It opens a 720 by 520 window, prints one line per check, saves screenshots of the window when
`RWEB_EVIDENCE_DIR` names a folder, closes everything and exits non-zero on the first failed
check (or after a 120 s guard). It sends no operating-system key or mouse events: shortcuts go
through GPUI's key dispatch and the application menu with the web view holding the focus.

## Not built

Bookmarks and settings are not built. From one start to the next [the tabs](#starting) and [how the window
was left](#storage) are kept, and of a conversation only its first question. Web views on Windows and Linux
are not built. An icon that an HTML page names in its head is not read, only the one at `/favicon.ico`, and
an SVG is not one.

Of the [searches and AI services](#search-and-ai-services):

- A result opens [beside its search](#links-beside) only where the Rust engine shows the results. The searches
  that come with the browser answer with HTML pages, whose links are their web view's: there a result opens in
  the search's own square. Where there is no web view their results do not show at all.
- Only at a text that is selected in a document or in a conversation can the user ask about it. An interactive
  page has [no selection](#text-links-and-images), and that of an HTML page is its web view's. The text of an
  interactive page goes with a question as a whole.
- The keys are read from the environment only (`EnvSecrets`), not from the operating system's key store:
  `SecretLookup` is where another place would go.
