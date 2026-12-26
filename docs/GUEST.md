# The guest contract

This document describes how a page's logic runs as a WebAssembly module (a **guest**) inside
the browser (the **host**): what the module exports and imports, how bytes cross between them,
the records they exchange, the requests a guest can make, and every way a guest ends. It is
precise enough to write a guest in any language that compiles to core WebAssembly, or a host
over another engine. The reference implementations are the codec in `rweb-view`
(`crates/rweb-view/src/guest.rs`), the host core in `rweb-host` (`crates/rweb-host/src/guest.rs`:
the lifecycle, the limits and the checks, with no engine; `server_page.rs` there: a page whose
guest side runs on its server), the client
runtime's use of it (`crates/rweb-runtime/src/guest.rs`), the native engine `rweb-guest`
(Wasmtime), the web host in the wasm shell (`apps/rweb-wasm-shell`, the browser's WebAssembly in
a worker; `docs/WEB.md`) and the guest side of the SDK (`rweb::guest`). Where this document and
the code disagree, that is a bug in one of them.

**Where things stand.** The contract, the host, the native engine and the SDK's guest side
exist and are tested end to end against a loopback server. Every interactive page runs as a
guest, unless it is declared to run on its server: a server whose app has another interactive page
that no module it was given serves does not start, and says which pages and the command that builds a module. A server given an app's
module at startup announces it in the frame stream of each page the module serves and serves its bytes
by hash (`docs/PROTOCOL.md`, the `GUEST_MODULE` and `GUEST_INPUT` frames); to a client that
says it lacks the module, it sends the module's bytes in the page's own stream, as its last
frame, after the page's input (`GUEST_BYTES_ZSTD`), so a first visit needs no request of its own
for them. The desktop browser takes the module from what it holds, from the stream, or fetches
it, verifies and compiles it while the rest of the stream arrives, and runs it; a page whose
guest cannot run is shown as the server's first frame, not interactive, or the error page,
with why (`docs/BROWSER.md`, guest pages). It holds verified module bytes in memory and keeps
them on disk for its next process, never compiled code. The wasm shell runs the same guests in
an ordinary browser, taking over the first frame the server wrote into the page's HTML when
there is one (`docs/WEB.md`); a page it cannot run stays the server's HTML. Document and scene
pages are never guests: they come as data.

A guest need not be written in Rust. `examples/zig-guest` is a page written in Zig with the
SDK in `sdk/zig`, from this document and `docs/VIEW.md` alone; the rweb server serves it and
both hosts run it unchanged. It makes the rows of its list by a template (`docs/VIEW.md`, section
20), which the SDK sends to a host of level 7 or more and writes out for any other. The app
declares the page without a body, to name its route and capabilities, so the server has no first
frame for it (section 5).

Words used below: a **record** is the view format's `tag, length, payload`; an **integer** is
the view format's unsigned LEB128 (at most five bytes, one accepted encoding;
`docs/VIEW.md`, section 2). A **string** is an integer length, then that many bytes of UTF-8.
Where a field is "the rest", it runs to the end of the payload.

**Who speaks the records.** The records of sections 2 to 4 do not depend on WebAssembly. A guest
speaks them across its exports and import (section 1). A server that keeps a page's logic to
itself speaks the same ones over HTTP: the input records of a call are the body of a request, its
output is what the answer carries (`docs/PROTOCOL.md`, section 11). Such a page has no module, and
sections 1, 6 (the engine's limits) and 10 do not apply to it; everything a host checks of an
output, and the lifecycle of section 5, do.

## 1. The module

A guest is a core WebAssembly module (no component model, no WASI) that uses only the
contract's WebAssembly features (below). It must:

- have exactly one linear memory, export it as `memory` (a 32-bit memory; addresses are
  `i32`, read as unsigned), and declare at most four tables;
- export the three functions below with exactly these signatures (other exports, a linker's
  stack pointer for one, are ignored);
- import nothing but `rweb.output`, with exactly its signature. Any other import (a function,
  a memory, a table, a global), from any module, refuses the module before any of its code
  runs. So does a missing or mistyped export.

| Export | Signature | Meaning |
|---|---|---|
| `rweb_alloc` | `(len: i32) -> i32` | The address of a buffer of at least `len` bytes in the guest's memory, owned by the guest, or 0 when it cannot give one. |
| `rweb_start` | `(ptr: i32, len: i32) -> i32` | The first call: the input records at `ptr..ptr+len` (a `start` record). |
| `rweb_input` | `(ptr: i32, len: i32) -> i32` | Every later call: the input records at `ptr..ptr+len`. |

| Import | Signature | Meaning |
|---|---|---|
| `rweb.output` | `(ptr: i32, len: i32) -> ()` | Hands the host the bytes at `ptr..ptr+len` as output of the call that is running. |

`rweb_start` and `rweb_input` return 0 when the guest handled its input. Any other value says
the guest gives up: it is stopped and never called again.

### WebAssembly features

A guest may use WebAssembly 1.0 (2017: the MVP with importable and exportable mutable globals)
and these features, all of them finished standards:

| Feature | Why it is in |
|---|---|
| sign extension (`i32.extend8_s` and the like) | Rust and AssemblyScript emit it by default for `wasm32`; every current major browser has it |
| saturating float-to-int conversion (`i32.trunc_sat_f32_s` and the like) | the same |
| bulk memory (`memory.copy`, `memory.fill`, `memory.init`, `data.drop`, `table.copy`, `table.init`, `elem.drop`) | the same |
| multiple values (functions and blocks with several results, blocks with parameters) | Rust emits it by default; every current major browser has it |
| reference types, with `funcref` only (`ref.func`, `ref.null func`, `ref.is_null`, `table.get`/`set`/`grow`/`size`/`fill`, several tables, `call_indirect` on any of them) | Rust emits it by default (for `call_indirect`'s table index); every current major browser has it. `externref` is not in: the only import passes integers, so no host reference can reach a guest |

Everything else is out, and a module that uses any of it is refused as invalid before any of
its code runs: fixed-width and relaxed SIMD (no default compiler emits them, and relaxed SIMD's
results differ by machine), threads (atomics, shared memory), multiple memories, 64-bit
memory, custom page sizes, tail calls, extended constant expressions, exception handling (old
and new), typed function references, garbage collection, wide arithmetic and stack switching.
Some of them every current major browser has; they come in when a compiler's default output
needs them. A host checks the set itself, whatever its engine accepts. **The set only grows
with a new contract level.** (The web host cannot: a browser's WebAssembly API compiles
whatever the browser supports and has no way to refuse a feature, so in an ordinary browser a
module outside the set may run. Section 6 says what each host enforces.)

### Calls and buffers

- The host calls `rweb_alloc(len)` for each call's input, copies the input into the buffer and
  then calls `rweb_start` or `rweb_input` with its address and length. The buffer stays the
  guest's: the host never writes into it again, and the guest may reuse it once the call
  returns. A guest may return the same buffer every time.
- A returned address with `ptr + len` past the end of memory, or 0, stops the guest.
- During a call, the guest may call `rweb.output` any number of times. The host copies the
  bytes before `output` returns, so the guest may reuse them at once. The bytes of all `output`
  calls during one export call, concatenated in order, are that call's **output**; the host
  reads them when the export returns. A range past the end of memory, or output past the limit
  (section 6), traps the guest.
- `rweb.output` outside a call of `rweb_start` or `rweb_input` (from `rweb_alloc`, say) traps.
- `rweb_start` is called exactly once, first. `rweb_input` follows, any number of times. The
  host never makes two calls at once, never calls the guest from inside `output`, and never
  calls a guest that stopped.

## 2. Input records

The input of a call is one or more records. A host may deliver several in one call (the events
and answers that queued while the guest was busy), in the order they happened; a text input's
newest value, and the rows a long list needs, take the place of those that waited (`docs/VIEW.md`,
section 14, "What waits to be sent"), and a timer's time that waits already is not said twice
(section 4, timers). It may put each event in an `events` record of its own, or
several in one: they mean the same. An `events` record that does not decode, or holds a submit
past the format's bound, is not what a host sends: the guest gives up rather than let what the
user did seem taken.

| Tag | Record | Payload |
|---|---|---|
| 2 | `start` | the page (below); always alone, in the call of `rweb_start` |
| 4 | `events` | view format event records: clicks, text inputs' values, changes of other controls, submits and the rows long lists need (`docs/VIEW.md`, section 2, events, and sections 14 and 16); and the times of the page's timers (section 4) |
| 6 | `response` | `request` (an integer), `outcome` (an integer), then the body (the rest) |
| 8 | `resync` | empty: the host refused the last batch; this call's output must hold a snapshot |

An unknown record with an odd tag is ignored; one with an even tag may be refused by the guest
(it gives up).

**An event may be late.** It is about the view the user had in front of them, which the page may
have changed since. One the page's view as it is does not take runs nothing, changes nothing and is
no error, and the events after it still count. That is one whose node is gone, is not clickable any
more, is disabled now, or is a button drawn `pending`; a `value` or `change` of an input that is
read-only, or that cannot hold what it says (text over its `max_length`, a line break in a
single-line input, an option it does not have or that is disabled); a `change` of a disclosure with
no `report`, which the page did not ask to hear of; a `submit` of a form with no submitting button
that is neither disabled nor pending; and a `viewport` of a node that is no `list`, or for a range
the list cannot have: rows past its `total_rows`, more of them than a list holds at once
(`max_list_rows`), or a first one after the last. So is a `timer` of a timer the page stopped, or
never started. A page may draw between two events of one call or
after the last: either way the output holds one batch. A `response` to a number the page did not
ask, or that was answered already, is dropped.

### The start record

The payload is `contract` (an integer: the contract level the host speaks, 1 for this
document), then **field records**, each a record of the usual form (`tag, length, payload`).
Every field tag is odd; each field appears at most once, in increasing tag order (one accepted
encoding, as everywhere in the format). A guest skips a field it does not know, so a later
contract level can add fields; it gives up if a field it needs is missing. A field record with
an even tag, a repeated field or one out of order is malformed: the guest gives up. A host of
this level sends every field below.

| Tag | Field | Payload | Meaning |
|---|---|---|---|
| 1 | `level` | an integer | The view vocabulary level the reader understands (`docs/VIEW.md`, section 12), for as long as the page runs. A guest sends nothing of a later level that has no fallback: rows as uses of templates (section 20 there) only to a level of 7 or more. |
| 3 | `origin` | UTF-8 | The page's origin (`https://example.com`). |
| 5 | `route` | UTF-8 | The page's route pattern (`/orders/{id}/actions`). |
| 7 | `path` | UTF-8 | The path that matched it (`/orders/7/actions`). |
| 9 | `params` | pairs of strings, to the end | The route parameters, by name, in route order. |
| 11 | `grants` | integers, to the end | The capabilities the page was granted, by their bit numbers (`docs/PROTOCOL.md`; 0 `OriginHttp`, 1 `OriginKvStore`, 2 `Navigator`, 3 `ClipboardRead`, 4 `ClipboardWrite`, 5 `FilePickerRead`, 6 `CrossOriginHttp`). |
| 13 | `input` | bytes | The page's input bytes, as the page's own server produced them. The host does not read them. |

The field tags are contract constants, like the record tags (`rweb_view::guest::start`).

A capability the page asked for but the browser refused at the start is not in `grants`. An
elevated capability (3 to 6) that the user has not decided on yet is in `grants`: its use waits
for the user's answer, and is answered `refused` if the user says no.

## 3. Output records

| Tag | Record | Payload |
|---|---|---|
| 1 | `log` | `kind` (an integer: 0 a line of output, 1 a line of error output, 2 a panic's message), then the line, UTF-8 (the rest) |
| 2 | `snapshot` | a view batch to apply to an empty tree (the rest) |
| 4 | `patch` | a view batch to apply to the tree the earlier batches left (the rest) |
| 6 | `request` | `number` (an integer, not 0), `command` (an integer tag), then the command's payload (the rest) |

The output of one call holds:

- **at most one batch** (a `snapshot` or a `patch`). The batch's bytes are exactly what a
  reader applies (`docs/VIEW.md`); for a page written with rweb, the same bytes its native build
  produces for the same render (section 8);
- a snapshot in the output of `rweb_start`, and in the output of a call that delivered
  `resync`;
- any number of requests, up to the limit (section 6), in the order the guest made them.

An unknown record with an odd tag is skipped (and not kept); one with an even tag is malformed
output. Anything malformed stops the guest, before any of the output takes effect.

**Log lines** are diagnostics, not part of what the page does: a reader of the view skips them
(their tag is odd). The host shows them in the page's console (`docs/BROWSER.md`, devtools):
at most 64 lines of one call, each cut at 4096 bytes (a line that was cut ends in `…`; the
lines past 64 are counted, not kept), bytes that are not UTF-8 replaced. The host reads them
up to the first malformed record, and also from the output of a call that failed: a guest that
writes its panic's message (kind 2) and then traps has the message shown, as `panicked: …`.

**Request numbers** are chosen by the guest: each is greater than every number it used before
(they need not be consecutive). The answer to a request is a `response` record carrying its
number, in a later call. Every request is answered exactly once, unless the guest stops first.

## 4. Commands

A request's command is one of the vocabulary's commands (`docs/VIEW.md`, section 12: the
commands table gives each one's tag, payload, the capability it needs and its answer). They
are:

| Command | Needs | Answer body on `ok` |
|---|---|---|
| `call` | nothing | the function's response bytes (for rweb apps, postcard) |
| `origin_get` | `OriginHttp` | the body, UTF-8, of a `200` |
| `cross_origin_get` | `CrossOriginHttp` (and the user's yes for that origin) | the body, UTF-8, of a `200`; no cookies go or come |
| `store_get` | `OriginKvStore` | 0 (absent), or 1 then the value |
| `store_set`, `store_remove` | `OriginKvStore` | empty |
| `navigate` | `Navigator` | empty (the navigation is queued for the browser) |
| `clipboard_read` | `ClipboardRead` (and the user's yes) | the text |
| `clipboard_write` | `ClipboardWrite` (and the user's yes) | empty |
| `pick_file` | `FilePickerRead` (and the user's yes) | 0 (cancelled), or 1, the file's name (a string), then its text |
| `start_timer`, `stop_timer` | nothing | empty; for `start_timer`, once the timer is done |

All command tags are odd: a host that does not know a command answers it `unsupported` rather
than refusing the output. A request for a command the host knows, needing a capability that is
not in the start record's `grants`, stops the guest: a guest knows what it was granted.

**Outcomes** (`docs/VIEW.md`, the `outcome` values) say how a request ended: `ok` (the body is
the answer), `error` (a message: the network failed, a target was malformed, a body was not
UTF-8 or too large, the store is full), `refused` (a message: the user said no, revoked it, or
dismissed the prompt; or the browser denies the capability), `unsupported` (empty), `stale` (a
`call` whose schema the server no longer has: the server's current schema, 8 bytes
little-endian, or empty) and `status` (the server answered an error status: the status as an
integer, then its message). An unknown outcome is to be treated as `error`.

A `call` is a server function call (`docs/PROTOCOL.md`): a `POST` of the argument bytes to
the function's path on the page's origin, with the schema hash. The server answers a hash
that is not a current one with a `409` and a short plain-text body, which the host gives
the guest as `stale`; the guest decides what to do with the outcome. The rweb server derives
each function's hash from its name and the guest module that runs the page (`docs/PROTOCOL.md`,
section 8), so a new module makes every page of the one it replaces stale on its next call, and no
page of another. The desktop browser and the wasm shell also load the page again, once per
module, and after that say the page is out of date (`rweb_host::guest::stale_step`,
`docs/BROWSER.md`).

### Timers

A guest runs only while the host calls it. One that has something to do later asks to be called
again: `start_timer` names a time in milliseconds, and whether the guest is to be called once
that long from now or every time as many pass. Each time is a `timer` event, among the others in an
`events` record. It is about no node: where they have the node's id, it has the number of the
request that started the timer, which is the timer's name. The request is answered when the timer
is done: `ok` right after the one event of a timer that runs once, or when `stop_timer` stops it.
`stop_timer` is answered `ok` too, also when the timer was done already; no event of the timer
comes after it, not even one that waited.

- **At most 16 timers of a page run at once.** One more is answered `error`, at once, and the
  others run on. They are no part of the requests waiting for an answer (section 6).
- **The shortest time is 100 milliseconds**; a shorter one counts as that.
- **A page that is behind is called once.** While a timer's event waits (the guest is busy, or its
  server slow), its next time adds none. A timer that repeats is due a period after it was due, not
  after the guest was called, so it does not drift; what it missed is not made up for.
- **A page that is not shown is not called.** Time goes on, but nothing is due while the page's tab
  is behind another. When it is shown again, each timer whose time came meanwhile comes, once, and
  one that repeats goes on from there. A page that has to know how long it was away asks its
  server. The desktop browser shows the pages of the tabs on screen; an ordinary browser says itself
  whether the document is visible.
- **They end with the page**: a guest that stops has none.

The host's clock counts them (`GuestHost::now`), and a host without one answers `error`. They need
no capability: all a guest learns from one is that a time it chose passed, a tenth of a second at
the least (`docs/SECURITY.md`).

A page driven by its server has them too, the same way: its browser counts, and says when the time
came in an ordinary events request (`docs/SERVER_DRIVEN.md`). A server that forgets a page its
browser is quiet about forgets one that is out of sight, whatever its timers.

## 5. Lifecycle

A host keeps one state per guest page and moves it in one place:

```text
verified ── compile ──▶ compiling ── compiled ──▶ compiled ── instantiated ──▶ starting
starting ── returned ──▶ idle ── call ──▶ handling ── returned ──▶ idle
any but stopped ── stop(reason) ──▶ stopped(reason)
```

- **verified**: the module's bytes were checked against the BLAKE3 hash they were announced
  with, and against the size limit, before any engine saw them (bytes a host kept on disk are
  checked again, the same way, when they are read back, and bytes that came in the page's
  stream pass the same checks as fetched ones);
- **compiling**, **compiled**: the engine compiles the module and checks its imports and
  exports, then makes an instance (its memory, nothing called);
- **starting**: the `rweb_start` call runs;
- **idle**: waiting for input (events, answers, a resync); **handling**: a `rweb_input` call
  runs;
- **stopped**: for good. A stopped guest is never called again, its queued input and waiting
  requests are dropped, and the answer to a request made before the stop goes nowhere. Work
  begun before a stop (a call, a request) carries the generation it began in, and what it
  brings back after the stop is dropped.

Every way a guest ends:

| Reason | When |
|---|---|
| hash mismatch, too large | the bytes are not the announced module, or larger than the limit |
| invalid | the bytes are not a valid module, use a WebAssembly feature outside the contract's set (section 1), or declare more than four tables |
| refused import | an import other than `rweb.output`, or `rweb.output` with another signature |
| missing export, wrong export | `memory`, `rweb_alloc`, `rweb_start` or `rweb_input` is missing or has another kind or signature |
| budget | a call ran longer than the time per call |
| memory | the guest's memory (at instantiation or growing) went past the limit, or its tables' elements together went past theirs (a `memory.grow` or `table.grow` past a limit traps) |
| trap | the guest trapped (`unreachable`, an access out of bounds, a stack overflow, a bad buffer from `rweb_alloc`, `output` out of bounds) |
| output too large | the output of one call went past its limit |
| malformed output | the output breaks section 3 (records, two batches, no snapshot when one was due, a request number that does not increase, a command payload of the wrong shape) |
| too many requests | the output of one call held more requests than the limit |
| too many in flight | more requests would be waiting for their answer than the limit |
| too much waits | the answers the host gave at once (from the store, say), which wait for the next call, take more bytes than the limit |
| ungranted | a request needs a capability the page was not granted |
| refused snapshot | the reader refused a snapshot (a patch it refuses asks for a snapshot instead) |
| guest failed | `rweb_start` or `rweb_input` returned a value other than 0 |
| engine | the engine failed for a reason of its own |
| server ended, server refused, server gone, server silent | a page driven by its server only: the server ended it, refused the user, no longer has it, or stopped answering (`docs/PROTOCOL.md`, section 11) |
| abandoned | what drove the guest was dropped in the middle of a step |
| ended | the page was closed |

**The view.** Every batch goes to the page's reader (`docs/RUNTIME.md`, interactive pages as
the view format). A patch the reader refuses leaves the last good frame shown, with a banner,
and the host queues `resync`: the guest's next output must be a whole snapshot. A snapshot the
reader refuses stops the guest (asking again could loop). When a guest stops, its last good
frame stays, with the reason as a banner (none when the page was simply closed).

**The server's first frame.** A host may draw a frame before the guest starts: the page's
first frame as the server rendered it (`docs/PROTOCOL.md`, section 4.8), shown before the
module is fetched or compiled. The guest needs to do nothing about it. When its `rweb_start`
returns, the host compares the tree of its snapshot with the frame's, byte for byte as the
view format encodes them: the same, and nothing is redrawn, and the clicks made on the frame
(at most the queued-event limit, section 6) are the guest's first event records, in order, each
once; not the same, and the guest's snapshot replaces the frame and those clicks are dropped.
Neither is an error. A guest that cannot start leaves the frame as it is, marked not
interactive: the clicks made on it are dropped, and later ones do nothing.

The controls of that frame work before the guest runs, and what the user did with them is kept
either way, wherever the guest's snapshot has the same control at the same node: the snapshot's
values do not overwrite it, and the guest hears of it once, before anything else
(`docs/VIEW.md`, section 14, before the page runs). A guest that shows a control's value must
take the events that carry it and write with their edit count (the `edits` property); one
written with the SDK does (section 8).

A page the server cannot render has no first frame: one whose render failed, and one with no
Rust body to render (a guest written in another language, declared with `#[page]` and an empty
body). The host shows the guest's first snapshot when its start call returns; until then the
desktop browser shows the page as loading and the wasm shell shows the server's HTML.

What makes a guest's first snapshot differ from the server's frame: a task the page spawns
that changes state synchronously on the first turn (the start call then folds a second render
into its snapshot), a `notify` during the render, code that renders differently in the server
build than in the client build, and a render that depends on something other than the route
values and the props (the time, a random number, a capability's answer). An SDK page renders
the same bytes from the same arguments otherwise, since both sides use `NativeView`.

## 6. Limits

Every limit is always on. The host's defaults (`GuestLimits::DEFAULT` in `rweb-host`, used
by the rweb browser and the wasm shell alike):

| Limit | Default | Enforced by (the rweb browser: Wasmtime) | In an ordinary browser (the wasm shell) |
|---|---|---|---|
| module size | 16 MiB | the host, before compiling | the same, on the boot data's size before fetching and on the bytes before compiling |
| the module's hash | BLAKE3 | the host, before compiling | not checked again: the module comes from its content address on the page's origin (`docs/SECURITY.md`) |
| WebAssembly features | section 1 | the engine's configuration | **not enforced**: the browser compiles what it supports |
| imports and exports | section 1 | the engine, when compiling | the host, from the module's bytes (the browser's API has no signatures), before instantiating |
| time per call | 1 second | the engine (Wasmtime: epoch interruption) | a timer per call; when it fires first the guest's worker is ended. A busy or throttled page may fire it late, never early |
| linear memory (one memory) | 64 MiB | the engine (Wasmtime: a resource limiter) | the declared initial size before instantiating, then the size after each call: a guest can grow past the limit **during** a call, as far as the browser lets it, and is stopped when the call ends |
| tables | at most 4, with at most 100,000 elements between them (fixed by the contract) | the engine: the count when compiling, the elements when instantiating and growing | the count and the initial elements, from the bytes; **`table.grow` is not bounded** |
| output of one call | 16 MiB + 64 KiB (a whole batch and its requests) | the engine while the guest calls `output`, and the host again | the same (the worker while the guest calls `output`) |
| requests in the output of one call | 64 | the host | the same |
| requests waiting for their answer | 64 | the host | the same |
| answers given at once that wait for the next call | as many bytes as the linear memory | the host | the same |
| timers that run (section 4) | 16, none shorter than 100 milliseconds | the host (`rweb_view::guest::timer`) | the same; a page out of sight gets none |
| queued event records | 64 (while the guest is busy, more clicks, changes and submits do nothing; an input's newest value, and the rows a list needs, take the place of the last ones waiting) | the host | the same; clicks made before the guest starts wait in a queue of the same size |
| log lines of one call | 64, each cut at 4096 bytes | the host (`rweb_view::guest::log`) | the same (to the developer console) |
| modules compiling at once | 1 per engine (one engine per browser process); the others wait their turn, first come first served | the engine | one per page |
| self-description (section 10) | 64 KiB, at most 256 routes | the server, when it loads the module | the same |
| one call's input | twice the server function response bound plus 1 MiB | the engine, before `rweb_alloc` | the same |

The view format's limits (`docs/VIEW.md`, section 4) apply to every batch, and the client
runtime's bounds to every request (a body is bounded as the runtime bounds every response,
`docs/RUNTIME.md`).

The time a call takes is the engine's to measure; the time of day, the user's quiet time and a
page's timers are counted by the clock its embedder gives the host, and by no other.

## 7. Conformance vectors

`crates/rweb-view/vectors/06-guest.json` lists each command as a request record inside an
output, each kind of response record and each input record a host sends (a start record with
every field, and one with only a route), with their bytes, one whole output, a `log` record
of each kind, and a self-description payload (section 10), without and with its `build`
field. A guest's encoder must produce each `bytes` from its fields; a host must
decode each to its fields. The Zig SDK checks itself against them and against the view
format's vectors (`sdk/zig/tests/vectors.zig`), reading the files where they are.

## 8. Guests written with rweb

An rweb app's guest is its client build (no `ssr` feature) compiled to
`wasm32-unknown-unknown`, with one declaration of the pages it exposes:

```rust
rweb::guest_pages!(my_app::orders::order_actions, my_app::orders::delivery_form);
```

The declaration also writes the module's self-description (section 10), listing the routes
of the pages it names and the identity of the app build they belong to, and makes a panic hand
its message to the host as a `log` record of kind 2 before the guest aborts.

**The build identity.** `#[page]` computes, when the crate it is used in is compiled, a BLAKE3
hash of that crate's source: its `Cargo.toml` and every file under its `src/` folder whose name
does not start with `.`, each by its path relative to the crate's folder (`/` between folders)
and its bytes (`\r\n` read as `\n` in a UTF-8 file), in the order of their paths
(`rweb::meta::BuildIdentity`). It records the value with each page, in the server build
(`PageMeta::build`) and in the client build (`GuestPageDef::build`). Both builds of the app
crate compile the same files, so both get the same value, whatever their features, target,
profile or folder; a change to any of those files compiles the crate again (the expansion makes
the compiler track each of them) and so changes it. The declaration writes it as the
self-description's `build` field (the pages it names must all carry the same identity, or the
module does not compile), and the build tool prints it beside the hash. The rweb server does not
start with a module that carries none, or another than the interactive pages it serves
(`docs/SERVER.md`, section 2). It does not cover the crate's dependencies, files outside `src/`
(a file `include!`d from elsewhere, a build script and what it generates), or the compiler and
its options; and a file added under `src/` that no source file names does not compile the crate
again, so a build made before it was added keeps its older identity until the crate is compiled
again: touch any of its source files and build both again, or give the app crate a build script
that prints `cargo:rerun-if-changed=src`, with which every file added or removed under `src/`
compiles it again (`docs/SERVER.md`, section 2).

`#[page]` already wrote, for each interactive page (one returning `Div` whose only contexts are
the window and the app), the adapter the declaration lists; page and server function code is
unchanged. The declaration sits in a small crate of its own that depends on the app without
`ssr` (`examples/orders-guest`): the app's library is the same in every build, and this crate
is what the guest build compiles (natively, in a workspace build where the app has `ssr`, it
is empty). An app can have several such crates, each naming some of its pages; each is a module
of its own (`docs/SERVER.md`, section 5, "Several guest modules"), as `examples/orders-guest` and
`examples/orders-fulfillment-guest` are for one app. `cargo run -p rweb-guest-build --
<crate>` builds it with the `guest` profile (size-optimized, LTO, `panic = "abort"`) and prints
its hash, its build identity and its size.

A module holds what its pages reach, and what every page needs: the SDK's runtime, the view's
producer and its tree with the rules of `docs/VIEW.md`, and an allocator. What sends the rows of
lists as uses of templates comes with `rweb::ui::list`. No module holds what puts its faults into
words (`rweb::guest::GuestFault`): a guest gives up with a number, and the words are made where a
fault is shown. A page that takes props or calls a server function does bring the words of the
errors of what decodes them. `tools/rweb-guest-build/tests/size.rs` holds each module of the
workspace to a bound of its own.

The SDK's guest needs the start record's `route` and `params` fields and gives up without
them; a missing `origin`, `grants` or `input` reads as empty.

The SDK's guest side runs each page's render through `rweb::view::NativeView`, so its batches
are the bytes the server's first frame gives (at the start record's `level`; a record that names none
gets what a reader of any level takes), and turns server function calls and capability uses
into requests. A small single-threaded executor runs the page's tasks; each call renders at
most once per notify, and a second render in one call is folded into a snapshot, so a call
never gives two batches. Capability values gained asynchronous methods for this
(`OriginHttp::get`, `OriginKvStore::get`/`set`/`remove`, `Navigator::go`,
`ClipboardRead::read`, `ClipboardWrite::write`, `FilePickerRead::pick`,
`CrossOriginHttp::get`).

A `value`, `change` or `submit` event that a handler of the page is for reaches the view's producer
before that handler (`Producer::saw`), so the render that follows writes only where the page
differs from what the user sees, and every write carries the count the page had heard of
(`docs/VIEW.md`, sections 8 and 14). One without a handler changes nothing: what the user did with
that control stays as they left it, whatever the page draws. Page code never sees a count.

What follows is the SDK's convention, not part of the contract: the start record's `input` is
a postcard `PageInput { props: Vec<u8>, schemas: Vec<(String, u64)> }`, the page's props and,
by name, the schema hash of every server function of the app (`docs/PROTOCOL.md`, section 8).
The rweb server sends it to every guest it serves, whatever its language. In postcard every
length and the `u64` are unsigned LEB128 varints (the `u64` up to ten bytes): the props' length
and bytes, the number of functions, then each one's name (length, UTF-8) and hash. A page with
no loader in an app with no server functions gets the two bytes `00 00`.

## 9. A guest without the SDK

The whole contract fits in a few lines of WebAssembly text. This guest shows `off`, and `on`
after a click, toggling. Its batches are written out by hand; the output buffers sit in its
data segment.

<!-- guest-example: generated from crates/rweb-guest/tests/guests/toggle.wat -->

```wat
;; A guest written without the SDK: shows "off", and "on" after a click, toggling.
(module
  (import "rweb" "output" (func $output (param i32 i32)))
  (memory (export "memory") 1)

  ;; Output records, written out by hand (docs/VIEW.md, docs/GUEST.md):
  ;;   0: snapshot (tag 2, 24 bytes): create 1 box, root 1, create 2 text, text 2 "off",
  ;;      insert 1 0 2
  ;;  32: the same snapshot saying "on" (23 bytes)
  ;;  64: patch (tag 4): text 2 "off"
  ;;  80: patch (tag 4): text 2 "on"
  (data (i32.const 0) "\02\18\02\03\01\01\00\0e\01\01\02\03\02\02\00\08\04\02off\0a\03\01\00\02")
  (data (i32.const 32) "\02\17\02\03\01\01\00\0e\01\01\02\03\02\02\00\08\03\02on\0a\03\01\00\02")
  (data (i32.const 64) "\04\06\08\04\02off")
  (data (i32.const 80) "\04\05\08\03\02on")

  (global $on (mut i32) (i32.const 0))

  ;; Every call's input goes at 1024.
  (func (export "rweb_alloc") (param $len i32) (result i32)
    (if (result i32) (i32.le_u (local.get $len) (i32.const 60000))
      (then (i32.const 1024))
      (else (i32.const 0))))

  (func $snapshot
    (if (global.get $on)
      (then (call $output (i32.const 32) (i32.const 25)))
      (else (call $output (i32.const 0) (i32.const 26)))))

  (func (export "rweb_start") (param $ptr i32) (param $len i32) (result i32)
    (call $snapshot)
    (i32.const 0))

  ;; Walks the input records; each click in an `events` record (tag 4) toggles, and a
  ;; `resync` (tag 8) asks for a snapshot. Tags and lengths are read as single bytes: this
  ;; guest gives up (returns 1) on a record of 128 bytes or more.
  (func (export "rweb_input") (param $ptr i32) (param $len i32) (result i32)
    (local $end i32) (local $p i32) (local $tag i32) (local $size i32)
    (local $q i32) (local $clicked i32) (local $resync i32)
    (local.set $end (i32.add (local.get $ptr) (local.get $len)))
    (local.set $p (local.get $ptr))
    (block $done
      (loop $records
        (br_if $done (i32.ge_u (local.get $p) (local.get $end)))
        (local.set $tag (i32.load8_u (local.get $p)))
        (local.set $size (i32.load8_u offset=1 (local.get $p)))
        (if (i32.ge_u (i32.or (local.get $tag) (local.get $size)) (i32.const 128))
          (then (return (i32.const 1))))
        (local.set $p (i32.add (local.get $p) (i32.const 2)))
        (if (i32.eq (local.get $tag) (i32.const 8))
          (then (local.set $resync (i32.const 1))))
        (if (i32.eq (local.get $tag) (i32.const 4))
          (then
            (local.set $q (local.get $p))
            (block $events_done
              (loop $events
                (br_if $events_done
                  (i32.ge_u (local.get $q) (i32.add (local.get $p) (local.get $size))))
                (if (i32.eq (i32.load8_u (local.get $q)) (i32.const 1))
                  (then
                    (global.set $on (i32.xor (global.get $on) (i32.const 1)))
                    (local.set $clicked (i32.const 1))))
                (local.set $q
                  (i32.add (local.get $q)
                    (i32.add (i32.const 2) (i32.load8_u offset=1 (local.get $q)))))
                (br $events)))))
        (local.set $p (i32.add (local.get $p) (local.get $size)))
        (br $records)))
    (if (local.get $resync)
      (then (call $snapshot))
      (else
        (if (local.get $clicked)
          (then
            (if (global.get $on)
              (then (call $output (i32.const 80) (i32.const 7)))
              (else (call $output (i32.const 64) (i32.const 8))))))))
    (i32.const 0))
)
```

<!-- /guest-example -->

A guest that an rweb server is to serve also carries its self-description (section 10). In
WebAssembly text that is one annotation, for instance
`(@custom "rweb.guest" "\01\01\01\02\03\08/counter")` (contract 1, vocabulary level 2, the
route `/counter`). A module that belongs to an app build with an identity ends the payload with
the `build` field: tag 5, the identity's length, its bytes (`\05\20` and 32 bytes for an
identity of 32 bytes). A toolchain that cannot write a custom section (Zig's, for one) appends
it to the linked module: a custom section may come after the last section. The Zig SDK's build
does that (`sdk/zig/tools/describe.zig`).

## 10. Self-description

A module says what it is in a custom section named `rweb.guest` (at most one), so a server
needs no second list beside it. Its payload has the form of a start record: the contract level
(an integer), then field records, every tag odd so that a reader skips a field it does not
know:

| Tag | Field | Payload |
|---|---|---|
| 1 | `level` | the view vocabulary level the module needs (an integer); once, first |
| 3 | `route` | a route pattern the module serves (UTF-8, not empty); once per page, after `level` |
| 5 | `build` | the identity of the app build this module belongs to; a server may require it (opaque bytes, 1 to 64); optional, once, after the routes |

The `level` is not the highest the module knows. It is the highest of what it sends without a look at
the `level` in its start record (section 5): what it sends only to a host that says it reads it, it
does not need. The Rust SDK writes `vocab::NEEDED_LEVEL` (`docs/VIEW.md`, section 12). That is 6, where
the vocabulary is at 7, so its modules run in a host of level 6 too, which gets the rows of lists node
by node. The server announces the level that the module says.

At most 64 KiB and 256 routes; a field repeated or out of order, a `build` that is empty or
longer than 64 bytes, an unknown field with an even tag, or bytes after the last record refuse
it (`rweb_view::guest::section`). The `build` bytes mean nothing to the contract: a server
compares them with what its own build says (the rweb server: section 8's build identity, 32
bytes) and a module from a toolchain that has no such identity leaves the field out; its page
is then registered without one (`docs/SERVER.md`, section 2). A server reading a
module at startup (`docs/PROTOCOL.md`) refuses one without the section, one whose contract
level is not its own or that names no level, and one that lists no route, a route twice, a
route the app does not have, or a document page; and the rweb server does not start with a
module whose `build` is missing or differs from the identity of the pages it serves, when they
have one (section 8). It announces the module for exactly the routes listed. The section is read by walking the module's section headers; nothing else of
the module is parsed, and the server links no WebAssembly engine.
