# The guest contract

This document describes how a page's logic runs as a WebAssembly module (a **guest**) inside
the browser (the **host**): what the module exports and imports, how bytes cross between them,
the records they exchange, the requests a guest can make, and every way a guest ends. It is
precise enough to write a guest in any language that compiles to core WebAssembly, or a host
over another engine. The reference implementations are the codec in `rweb-view`
(`crates/rweb-view/src/guest.rs`), the host in `rweb-runtime` (`crates/rweb-runtime/src/guest.rs`),
the native engine `rweb-guest` (Wasmtime) and the guest side of the SDK (`rweb::guest`). Where
this document and the code disagree, that is a bug in one of them.

**Where things stand.** The contract, the host, the native engine and the SDK's guest side
exist and are tested end to end against a loopback server. No server sends a guest page yet,
and the desktop browser does not load one yet: today a guest page is opened by code that
already holds the module's bytes (the tests, and the build tool's output).

Words used below: a **record** is the view format's `tag, length, payload`; an **integer** is
the view format's unsigned LEB128 (at most five bytes, one accepted encoding;
`docs/VIEW.md`, section 2). A **string** is an integer length, then that many bytes of UTF-8.
Where a field is "the rest", it runs to the end of the payload.

## 1. The module

A guest is a core WebAssembly module (the MVP binary format with the features the engine
enables by default; no component model, no WASI). It must:

- export its linear memory as `memory` (a 32-bit memory; addresses are `i32`, read as
  unsigned);
- export the three functions below with exactly these signatures;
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
and answers that queued while the guest was busy), in the order they happened.

| Tag | Record | Payload |
|---|---|---|
| 2 | `start` | the page (below); always alone, in the call of `rweb_start` |
| 4 | `events` | view format event records (`docs/VIEW.md`, section 2, events) |
| 6 | `response` | `request` (an integer), `outcome` (an integer), then the body (the rest) |
| 8 | `resync` | empty: the host refused the last batch; this call's output must hold a snapshot |

An unknown record with an odd tag is ignored; one with an even tag may be refused by the guest
(it gives up).

### The start record

In order:

| Field | Form | Meaning |
|---|---|---|
| `contract` | integer | The contract level the host speaks: 1 for this document. |
| `level` | integer | The view vocabulary level the reader understands (`docs/VIEW.md`, section 12). |
| `origin` | string | The page's origin (`https://example.com`). |
| `route` | string | The page's route pattern (`/orders/{id}/actions`). |
| `path` | string | The path that matched it (`/orders/7/actions`). |
| `params` | integer count, then that many pairs of strings | The route parameters, by name, in route order. |
| `grants` | integer count, then that many integers | The capabilities the page was granted, by their bit numbers (`docs/PROTOCOL.md`; 0 `OriginHttp`, 1 `OriginKvStore`, 2 `Navigator`, 3 `ClipboardRead`, 4 `ClipboardWrite`, 5 `FilePickerRead`, 6 `CrossOriginHttp`). |
| `input` | the rest | The page's input bytes, as the page's own server produced them. The host does not read them. |

A capability the page asked for but the browser refused at the start is not in `grants`. An
elevated capability (3 to 6) that the user has not decided on yet is in `grants`: its use waits
for the user's answer, and is answered `refused` if the user says no.

## 3. Output records

| Tag | Record | Payload |
|---|---|---|
| 2 | `snapshot` | a view batch to apply to an empty tree (the rest) |
| 4 | `patch` | a view batch to apply to the tree the earlier batches left (the rest) |
| 6 | `request` | `number` (an integer, not 0), `command` (an integer tag), then the command's payload (the rest) |

The output of one call holds:

- **at most one batch** (a `snapshot` or a `patch`). The batch's bytes are exactly what a
  reader applies (`docs/VIEW.md`): the same bytes a page compiled natively or interpreted would
  produce for the same render;
- a snapshot in the output of `rweb_start`, and in the output of a call that delivered
  `resync`;
- any number of requests, up to the limit (section 6), in the order the guest made them.

An unknown record with an odd tag is skipped (and not kept); one with an even tag is malformed
output. Anything malformed stops the guest, before any of the output takes effect.

**Request numbers** are chosen by the guest: each is greater than every number it used before
(they need not be consecutive). The answer to a request is a `response` record carrying its
number, in a later call. Every request is answered exactly once, unless the guest stops first.

## 4. Commands

A request's command is one of the vocabulary's commands (`docs/VIEW.md`, section 12: the
commands table gives each one's tag, payload, the capability it needs and its answer). They
start with exactly what an interpreted page can do today:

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

A `call` is the same request an interpreted page's server function call makes
(`docs/PROTOCOL.md`): a `POST` of the argument bytes to the function's path on the page's
origin, with the schema hash. On `stale`, a host does not upgrade a guest's code (an
interpreted page's skew upgrade does not apply); the guest decides what to do, usually to tell
the user to reload.

## 5. Lifecycle

A host keeps one state per guest page and moves it in one place:

```text
verified ── compile ──▶ compiling ── compiled ──▶ compiled ── instantiated ──▶ starting
starting ── returned ──▶ idle ── call ──▶ handling ── returned ──▶ idle
any but stopped ── stop(reason) ──▶ stopped(reason)
```

- **verified**: the module's bytes were checked against the BLAKE3 hash they were announced
  with, and against the size limit, before any engine saw them;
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
| invalid | the bytes are not a valid module |
| refused import | an import other than `rweb.output`, or `rweb.output` with another signature |
| missing export, wrong export | `memory`, `rweb_alloc`, `rweb_start` or `rweb_input` is missing or has another kind or signature |
| budget | a call ran longer than the time per call |
| memory | the guest grew its memory past the limit (a `memory.grow` past it traps) |
| trap | the guest trapped (`unreachable`, an access out of bounds, a stack overflow, a bad buffer from `rweb_alloc`, `output` out of bounds) |
| output too large | the output of one call went past its limit |
| malformed output | the output breaks section 3 (records, two batches, no snapshot when one was due, a request number that does not increase, a command payload of the wrong shape) |
| too many requests | the output of one call held more requests than the limit |
| too many in flight | more requests would be waiting for their answer than the limit |
| ungranted | a request needs a capability the page was not granted |
| refused snapshot | the reader refused a snapshot (a patch it refuses asks for a snapshot instead) |
| guest failed | `rweb_start` or `rweb_input` returned a value other than 0 |
| engine | the engine failed for a reason of its own |
| abandoned | what drove the guest was dropped in the middle of a step |
| ended | the page was closed |

**The view.** Every batch goes to the page's reader (`docs/RUNTIME.md`, interactive pages as
the view format). A patch the reader refuses leaves the last good frame shown, with a banner,
and the host queues `resync`: the guest's next output must be a whole snapshot. A snapshot the
reader refuses stops the guest (asking again could loop). When a guest stops, its last good
frame stays, with the reason as a banner (none when the page was simply closed).

## 6. Limits

Every limit is always on. The host's defaults (`GuestLimits::DEFAULT` in `rweb-runtime`):

| Limit | Default | Enforced by |
|---|---|---|
| module size | 16 MiB | the host, before compiling |
| time per call | 1 second | the engine (Wasmtime: epoch interruption) |
| linear memory | 64 MiB | the engine (Wasmtime: a resource limiter) |
| output of one call | 16 MiB + 64 KiB (a whole batch and its requests) | the engine while the guest calls `output`, and the host again |
| requests in the output of one call | 64 | the host |
| requests waiting for their answer | 64 | the host |
| queued event records | 64 (more clicks are dropped while the guest is busy) | the host |
| one call's input | twice the server function response bound plus 1 MiB | the engine, before `rweb_alloc` |

The view format's limits (`docs/VIEW.md`, section 4) apply to every batch, and the client
runtime's bounds to every request (a body is bounded like an interpreted page's).

A host reads no clock of its own: time is the engine's to measure.

## 7. Conformance vectors

`crates/rweb-view/vectors/06-guest.json` lists each command as a request record inside an
output, each kind of response record and each input record a host sends, with their bytes, and
one whole output. A guest's encoder must produce each `bytes` from its fields; a host must
decode each to its fields.

## 8. Guests written with rweb

An rweb app's guest is its client build (no `ssr` feature) compiled to
`wasm32-unknown-unknown`, with one declaration of the pages it exposes:

```rust
rweb::guest_pages!(my_app::orders::order_actions);
```

`#[page]` already wrote, for each interactive page (one returning `Div` whose only contexts are
the window and the app), the adapter the declaration lists; page and server function code is
unchanged. The declaration sits in a small crate of its own that depends on the app without
`ssr` (`examples/orders-guest`), because the app's source is also what the server projects for
interpreted clients, and the projector refuses item macros. `cargo run -p rweb-guest-build --
<crate>` builds it with the `guest` profile (size-optimized, LTO, `panic = "abort"`) and prints
its hash and size.

The SDK's guest side runs each page's render through `rweb::view::NativeView`, so its batches
are the bytes the interpreted page gives, and turns server function calls and capability uses
into requests. A small single-threaded executor runs the page's tasks; each call renders at
most once per notify, and a second render in one call is folded into a snapshot, so a call
never gives two batches. Capability values gained asynchronous methods for this
(`OriginHttp::get`, `OriginKvStore::get`/`set`/`remove`, `Navigator::go`,
`ClipboardRead::read`, `ClipboardWrite::write`, `FilePickerRead::pick`,
`CrossOriginHttp::get`). Interpreted pages call some of the same uses synchronously
(the store, navigation, clipboard writes), so a page that uses one of those cannot yet be one
source for both.

What follows is the SDK's convention, not part of the contract: the start record's `input` is
a postcard `PageInput { props: Vec<u8>, schemas: Vec<(String, u64)> }`, the page's props and
the schema hash of each server function the page may call.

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
