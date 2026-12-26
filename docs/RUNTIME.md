# The client runtime

`crates/rweb-runtime` is a browser tab without a window: it fetches a page's frame stream
(`docs/PROTOCOL.md`), decodes and checks every byte of it, and keeps what the page is. A
document or scene page comes as its data, which the tab keeps and an embedder draws. An
interactive page comes as a guest module (`docs/GUEST.md`): the tab holds the module's
announcement, the page's first frame and its input for the embedder, which runs the guest, and
the runtime carries out the guest's requests. An interactive page driven by its server comes
with no module: its events go up and what it draws comes down (Server-driven pages, below). The
only code a client runs is WebAssembly; the runtime runs no page code of its own.

The core has no threads, clocks or executor, and builds for `wasm32-unknown-unknown`.
Everything outside the computation comes in through small traits:

| Trait | What it provides | Implementations |
|---|---|---|
| `transport::Fetcher` | one HTTP exchange, the body as a stream of chunks | `native::NativeFetcher` (feature `native`: hyper, tokio and rustls; HTTPS over HTTP/2 or HTTP/1.1, plain HTTP to loopback only, an optional cookie jar; see below), the embedder's own, test fetchers |
| `caps::Embedder` | permission decisions, the clipboard, the file picker | `caps::DefaultEmbedder` (ordinary capabilities allowed, elevated denied without a prompt, services unavailable), the embedder's own |
| `guest::GuestEngine` (with `GuestModule`, `GuestInstance`; defined in `rweb-host` and re-exported) | compiling and running a guest page's WebAssembly module | `rweb_guest::WasmtimeEngine` (crate `rweb-guest`, native only), test engines |

Futures are plain `Future`s polled by whatever executor the embedder has; nothing in the core
spawns.

There is one kind of runtime. `Runtime::new(fetcher, embedder, limits)` makes it;
`Runtime::with_guest_engine(engine)` gives it the engine its embedder runs guest pages on (one
for every tab), and `Runtime::with_cache_dir(root)` (not on wasm32) keeps verified module
bytes on disk. A runtime without an engine shows document and scene pages only. The crate's
one feature is `native` (the native fetcher and the cookie jar, not for wasm32).

## Loading a page

`TabHandle::navigate(path)` sends `GET path` with `Accept: application/x-rweb-frame`, naming the level
of the view vocabulary it reads (`docs/PROTOCOL.md`, section 1), and `X-Rweb-Mode: full`. A runtime
with a guest engine also lists, in `X-Rweb-Guests`
(`docs/PROTOCOL.md`, section 2), the guest modules of the tab's origin it holds
(`cache::kept`, below). The tab decodes the stream as it arrives, frame by frame, in the order
`docs/PROTOCOL.md` section 4.3 fixes; the decoder refuses any other order.

**An interactive page** (a full stream, no flag) is, in this order:

1. `GUEST_MODULE` (section 4.7): the module that runs the page, known before anything else. It
   is kept for the load in flight and handed to the embedder as soon as it arrives
   (`TabHandle::announced_module`, `TabInstance::announced_module`), so it can fetch and
   compile the module while the rest of the stream arrives. The tab never runs it. Once the
   load is over, `TabInstance::last_announced` still says which module the newest
   navigation's stream announced (until a newer navigation begins), so an embedder whose load
   failed can end what it began for that module, whether or not it saw the announcement.
2. `ROUTE_HEADER` (section 4.4): the route pattern and the capability mask, nothing else. A
   stream that announced no module and ends without a `SERVER_PAGE` (below) is a page without
   logic: the tab holds it with its first frame (`HeldRuns::Nothing`), which is all of it. If no
   first frame came either, there is nothing to show, and the load fails with
   `TabError::NoGuest(NoGuest::NotOffered)`. In a runtime without a guest engine, a route header after the
   announcement fails the load with `TabError::NoGuest(NoGuest::NoEngine)`.
3. `FIRST_FRAME_ZSTD` (section 4.8), when the server rendered one: decompressed under the
   frame limits and kept for the load in flight, with the page's id reserved then
   (`tab::FirstFrame`). The embedder gets it as soon as it arrives (`TabHandle::first_frame`,
   which is about the navigation in flight when first polled and resolves `None` once that one
   is overtaken; `TabInstance::first_frame`) and may draw it until the guest takes over. The
   tab never applies it.
4. `GUEST_INPUT` (section 4.7): the page's input for its module. The tab moves to `Held`
   (`TabState::Held`, a `HeldPage`: the path, the route header, the route values, the module,
   its input and the first frame, which keeps its page id) and records a history entry without
   a kept page: going back to it loads it again. The embedder's guest draws the page; the
   tab's own part of it ends there. `TabHandle::announced_module` also resolves with the held
   page's module, for an embedder that comes to it after the whole stream arrived.
5. `GUEST_BYTES_ZSTD`, only when the announcement says the module's bytes follow
   (`GuestBytes::Stream`): the tab goes on reading the stream after it held the page, for this
   last frame.

A page **driven by its server** (section 4.10) is the route header, the first frame, then
`SERVER_PAGE`. The tab holds it when that frame came, as it holds a page whose input came:
`HeldPage::runs` (`HeldRuns`) says which of the three it is, a module with its input, the
server's token, or nothing that runs it, and never two of them.

Where those bytes stand is one record of the navigation that brought them, moved in one place
(`TabInstance::move_bytes`): not promised, expected, arrived, handed out once
(`TabHandle::streamed_module`, still compressed and unchecked), or gone when the stream ended,
failed or was cut without them, a newer navigation began or the tab closed. A newer
navigation's announcement replaces the record, so an older stream's bytes never land on a
newer one, and its reader is told `None`. However a load ends, bytes it promised and did not
bring are marked gone, so whoever waits for them stops waiting. The bytes are checked by
`Runtime::accept_streamed_module` as a fetch checks a module: the announced size within the
module limit, a payload that decompresses to exactly that size, bytes that hash to the
announced hash; then they are held as a fetched module is (below). A reader that goes without
them, whether it waited or had the module before it needed to, declines them, and the tab does not
keep them, however late they arrive.

**A document or scene page** comes as a `PAGE_DATA` stream (section 4.9): the route header,
then `DOCUMENT_ZSTD`, or a scene in either of its forms. The runtime asks for every page with the
version of the written form of a scene it reads (`docs/SCENE.md`), so a server that writes that form
sends a `SCENE_DESC_ZSTD`, and one that does not know it, or whose scene has no such form, a
`SCENE_ZSTD`: the same page either way. The route header moves the tab to `AwaitingData`; the frame
is decompressed and decoded with the SDK's bounded decoder (`rweb::data`; for a `SCENE_DESC_ZSTD`,
`rweb::scene::wire`) into the page's `Document` or `Scene3dDesc`, which the tab keeps as the page
(`tab::DataPage`: the path, the route header, the value and its encoded size) and shows as
`View::Page`. Nothing is fetched beyond the stream, nothing is compiled or run, and a data page has
no guest, input or grants. A frame that does not decode and page data outside a page-data stream are
load errors, which the tab shows: of a scene in its written form, what is wrong with which part of
it.

**A document page may come in parts** (section 4.12): the runtime asks for pages with the level of the
view vocabulary it reads, and a server then sends the document as a view tree, `CONTENT_ZSTD` frames
and a `CONTENT_END`. Each frame is decompressed and read by the SDK's bounded reader
(`rweb::doc::content::ContentReader`), which holds the whole page to the limits of a content tree,
however many frames it comes in. The first frame is the page: the tab is `Ready` and shows it. What
follows is that page growing (`tab::Growth`): each frame's blocks are appended to its document, in
order. The tab lets the embedder draw whenever it waits for the network, so a page that comes slowly
is seen to grow; frames that are here already are taken in one turn, up to `tab::TURN_BYTES` of them,
so that what a page costs follows its size and not the number of its frames. An embedder that drew a
part of the page asks for the blocks after it (`TabInstance::grown`), and not for the whole document
again. `CONTENT_END` makes the page whole. A
stream that fails or ends without it, a stop and a newer navigation cut the page: what came of it
stays, `View::Page` has `TabError::Cut` as its banner, and the page is not kept for back and forward,
so going back to it loads it again. The tab's memory bound is checked after every part.

The fetcher follows redirects to the same origin and says where they ended
(`Response::url`). The page is kept under that path: its route values, its history entry and
the base its links resolve against come from where the redirects ended, not from what was
requested. An answer from another origin is an error.

Two answers are not the tab's to show, and fail the navigation with a typed error the embedder
acts on: an answer that is not a frame stream (`TabError::NotFrames`, with the URL and the
`Content-Type`; nothing of the body is read), which a browser may show some other way (an HTML
page in a web surface), and a redirect to another origin (`TabError::Redirected`, with the
status and the `Location`), which a browser may follow by opening the tab on that origin.
`TabHandle::withdraw` takes such a failure back when the embedder took the answer elsewhere:
the tab shows its last data page again, or nothing.

Any other status than `200` fails the load, and so do a request that did not complete, a
malformed or truncated stream, a payload that does not decompress to its declared length and a
frame over a limit: `TabError::Load`, with the path and the typed `LoadError`. An embedder that
says why in words of its own chooses them by that type; the texts of these errors are for whoever
wants to know more. `LoadError::Status` has the server's message when the answer was a frame stream
of a `SERVER_ERROR` alone, as a server answers a page that does not exist (section 3.1); any other
body is not read. The load fails for its status whether or not that message comes: it is waited for
at most a second, by the embedder's timer (`Runtime::set_timer`), and not at all without one. A
`SERVER_ERROR` frame in the stream of a page (section 4.6) fails the load with the server's status
and message (`TabError::Server`), and the path where the fetcher's redirects ended.

`TabHandle::navigate_as(path, site)` says who started the navigation (see
[Cookies](#cookies)); `navigate`, `reload`, `back` and `forward` are the user's or the same
site's.

### Another protocol major

The runtime reads protocol major 2 only (`docs/PROTOCOL.md`, section 6). A stream of another
major is refused at its header, before any frame, so nothing of the page is shown: the decoder
reports `LoadError::Version(VersionSkew)`, and `load_error` in `tab.rs`, the one place a load
error becomes a tab's, makes it `TabError::Version(VersionSkew)`. An older major is
`VersionSkew::SiteOutOfDate` (the site's server is out of date; a major 1 stream, which carried
page source, is one); a newer one is `VersionSkew::ClientOutOfDate` (this client is).
`VersionSkew::message` is the text to show. The tab fails as for any load: a tab whose last
data page loaded keeps showing it, with the error as its banner; otherwise the view is an
error page. The retired frame kinds and flags (section 5) are refused as unknown in a major 2
stream.

## The tab state machine

One enum (`tab::TabState`) and one transition function (`TabInstance::apply`), the only place
the state changes. Every navigation gets a new `NavId`; an event from any other navigation is
dropped, so a late response of an older navigation never replaces a newer page. An event the
current state does not take is dropped too (`Applied::Dropped`).

```text
               Navigate                Header                   Held (the page's input)
  (any) ──────────────────▶ Fetching ──────────▶ AwaitingInput ─────────────────────────▶ Held
                              │  │
                              │  └── DataHeader ──▶ AwaitingData ── DataReady ──▶ Ready
                              └───── Restore (back, forward to a kept data page) ──▶ Ready
  Fetching / AwaitingInput / AwaitingData ── LoadFailed ──▶ Failed
  Fetching / AwaitingInput / AwaitingData ── Cancel ──▶ Ready (the last data page) / Idle
  Failed(NotFrames | Redirected) ── Withdraw ──▶ Ready (the last data page) / Idle
  Fetching … / Failed ── ShowLast ──▶ Ready (the last data page, where there is one)
  (any) ── OutOfMemory ──▶ Failed (no page)          (any) ── Close ──▶ Closed (drops every event)
```

How much of a data page is here is a second, smaller machine inside `Ready`, moved in the same
function:

```text
  Growing(nav) ── DataMore ──▶ Growing(nav)
  Growing(nav) ── DataWhole ──▶ Whole
  Growing(nav) ── LoadFailed / Cancel / Navigate ──▶ Cut(why)
```

Only the navigation that brought the page's first part moves it: an event of any other is dropped.

`Idle` is a tab with nothing loaded. `Fetching` says whether the server has answered: the event
`Answered` comes with the head of the answer, before anything of the page. While a load is in
flight, and once it failed, the state carries the last data page that loaded (`last_good`). While
a load is in flight that page shows; a failed load (`Failed`) shows it with the error as a banner,
and a failure with no earlier page is an error page (`View::Error`). A held page is the embedder's
to show: the tab's view is blank for it (`View::Blank`), and it takes the place of the last data
page, which does not come back for the load after it. `Cancel` returns to the last data page, if
the tab still holds it.

`TabError` says why a page is not showing: `Load` (the network, the server or the stream, as the
`LoadError` in it says),
`Version` (another protocol major, above), `Server` (a `SERVER_ERROR` frame), `Guest` (the
page's guest failed or could not run; the embedder says why), `OutOfMemory`, `NotFrames`,
`Redirected`, `Cut` (only the first part of a page came), and `NoGuest` (`NotOffered`: the server offered
no module, does not drive the page and sent no first frame; `NoEngine`: the
runtime has no engine to run it; `Newer` and `Refused` are for the embedder to say of a module it
does not run).

History keeps at most `max_history` entries. Back and forward restore a kept data page without
a request, or load the entry again when it has none (a held page, one memory pressure
dropped, or one that was cut). `reload` loads the current entry again in place.

## Guest pages

A guest page's logic is a core WebAssembly module that follows the guest contract
(`docs/GUEST.md`). `guest` holds everything about one except running its code, which is an
engine's (`GuestEngine`); the host's core (the module's identity, the engine traits, the
limits, the lifecycle and the driver) lives in crate `rweb-host` and is re-exported there.
The embedder has an announced module, compiled on the runtime's engine, with
`Runtime::compiled_module` while the stream arrives ("The state of a module", below), and opens
the page with `Runtime::open_compiled_guest_page`, which starts at `Compiled`. The desktop browser
does so for a page whose stream announced a module (`docs/BROWSER.md`, guest pages). An embedder
that has a verified module some other way (`Runtime::kept_guest_module`,
`Runtime::accept_streamed_module`, `guest::fetch_module`) opens the page with
`Runtime::open_guest_page(origin, engine, module, info)`. Either way the page has a tab context of
its own.

- **The state of a module.** `module_state` is the one home of how each module stands, by its
  origin and hash (`ModuleState`: absent, fetching, compiling, ready, failed), and one function
  moves it. The bytes come from what the runtime holds, else from the page's own stream when its
  announcement says they follow, else from the module's address (the origin's
  `/_rweb/guest/<hash>`, at most the announced size), which is also asked when the stream's bytes
  did not come or did not check. Pages that need a module at the same time share one run of that:
  the address is asked once, the first bytes that check serve every page, whichever brought them,
  the engine compiles once, and each page gets the outcome. A page that goes leaves the others
  theirs, and the last one takes the work along. One that crashes while it carries the work on
  ends that work for the others, as if it had failed. The run fails when the address gave no module
  and no page waits for its stream any more, or when the module does not compile; a failure is
  that run's, and the next page that asks starts another. So does a page that asks once the address
  gave no module, while the pages before it still wait for their streams: it has the address asked
  again, and they go on by themselves. Modules on their way are known while a
  page waits for them; of the ready and failed ones the 16 asked for last are
  (`MAX_SETTLED_MODULES`). A ready module holds neither its bytes nor its code there: the bytes
  are the runtime's to keep (below) and the code the engine's, so ready says that it compiled when
  it was last asked for, not that its code is still there.

- **Identity.** A module is its BLAKE3 hash (`ModuleHash`). `VerifiedModule::verify` checks the
  bytes against the announced hash and the size limit; an engine is only ever given a
  `VerifiedModule`.
- **One state, one place that moves it.** `GuestState` (`Verified`, `Compiling`, `Compiled`,
  `Starting`, `Idle`, `Handling`, `Stopped(reason)`) changes only in `GuestState::apply`; a
  stopped guest is never called again. Stopping bumps a generation: a call or a request begun
  before the stop brings its result back to a page that drops it. The driver
  (`GuestPage::settle`) carries a mark cleared on every outcome; dropping it in the middle of a
  step stops the guest (`StopReason::Abandoned`), since what that step did is lost.
- **Calls.** `settle` compiles, instantiates and starts the guest the first time, then delivers
  queued input (events, answers, a resync) in one `rweb_input` call while the guest is idle,
  and waits for its requests' answers. `click`, `queue_events`, `stop` and `close` change what
  it does next. Events queue up to a bound while the guest is busy.
- **Output.** Each call's output is checked whole before any of it takes effect
  (`check_output`): the export's result, the size, the records, a snapshot where one is due,
  increasing request numbers, only capabilities the page was granted, and the bounds on
  requests per call and in flight. Then the batch goes to the page's `ViewReader`, and the
  requests begin.
- **The view.** A patch the reader refuses keeps the last good frame, and the guest is sent
  `resync`; a refused snapshot stops it. `GuestPage::tree` is the frame to draw and
  `GuestPage::banner` (one function, from the state) what to show over it.
- **Log lines.** The `log` records of every call's output (also of a call that failed, which
  is how a panic's message survives the trap that follows it) go to the page's console: lines
  of output to `Stdout`, lines of error output and panic messages (`panicked: …`) to `Stderr`,
  at most 64 per call (`rweb_view::guest::log::MAX_LINES`), each cut at 4096 bytes
  (`MAX_LINE_BYTES`); the lines past the bound are counted in one line of their own.
- **What the embedder reads.** `GuestPage::started` (its start call returned: it ran),
  `GuestPage::has_work` (input or answers wait and nothing drives it: call `settle`), and
  `GuestPage::stale_answers` (server function calls answered `stale`; see
  [Server function calls](#server-function-calls)).
- **Requests.** A `call` is a server function exchange (below). The capability commands go
  through `capuse`, the one path from a use's arguments to its value: the check at the use in
  the grant table, the wait for the user's answer and the check again after it, then the work
  over the context's fetcher, the origin's key-value store, the navigation queue
  (`GuestPage::take_navigation_requests`, at most 16 kept) or the embedder. The page's grants
  are minted when it opens, from the capabilities `GuestPageInfo` lists (its route header's);
  the start record lists those granted. A request for a capability the guest was not granted
  stops it (`StopReason::Ungranted`); a use the user refused, revoked or has not answered is
  answered `refused`. A command the runtime does not know is answered `unsupported`.
- **Closing.** `GuestPage::close` (and dropping a page that has not stopped) stops the guest,
  revokes its context's grants with their prompts and closes its GPU account.
- **Engines** compile, instantiate and call, each returning a future, moving bytes only, so an
  engine may run the guest on another thread. The engine enforces the time of each call and
  the guest's memory (`InstanceLimits`); the core reads no clock and starts no thread.
  `check_interface` is the contract's import and export check every engine runs.

`rweb-guest` is the native engine: Wasmtime with Cranelift, default features off (no WASI, no
component model, no async, no code cache on disk, no loading of precompiled code). Compiling
runs on a thread of its own and each instance on a thread that owns its store, answering
futures, so nothing blocks the thread that drives the page. Every WebAssembly feature switch is
set explicitly to the contract's set (`rweb_guest::FEATURES`), so a module using anything else
is invalid. Each call (and instantiation) has an epoch deadline; a ticker thread advances the
epoch while any deadline runs and sleeps without waking while none does (one count of running
deadlines, behind the lock the thread waits on, `WasmtimeEngine::running_deadlines`). A
resource limiter bounds the whole instance: one memory, growing no further than the limit; at
most four tables, with at most 100,000 elements between them; one instance per store. Every
length the guest gives is checked before anything is copied, and compiled modules are kept by
hash, the 16 asked for last (`DEFAULT_CACHE_CAPACITY`). Cranelift compiles a module's functions in
parallel on the engine's own thread pool (one thread fewer than the machine's cores), at
optimisation level `none` (`OPT_LEVEL`). One module compiles at a time per engine
(`MAX_CONCURRENT_COMPILES`, `CompileGate`), since each already uses the whole pool: the others
wait their turn in the order they asked, a compile whose caller went away while it waited
never starts, and one that started keeps its turn until its thread ends. A call that fails
hands back what the guest wrote before the failure (`CallFailed`), so its log lines are not
lost.

## Server-driven pages

`server_page` runs the pages whose logic stays on their server (`docs/PROTOCOL.md`, section 11). How
they are driven (the exchange below, its bounds, the retry, the leave, what a page's stream must
hold) is `rweb_host::server_page`, which the wasm shell calls too (`docs/WEB.md`); this module
carries its requests over the runtime's `Fetcher`, with the embedder's timer. Such a page is a
`GuestPage` whose instance is remote: the same driver, the same check of every output, the same
reader, grants, requests, states and notices. `Runtime::open_server_page(origin, info, start)` makes
it, in a tab context of its own; its start call gives back the first frame the stream brought, and
each later call is one events request, whose answer reaches the driver output by output
(`GuestInstance::more`), so a batch is drawn as it arrives. `GuestPage::revision` moves on with
each, for an embedder to repaint on. No engine takes part, and no module is fetched. However much of
an answer is there at once, each output that draws or asks for something is a turn of its own: the
driver lets the thread go before it takes the next one, and also after every `guest::TURN_BYTES` it
reads, whether or not they were an output. That is so for a held request's answer too, whether or
not a request of the page waits meanwhile. A refused patch that asks for nothing is not one: the
whole view that makes it good, when it follows in the same answer, is shown with it, so the page is
not seen without it (unless that view is itself longer than what is read in a turn). A held request's
answer is given up at such a patch, and the page asks for the view.

To let the thread go, the page's work is pending and has asked to be polled again already. When to go
on is the embedder's: at once, where what runs the work lets the window draw between two polls, as in
the desktop browser; the wasm shell goes on in a later task of the browser (`docs/WEB.md`). An embedder
that polls the page's work again by itself, to draw between two batches, lets the thread go there too.

What the user does meanwhile waits in the driver's queue, whose rules are a busy guest's
(`docs/VIEW.md`, section 14, "What waits to be sent"): an input's newest value takes the place of
the one that waits, as the rows a long list needs do, and a click, a change or a submit is never
merged. A call takes at most `GuestInstance::max_input_bytes`, for these pages the largest events
request a server takes (`Limits::max_events_bytes`); what does not fit goes, in order, with the
next.

The exchange is one state, moved in one place (`Remote::set`):

| State | On | Goes to |
|---|---|---|
| idle | the driver has input, or the last answer ended `busy` | answering (the next number, first try) |
| idle | the last answer said that the page watches (section 11.9), nothing waits to go up, and the page is shown | held |
| held | an `output` record | held; the driver checks and shows it |
| held | `end` | idle, and held again if the answer said `watching` or `busy` |
| held | the driver has input | answering; what is left of the held answer is read and dropped |
| held | the connection failed, a `5xx`, the answer cut short or past its time | held again: at once the first time, then after pauses of 1, 2, 4, ... at most 30 seconds |
| held | another `4xx` | idle, until an answer says again that the page watches |
| held | `410`, `403`, `ended`, a malformed answer | over, as for answering |
| answering | an `output` record | answering; the driver checks and shows it |
| answering | `end` | idle |
| answering, first try | the connection failed, a `5xx`, the answer cut short or past its time | answering (the same number and body, second try) |
| answering, second try | the same | over (`StopReason::ServerSilent`) |
| answering | `410` | over (`ServerGone`) |
| answering | `403`, or `ended` with kind `refused` | over (`ServerRefused`) |
| answering | another `ended` | over (`ServerEnded`) |
| answering | another status or media type | over (`ServerSilent`) |
| answering | records that do not decode, or more outputs than the bound | over (`MalformedOutput`) |

An output that breaks the contract stops the page as any guest's does, with the same reasons
(`Ungranted`, `MalformedOutput` and the rest).

**What the page draws by itself** comes in the answer to a held request. The client counts the outputs
it took since its last events request, and says how many in every held request and in the events
request after one, so that a server which gave it more answers with a snapshot. A held request is no
work of the page (`GuestDriver::has_work` stays `false`, and `settle` ends): an embedder that shows a
page which `GuestPage::watches` awaits `GuestPage::listen` beside everything else, draws when it
resolves, settles, and listens again. It says with `GuestPage::set_shown` whether the user can see the
page; one they cannot see asks for nothing new. What comes is taken in as what a call brings, by the
same code, so what the user typed, opened or scrolled to is kept by the same rules.

An instance that is over is never called again. A page stopped or closed while an answer is on
its way drops it: the driver's generation guard is the one a guest's late answer meets.

What an embedder does for these pages:

- **A timer.** The runtime has no clock, so `Runtime::set_timer` gives it one; with it an answer is
  waited for no longer than `server_answer_time`, counted from sending the request and again from each
  output that took a turn: what the page takes to show them is no time of the server's. Without it
  only the fetcher's own timeouts apply, and a held request that is lost twice is not sent again
  before the page's next event.
- **A clock**, for these pages and for a guest's: a text input's quiet time (`docs/VIEW.md`,
  section 17) and the page's timers (`docs/GUEST.md`, section 4) are counted by `Runtime::with_clock`.
  `GuestDriver::next_due` says how long is left until the first of them is due, and
  `GuestDriver::tick`, called when it passed, queues what is. Without a clock such an input reports
  each edit, and a page is told at once that its timer does not run.
- **Whether the page is shown.** `GuestPage::set_shown` says so when it changes: the timers of a page
  that is not wait until it is, and it leaves no request with its server.
- **`ServerGone`.** The rule of a stale module: `rweb_host::guest::stale_step` says whether to
  load the page again (once per navigation, with the notice `STARTED_AGAIN`) or to leave it as
  it is (`NOT_LIVE`). Before it loads the page again it keeps the last frame and its controls;
  `rweb_view::Controls::restarted` then moves what the user entered to the fresh first frame, and
  the page takes the result over as it does what was entered before it ran. `started_again` words
  the notice with what had no place, `not_started_again` the one for a load that failed.
- **Leaving.** A page that goes while its server still has it queues a leave;
  `Runtime::take_departures` gives those futures to run (at most 16 wait), best effort.

## Modules held and on disk

- **Modules held.** `cache::kept::ModuleKeep` is the one home of the module bytes a runtime
  has: verified modules in memory (at most 16, `MAX_MEMORY_MODULES`, and 32 MiB,
  `MAX_MEMORY_BYTES`, across every origin, the least recently used out first) over the disk
  store. Only verified bytes get in: a module fetched from its address, read back from disk,
  or carried in a page's stream, each after the check a fetch makes. A lookup tries memory,
  then disk (a module read back is held in memory too); every module had by any way is held in
  both. What it holds for an origin is what that origin's page requests list in
  `X-Rweb-Guests`: memory's first, then the disk's, each most recently used first, at most 16
  hash prefixes (`HeldGuests::MAX_MODULES`). A module listed whose file then fails its check
  is fetched from its address, as without the list. Each module had is logged in the tab's
  transfer log with where it came from (`TransferKind::Module`, `guest::ModuleFrom`: in the
  stream, from memory, from disk, fetched).
- **Module bytes on disk.** A runtime with a cache directory (`Runtime::with_cache_dir(root)`)
  keeps each module it verified under `<root>/modules/v1/<partition>/<hash>`
  (`cache::modules::ModuleStore`). `modules/v1` names the layout; `<partition>` is 32 hex
  digits of a BLAKE3 key derivation of the origin under a fixed context
  (`cache::partition_name`), so the directory does not show which origins the user visited,
  and a module one origin uses is never read for another; `<hash>` is the module's hash in 64
  lowercase hex digits, and the file holds exactly its bytes. Files are written whole (a
  temporary file in the same directory, then a rename), so a reader sees the old file, the new
  one or none; temporary files a minute old or more are removed when the store is listed. The
  order of use is each file's modification time, set by a write and by every read that
  verified. The store keeps at most `GuestLimits::max_stored_module_bytes` across every
  origin: after a write it removes the least recently used files until the total fits (a
  listing looks at no more than 4096 files, `MAX_LISTED`), and a module larger than the bound
  alone is not written. A read is the fetch's check again: the file's size against the
  announced size first, at most that much read, then `VerifiedModule::verify`. A file that
  fails it is removed and the module is fetched; a directory or a link where a file belongs is
  a miss and left alone. Nothing on disk makes the runtime fail or panic: an I/O failure is a
  miss, or a module that is not kept. Two processes may share the directory: two writers of
  one module write the same bytes, and a file another process removed is a miss. Compiled code
  is never written. Where the directory cannot be created or read, modules are fetched every
  time; `Runtime::module_store_dir` says where modules are kept, if anywhere. Without a cache
  directory, nothing is kept on disk.
- **An old cache directory.** Versions of the runtime that ran pages from their source kept
  those sources under `<root>/v1/` (`cache::OLD_LAYOUT`). Nothing reads them, and nothing
  writes there. `with_cache_dir` sweeps them (`cache::sweep_old_layout`): it removes exactly
  the files of that layout (named by a 64-digit hex hash, in a directory named by its first
  two digits, in a 32-digit partition, and the writer's temporary files), never reading them,
  then the directories they leave empty. Anything else in the tree stays, with the
  directories that hold it. One sweep looks at no more than 4096 entries (`cache::MAX_SWEPT`),
  so a large tree goes over several starts, and a sweep that fails part way leaves what the
  next one finishes.

## Interactive pages as the view format

Every frame of an interactive page is a batch of the view format (`docs/VIEW.md`), the same
bytes whoever produced them: the server's first frame (a snapshot) and each batch its guest
sends. `view::ViewReader` (from `rweb-host`, shared with the wasm shell) is the drawing side's
tree and the one place that decides what shows: a snapshot replaces the tree; a patch applies
only to the tree of the same page, producer and the batch just before it; a batch the tree
refuses changes nothing. When a render cannot be shown, the last good frame of the same page
stays (`Shown::Kept`, shown with a banner); a page with no good frame has none
(`Shown::Failed`). Batches are applied under `rweb_view::Limits` (by default 128 levels and
20,000 nodes).

A page written with the SDK builds its elements with `rweb::ui`, compiled into its guest:
`div`, `h_flex`, `v_flex`; `.id`, `.aria_label`, `.child`, `.children`, `.on_click`, and
the style methods `p_1 p_2 p_4 px_2 py_1 gap_1 gap_2 gap_4 flex flex_col flex_row flex_1
size_full w_full h_full items_center justify_between justify_center text_sm text_lg text_xl
font_bold border_1 rounded_md cursor_pointer` and `bg text_color border_color` (with a color);
`window.use_keyed_state(key, cx, init)`, `Entity.read`/`update`, `cx.notify()` and
`cx.spawn(..)`. Forms add `form`, `button`, `text_input`, `text_area`, `checkbox`, `switch`,
`radio_group` and `select` (with `.option(value, label)`), the same type with `.name`,
`.disabled`, `.read_only`, `.required`, `.placeholder`, `.max_length`, `.pending`, `.submit`
and `.report`, and the handlers `.on_input`, `.on_change` and `.on_submit`: a submit handler
gets every named control's state. Text adds `paragraph` and `heading(level)`, whose children are
the runs `strong`, `emphasis`, `code` and `link(href, text)` and plain text, `image(src, width,
height, alt)` and `link_box(href)`, a box that is a link (`docs/VIEW.md`, section 15): a link is
followed by the browser, so it has no handler. A URL is written as it reads and is encoded (a
space, an accent); one with a scheme no page may use fails the render, as a run outside a
paragraph does. `scroll()` is a box that scrolls (`.max_height(pixels)`, `.horizontal()`), and
`list(total, row_height)` a long list whose children are `row(index)`s: the page holds the range
its `.on_viewport` handler was told last, which starts as `ViewportEvent::start(rows)`, and gives
a link to the others with `.more(href, text)` for a reader that shows only the rows held
(`docs/VIEW.md`, section 16). Where anything is scrolled to is not the page's to know. The value a
page gives a text input is a write that applies only where the user has not moved on
(`docs/VIEW.md`, section 14). `rweb::view` turns each render into a batch with the mapping
`rweb_view::style::element_props` gives (`docs/VIEW.md`, section 9), so a guest and the server's
first frame give the same bytes for the same tree. The SDK records a color style in a form the
mapping does not read, so a color draws nothing yet.

## Console

What a guest logs goes to its page's `console::Console` (`TabContext::console`, of the page's
own context), with the stream and the page that logged it; it never reaches the host
process's stdout or stderr. The console holds at most `RuntimeLimits::max_console_bytes`
(64 KiB, each line counted with 32 bytes of overhead, `console::LINE_OVERHEAD`): the oldest
lines go first and are counted (`Console::dropped`), and a line longer than the whole bound is
cut. A guest that logs without end costs its calls and never more memory than the bound. The
browser's devtools drawer shows it.

## Capabilities

A capability exists only as a token (`caps::CapabilityHandle`) the runtime mints when a page
asks for it: for a guest page, the capabilities its route header lists, minted when the page
opens. The token wraps the SDK's own capability type, made through its runtime-only
constructor, around a grant in the runtime's `GrantTable`, minted for that page in that
context. It never leaves the host: a guest names the capability a request uses by its kind,
and the runtime uses the token it minted for the page. A copy of a token is the same grant.

A grant's life is one `GrantState` (`NotAsked`, `Pending(prompt)`, `Granted(scope)`, `Denied`,
`Revoked`), and the table is the only place it changes (the `caps` module documentation draws
the machine):

- Ordinary capabilities (`OriginHttp`, `OriginKvStore`, `Navigator`) are granted or not by
  `Embedder::decide` when minted; one refused is not granted, and the start record does not
  list it.
- Elevated ones (`ClipboardRead`, `ClipboardWrite`, `FilePickerRead`, `CrossOriginHttp`) start
  from `Embedder::elevated_policy`: allow, deny, or ask (`DefaultEmbedder` denies). Asking
  queues a `Prompt` naming the origin and exactly what is asked (`Ask`); the embedder shows
  `GrantTable::visible` (or `visible_for(tab)`), is told of changes through
  `Embedder::prompts_changed`, and reports the user's `Answer` with `Runtime::answer_prompt`:
  for this page, for the origin for the session, or deny. The clipboard and file picker prompt
  when the page loads; `CrossOriginHttp` is a right to ask, per other origin, at the first
  request to it.
- Every use re-checks (`GrantTable::check_use`): the token must be the runtime's, of the
  request's kind, of the calling context and origin, and granted. An asynchronous use of an
  undecided grant waits for the answer and is checked again after it; a clipboard write, the
  one synchronous use, answers that the user is being asked. A decision of the user's
  (denied, revoked, unanswered) is answered `refused`.
- Revocation is final for a grant: `Runtime::revoke_grant` (the user, from the chrome),
  `TabHandle::revoke`, `GrantTable::revoke_origin`, and closing a tab or a guest page (which a
  browser does when the tab leaves the origin). A token minted earlier fails at its next use.
- Prompts queue (at most four per tab, `caps::MAX_PROMPTS_PER_TAB`); a new one never replaces
  the visible one. When a tab shows another page, the prompts of the page it left are dropped
  and an answer to them is ignored. `GrantTable::granted` lists what an origin holds that the
  user granted, for a browser's revocable pills.

`OriginHttp` gets a path on the page's origin. `CrossOriginHttp` gets an `https://` URL
(`http://` only to a loopback host). Both are a `GET` answered by the body alone, as UTF-8
text, only on `200`, within the server function response bound; another status is answered
with the status. `OriginKvStore` gets, sets and removes keys of the origin's store, in memory,
bounded in bytes. `Navigator` takes a path (absolute, or relative to the page) or such a URL,
checked by `nav::resolve` (the same resolver as `TabHandle::resolve_link` for document links);
requests are recorded with the page that made them, in that page's own context, for the
embedder to take.

## Limits

Always on, configurable through `RuntimeLimits` (its `with_*` builders and fields). Every
limit hit is an error value or a diagnostic; the tab and the runtime stay usable.

| Limit | Default |
|---|---|
| frame stream decoding (`FrameLimits::DEFAULT`): one frame, both lengths / one stream / the route header's target | 16 MiB / 64 MiB / 4 KiB |
| server function response, and an `OriginHttp` or `CrossOriginHttp` body | 16 MiB |
| a `409` or error body read from a server function | 4 KiB |
| history entries | 50 |
| key-value store per origin | 1 MiB |
| console per tab | 64 KiB |
| tab memory, soft / hard (`MemoryLimits::DEFAULT`) | 48 MiB / 96 MiB |
| a guest page (`GuestLimits::DEFAULT`): module size, time per call, memory, output per call, requests per call and in flight, queued events | 16 MiB, 1 s, 64 MiB, 16 MiB + 64 KiB, 64, 64, 64 (`docs/GUEST.md`, section 6) |
| a guest call's input | twice the server function response bound plus 1 MiB |
| an answer of a server that drives its page: how long it is waited for, from sending the request and again from each output that took a turn (`RuntimeLimits::server_answer_time`, with a timer set) / its outputs (`max_answer_outputs`) / each output | 30 s / 64 / a guest call's output bound |
| leaves waiting for the embedder (`server_page::MAX_DEPARTURES`) | 16 |
| a guest call's log lines | 64, each cut at 4096 bytes |
| modules held in memory, across every origin | 16 and 32 MiB |
| modules known to be ready or failed, across every origin (`module_state::MAX_SETTLED_MODULES`) | 16 |
| module bytes on disk, across every origin (`GuestLimits::max_stored_module_bytes`) | 128 MiB |
| modules listed in `X-Rweb-Guests` | 16 |
| entries one sweep of an old cache directory looks at | 4096 |
| prompts waiting per tab | 4 |
| navigation requests a page keeps for the embedder | 16 |
| transfer log per tab (`transport::MAX_TRANSFER_LOG`) | 256 events |
| pages fetched ahead (`AheadLimits::DEFAULT`): in flight per tab / in all; held per tab / in all, by count and by bytes; how long one is held; how soon a target is fetched again; entries tracked | 2 / 6; 8 and 1 MiB / 32 and 4 MiB; 30 s; 10 s; 256 (see Fetching ahead below) |
| GPU memory per origin (all its tabs' 3D views) | 64 MiB |
| one 3D model file | 32 MiB |
| one image file of a page (`max_image_bytes`); its pixels are charged to the GPU memory of its origin | 8 MiB |

Tab memory (`memory::MemoryUse`, computed from what the tab holds, never kept on the side)
counts the page shown (a data page's encoded data, or a held page's input and first frame,
`page`), the data pages kept for back and forward (`history`) and the answers it holds
fetched ahead (`ahead`). A guest's own memory is its engine's to bound. `memory::pressure` is
the one place that compares the total with the tab's bounds. Over the soft bound the tab
first drops what it fetched ahead (the oldest first), then the data pages of history entries
it is not showing (back and forward load them again); over the hard bound after that, the
tab fails with an out-of-memory error page and drops every page it kept.

GPU memory is a separate class. The runtime keeps one `rweb_3d::quota::VramLedger` per origin
(`Runtime::gpu_ledger`) and gives each tab an account on it (`TabContext::gpu`); a 3D view
charges every model, image, buffer and texture to it before creating them, and a refusal is
shown in the view, not an error page. `MemoryUse::gpu` reports a tab's bytes; they are not
part of the soft and hard bounds above. Closing a tab closes its account. The images of a page
are charged the same way, by what draws them. A model's or image's source
must be a path on the page's own origin (`transport::asset_url`); `transport::fetch_asset`
fetches it with a `GET`, accepts only `200`, and stops reading at the size limit. See
[`THREE_D.md`](THREE_D.md).

The native fetcher (`native::NativeFetcher`, feature `native`) has its own bounds, in
`native::NativeLimits` (`with_*` builders), set with `NativeFetcher::new(NativeConfig)`; each is
an error value naming the URL:

| Native fetcher limit | Default |
|---|---|
| response body (enforced while streaming) | 64 MiB |
| response head: header bytes / header fields | 64 KiB / 100 |
| same-origin redirects followed by a `GET` | 5 (a URL seen twice is a loop error) |
| connect (name resolution and TCP) | 15 s |
| TLS handshake | 10 s |
| from sending the request to the response head | 60 s |
| idle time between body chunks | 60 s |
| connections kept open: per origin / in all | 6 / 32 |
| how long an unused connection stays open | 30 s |
| connections opened ahead: waiting for a request at once / opened in a minute / to one origin in a minute | 4 / 12 / 1 |
| TLS sessions kept: per origin / in all / their bytes / the largest one | 4 / 256 / 1 MiB / 32 KiB |
| how long a TLS session is kept, from the full handshake it goes back to | 1 h |

It speaks HTTPS (rustls on aws-lc-rs, TLS 1.2 and 1.3, post-quantum key exchange first; ALPN
`h2` then `http/1.1`) and keeps connections open per origin: one HTTP/2 connection that carries
every request to it, or HTTP/1.1 connections (one request at a time each) that go back to the
pool once an answer is read to its end (to its last byte, where it said how long it is). Page
loads, fetches ahead, module and asset fetches and server calls to an origin share them; a
request without credentials never does. A request that fails on a kept connection before any
byte of its answer came is sent once more on a new connection when nothing of it was sent or it
is repeatable (a `GET`, or a request marked `Request::idempotent`); never after a timeout or a
partial answer. `NativeFetcher::pool` counts the connections, and each `Response::reused` says
whether it came on a kept one (the transfer log shows it). The module documentation of `native`
has the states.

What a server leaves for resuming a TLS session is kept in memory, each origin's apart, so a
later connection to that origin resumes the session instead of negotiating in full. The origin
(scheme, host and port) is the connection pool's own key. A request without credentials neither
offers a session nor leaves one, and nothing is ever sent as early data. The store is one list
with one place that reads and changes it (`native/sessions.rs`): past a bound the oldest entry
goes first, and one over its lifetime is gone the next time the store is used.
`NativeFetcher::sessions` counts what is kept. `NativeFetcher::clear_origin` and `clear` forget
sessions and close the pooled connections; clearing a cookie jar does the same in every fetcher
that applies it (see Cookies below).

Certificates are
checked by the operating system's verifier and trust store (`TrustRoots::Platform`);
`TrustRoots::PlatformAnd` adds roots and `TrustRoots::Only` replaces them. Plain `http://` is
allowed only to `localhost`, `127.0.0.0/8` and `[::1]`; any other scheme or host is refused
before connecting, and a malformed URL is an error. Redirects are followed only for `GET` and
only within the origin; a redirect to another origin comes back as the `3xx` response,
`location` included, for the embedder to decide (a top-level navigation may follow it by
switching the tab to that origin). The runtime's own limits above still apply to what it reads
from a body.

A request that does not complete is a `transport::FetchError`: a text that says what happened, and
its `FetchErrorKind`, for whoever decides something by it. The native fetcher takes the kind from the
type of the error it met, never from its text; a fetcher that cannot tell says `Other`.

| Kind | What the native fetcher means by it |
|---|---|
| `Refused` | the address refused the connection |
| `NameUnknown` | the system's resolver gave no address for the host, for whatever reason |
| `TimedOut` | one of the four timeouts above was over, or the system's own |
| `Certificate` | the server showed no certificate, or one that is not valid for the host or not trusted. The handshake ends there, so nothing of the request was sent on that connection |
| `Unreadable` | the answer is not HTTP (or not TLS), or is past a bound above |
| `Redirect` | the server redirects in a circle, too often or to where no request may go |
| `Other` | anything else: a connection that was reset or closed too early, a host there is no way to, a request that cannot be sent; and over HTTP/2 also an answer that is not HTTP/2, or whose head HTTP/2 itself refuses for the bound on its bytes, which its implementation does not tell from a stream that broke |

Of a host with several addresses the error is that of the last one tried, but for one that this
computer has no way to: `localhost` with nothing running is `Refused` also where there is no IPv6.

## Cookies

A native client keeps HTTP cookies in a `cookies::CookieJar` (feature `native`), which the
native fetcher applies once it is given one (`NativeFetcher::with_cookies`). A fetcher without
a jar passes the headers as they are.

**What is stored.** The rules are `rweb_protocol::cookie` (RFC 6265, with the stricter storage
rules of RFC 6265bis): `Cookie::parse` reads one `Set-Cookie` value into a record (name, value,
the host that set it, host-only or a domain, path, `Secure`, `HttpOnly`, `SameSite`, expiry,
creation time) or refuses it with a `SetCookieError` saying why; `Cookie::matches` decides
whether a request carries it; `cookie_header` orders and joins the matches. The jar holds the
records in memory (nothing is written to disk) behind a lock, so clones share it across
threads, and reads one injected clock (`CookieClock`, seconds since the Unix epoch) at every
access: an expiry is evaluated when the jar is read, and what has expired is removed then. A
cookie with the same name, domain field and path replaces the stored one (keeping its creation
time); an expired one deletes it. `CookieJar::clear` and `clear_origin` remove cookies, and
with them the TLS sessions and pooled connections the native fetchers applying the jar keep for
the same hosts;
`cookies_for_host` lists them without counting as a use.

| Cookie limit | Default |
|---|---|
| cookies per domain field (`CookieLimits::max_per_domain`) | 50 |
| cookies in the jar (`CookieLimits::max_total`) | 3000 |
| one `Set-Cookie` value / name and value / an attribute value | 8 KiB / 4 KiB / 1 KiB |
| expiry | at most 400 days from when it was set |

Past a bound the jar evicts the least recently used cookie of the domain, then of the whole
jar (a cookie is used when stored and when a request carries it).

**Where it applies.** Every `transport::Request` says whether cookies go with it
(`Credentials`):

| Request | `credentials` |
|---|---|
| a navigation's frame stream (`open_page`) | `Navigation(site)`: `SameSite`, or `CrossSiteNavigation` when another site started it |
| a page fetched ahead (`ahead_request`) | `Ahead(site)`: the cookies the navigation would carry; nothing it sets is stored |
| a guest module fetch, an asset fetch | `Include(SiteContext::SameSite)` |
| a server function call (`rpc_exchange`, `ServerRpc`) | `Include(SiteContext::SameSite)` |
| `OriginHttp` | `Include(SiteContext::SameSite)` |
| `CrossOriginHttp` | `Omit`: no cookie goes, none is stored |

Every request the runtime makes with cookies goes to the tab's own origin. A navigation says
who started it: the embedder passes `SiteContext::CrossSiteNavigation` to
`TabHandle::navigate_as` for a link or a redirect on another site's page, and that request
carries the origin's `Lax` and `None` cookies but not its `Strict` ones; everything else is
same-site. A navigation's request (`Credentials::Navigation`) sends cookies as `Include` does,
and stores those set by a redirect hop or a frame-stream answer, but none from a final answer
that is something else (an HTML page is not the runtime's to show; whatever shows it asks for
it with its own cookies). The native fetcher consults the jar at every hop: the hop's `Cookie`
header comes from the jar for the hop's URL, and its `Set-Cookie` headers are stored before the
redirect is followed, so a cookie a redirect sets goes with the next hop, and a cross-origin
`3xx` comes back unfollowed with its cookies already stored. With a jar the fetcher owns the
`Cookie` header (one a request carries is dropped) and removes `Set-Cookie` from every response
it returns.

**What a page can and cannot do.** Nothing. No guest command, SDK item or capability reads or
writes cookies, `HttpOnly` or not, and the runtime itself never holds one: requests leave it
without a `Cookie` header, and responses reach it without `Set-Cookie`. `OriginHttp` returns
the body only; like any request to the origin it carries the origin's cookies, so a server may
choose to echo what it receives. `CrossOriginHttp` carries none.

## Server function calls

A page gets each server function's schema hash in its input (`docs/PROTOCOL.md`, section 4.7;
the hash is section 8's), and sends it back with each call. A guest's `call` request is one
exchange (`transport::rpc_exchange`, section 7): a `POST` to `/_rweb/rpc/<name>` with
`Content-Type: application/x-rweb-rpc`, the schema hash the guest gave in `X-Rweb-Schema`, the
argument bytes as the guest encoded them, and the origin's cookies. A guest's call does not
say whether its function is idempotent, so it is never sent twice. A name that is not a server
function name is answered `error` without a request.

- `200`: the body, read within the server function response bound, is answered `ok`.
- `409`: the page was loaded from an older build. The short plain-text body is read (at most
  4 KiB) and dropped; the runtime reports a stale answer (`RpcOutcome::Stale { current }`,
  with the server's current hash from `X-Rweb-Schema`, if it is there and well formed), and the
  guest gets it as `stale`, with that hash. The guest page counts it
  (`GuestPage::stale_answers`). No code is installed, nothing is merged, and the call is not
  sent again.
- Any other status is answered with the status, and the body's text when it is at most 4 KiB
  (a longer body is not read as a message); a transport failure or an oversized `200` body is
  answered `error`.

What a stale answer leads to is the embedder's, by one rule every embedder follows
(`rweb_host::guest::stale_step`, re-exported as `rweb_runtime::guest::stale_step`): the
embedder marks the page's module (`reload_mark`) once, and the first stale answer of a module
loads the page again (`StaleStep::Reload`: a new announcement, a new module). A stale answer
after that reload, for the same module, leaves the page as it is with the notice
`guest::OUTDATED` (`StaleStep::Outdated`), and nothing reloads by itself. The desktop browser
and the wasm shell both follow it.

Client code compiled into the embedder calls through `transport::ServerRpc`, the SDK's
`RpcTransport` over a fetcher: there a `409` is `RpcError::SchemaConflict { current }`, and the
transport records the server's current hash for `schema_of`.

## Fetching ahead

A tab can fetch the page a link of the page shown points to before the user follows it
(`TabHandle::fetch_ahead(href)`), and hold the answer so that following the link draws at once
(`TabHandle::take_ahead(path)`, handed out once). What is fetched is the page's frame-only
answer (`X-Rweb-Mode: frame`, `docs/PROTOCOL.md` section 4.8), marked `X-Rweb-Purpose: ahead`:
an interactive page's first frame, or a document or scene page's data, and nothing else. No
module, page input or server call is fetched ahead, and nothing held runs, compiles, prompts,
changes the history or the URL bar, or logs to the console. The load that follows the click is
made as always, and what it brings takes over.

It is refused (`ahead::NotFetched`, with why) when fetching ahead is off
(`Runtime::with_fetch_ahead(false)`, `Runtime::set_fetch_ahead`), when the runtime has no clock
to bound it by (`Runtime::with_clock`), when the tab has no page loaded (`Ready`, or `Held` for
the embedder that runs its guest) or is loading one, when the link leaves the page's origin, is to the page shown or is not a link, and
when a bound or the target's state says no. The request carries the headers a frame-only
request carries (no `X-Rweb-Guests`: a frame-only answer does not depend on it), plus the
marker, and the cookies a navigation by that link would carry (`Credentials::Ahead`; whatever
its answer sets is not stored). Any answer but a `200` frame stream (a server may decline with
`503`) is a declined fetch, dropped quietly; a stream that is not frame-only, carries more than
one frame or is of another protocol major is a failed one.

Each target of a tab is in one state, kept in one store (`ahead::AheadStore`) and moved in one
place keyed by tab and path, with the tab's generation: `fetching`, `held`, `used`, `dropped`
(failed, too large, expired, displaced by a newer one, dropped for memory, abandoned) or
`declined`. An answer that lands after its tab left the page lands nowhere. A held answer is
never authority: it lives in memory only, is never written to disk, never answers a reload or a
typed address, is dropped when the tab leaves the page it was fetched from (any navigation,
closing, or failing for memory), when the switch goes off, once older than its lifetime, and first
when the tab is over its soft memory bound. Limits are always on (see Limits above): over the
held bounds the oldest held answer goes first; past the in-flight bounds a fetch is refused; a
target fetched lately is not fetched again before the refetch interval.

`TabHandle::ahead()` lists a tab's targets and their states, for devtools.

## Connecting ahead

An embedder that sees where the user may go next can have a connection opened before the request
that needs it: `Runtime::connect_ahead(url)`, which asks the fetcher
(`Fetcher::connect_ahead`; a fetcher that does not implement it answers `Unsupported`). The
runtime does not decide that the user may go there: the embedder does, with its own policy, and
the desktop browser has one function for it (`BROWSER.md`, Connecting ahead). It is on by
default; `Runtime::with_connect_ahead(false)` and `set_connect_ahead` turn it off, which leaves
the connections already open to their expiry.

The native fetcher resolves the name, connects and makes the TLS handshake, and sends nothing
else: no request, no cookie, no capability, and not even what HTTP/2 says unasked, which is
held back until a request takes the connection. It offers no TLS session either, because a
session names the user to its server as a cookie does; what the server leaves is kept as usual.

The connection is an entry of the pool from the start. A request to the origin that comes while
it opens waits for it, and opens its own if that fails; one that comes later takes it. If none
comes, it closes after the pool's idle timeout. `NotConnected` says why none was opened: the
switch is off, the origin has a connection a request could take, it had one opened ahead within
the last minute (a failure is not tried again before that), a bound was reached, or the
connection failed.

## Devtools support

- **The transfer log.** Each tab and guest page context counts the bytes it received and the
  requests it made (`TransferStats`), and logs the latest 256 events
  (`TransferStats::log()`, `transport::MAX_TRANSFER_LOG`), oldest out first: requests,
  answers (their status, and whether they came on a kept connection), frames (their kind and
  wire size) and guest modules had (`TransferKind::Module`: where from, and the size).
  `Runtime::with_clock(clock)` stamps each event with the clock's time; without a clock,
  events carry none. Fetches ahead are not in it: `TabHandle::ahead()` lists them.
- **The console.** `TabContext::console` holds what a page's guest logged (see Console above).
- **Memory.** `TabInstance::memory` gives a tab's `MemoryUse`, and `Runtime::gpu_ledger` an
  origin's GPU ledger.
- **Modules.** `Runtime::module_store_dir` says where module bytes are kept on disk, if
  anywhere.
- **Grants.** `GrantTable::granted` and `GrantTable::prompts` list what an origin was granted
  and what waits for the user.
