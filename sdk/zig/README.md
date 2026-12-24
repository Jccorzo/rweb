# The Zig SDK for guest pages

A small library for writing an rweb guest page in Zig: a core WebAssembly module that follows
the guest contract ([`docs/GUEST.md`](../../docs/GUEST.md)) and draws in the view format
([`docs/VIEW.md`](../../docs/VIEW.md)). It was written from those two documents, not from the
Rust SDK, and uses Zig's standard library only. `examples/zig-guest` is a page written with it.

Zig 0.17.1 or later. Nothing is fetched: the SDK is a path dependency.

```sh
zig build test     # the SDK's tests, and the shared conformance vectors (read where they are)
zig build check    # fails when src/vocab.zig is stale
zig build vocab    # writes src/vocab.zig again from crates/rweb-view/vocabulary.json
```

## A page

```zig
const rweb = @import("rweb");

comptime {
    rweb.exportGuest(@This());
}
pub const panic = rweb.panic;

pub fn start(page: *rweb.Page) !void {
    const root = try page.tree.create(.box);
    try page.tree.setRoot(root);
    const hello = try page.tree.create(.text);
    try page.tree.setText(hello, "hello");
    try page.tree.append(root, hello);
}

// Optional:
pub fn click(page: *rweb.Page, node: rweb.NodeId) !void { ... }
pub fn answer(page: *rweb.Page, answer: rweb.Answer) !void { ... }
pub fn viewport(page: *rweb.Page, list: rweb.NodeId, rows: rweb.Rows) !void { ... }
pub fn timer(page: *rweb.Page, timer: rweb.Timer) !void { ... }
```

The page keeps a **retained tree** (`page.tree`) and changes it in place: `create`, `set`,
`clear`, `setText`, `insert` (also a move), `append`, `remove`, `setRoot`. Each change is
checked the way a reader checks it (`docs/VIEW.md`, section 3) and recorded as one operation,
so a call's patch is exactly the page's moves and removes, nothing is rebuilt, and a change a
reader would refuse is an error in the page, never a batch the host refuses. What a reader
checks of the whole tree (every node attached, its depth, its strings' bytes) is checked once
the page's function returns, and a page past it gives up; a patch longer than a batch may be
goes as the whole tree instead. At the start and
after a `resync` the SDK sends the tree whole, as the canonical snapshot (but for uses of templates,
below). Properties are typed
(`.{ .key = "count" }`, `.{ .gap = .{ .unit = .px, .value = 8 } }`); an unchanged value or text
makes no operation. A URL (`.{ .href = .{ .text = "/orders/1" } }`) is given exactly as it is
written, with what a URL cannot hold percent-encoded: anything else, or a scheme no page may use,
is an error.

`click` says the user clicked `node`, a box or button the page made `.clickable`. The browser may
have shown an older tree when the user clicked, so a click on a node that is gone, is not clickable
any more, or is a button that is `.disabled` or `.pending` now is dropped, and the page never sees
it.

A long list (`.list`, with `.total_rows` and `.row_height`) holds some of its rows (`.row`, each
with its `.row_index`), in order, and a `.list_rest` after them while it does not hold them all
(`docs/VIEW.md`, section 16). `viewport` says which rows the browser needs, from `rows.first` to
`rows.last`: the page removes the others and inserts the new ones at their places. The list in the
page's tree has them all: a range it does not have, because it got shorter meanwhile, is dropped,
and the browser asks again. A `.scroll` box needs nothing of the page.

Rows made alike can come from a **template** (`docs/VIEW.md`, section 20): the page says their nodes
once, with numbered holes for what differs, and then only what fills them.

```zig
const order = try page.tree.template(&.{
    .{ .depth = 0, .element = .row, .holes = &.{.{ .row_index, 1 }} },
    .{ .depth = 1, .element = .link_box, .props = &.{.{ .bold = true }}, .holes = &.{.{ .href, 2 }} },
    .{ .depth = 2, .element = .text, .text = .{ .hole = 3 } },
});
const first = try page.tree.use(order, .{ .under = .{ .parent = list, .index = 0 } }, &.{
    .{ .count = 7 },
    .{ .url = "/orders/7" },
    .{ .string = "Order 7" },
});
```

`use` makes the nodes, checked like any others, and returns the id of the first; the others have the
ids after it, in the template's order, and the page changes, moves and removes them as if it had made
them one by one. How they go to the host is not the page's business: the start record says what the
host reads, and a host that reads templates is sent the template once and each use as one short
record, any other the same nodes as plain operations. That holds for the whole tree too, at the start
and after a `resync`, for each use that is still what its template says. A template is kept as long
as the page runs, and is for what a page makes many times over: used once, it only adds its bytes.
The module's `.level` need not be the one templates came with, since a page works without them.

Requests (`page.request(.{ .store_get = "count" })`) return their number; their answers come
to `answer` once each, with the command they answer. A request needing a capability the page
was not granted is an error, not a request the host stops the guest for.

`page.startTimer(1000, .every)` asks the host to call `timer` with the number it returns, each
time a second passed (`.once` for one time), until `page.stopTimer`. A page has at most
16 of them, and one that nobody sees is not called until it is shown again
(`docs/GUEST.md`, section 4).

Each call's input is read whole and checked before the page sees any of it. Input it cannot
read (a length past the end, an integer with two encodings, a second `start`, an answer to a
request never made, a record or event with an even tag it does not know), or a page function
that returns an error, makes the guest give up as the contract says: one `log` line of kind 1
saying why, the result 1, and no batch or request. A panic writes its message as a `log` line
of kind 2 and traps.

## Building a guest

A guest's `build.zig` calls `addGuest`, which compiles the page for the contract and writes
its self-description (`docs/GUEST.md`, section 10) into the module:

```zig
const rweb = @import("rweb");

pub fn build(b: *std.Build) void {
    const sdk = b.dependency("rweb", .{});
    const module = rweb.addGuest(b, sdk, .{
        .name = "counter",
        .root_source_file = b.path("page/counter.zig"),
        .level = 2,
        .routes = &.{"/counter"},
    });
    b.getInstallStep().dependOn(&b.addInstallFile(module, "counter.wasm").step);
}
```

What it asks of the compiler, and why:

| Setting | Why |
|---|---|
| target `wasm32-freestanding` | a core module: no WASI, no operating system |
| CPU `mvp` plus `bulk_memory`, `multivalue`, `mutable_globals`, `nontrapping_fptoint`, `reference_types`, `sign_ext` | exactly the contract's feature set, named rather than left to the compiler's default |
| no entry point, `rdynamic` | a library-like module: the three `export`ed functions are its exports |
| Zig's own linker (not LLD) | it exports only those functions and the memory; LLD also exports the stack pointer |
| `ReleaseSafe` | a bug in the page or the SDK (an index past an end, an overflow) traps with its message in the console instead of going on; `.optimize = .ReleaseSmall` gives a smaller module without those checks |
| stripped, single-threaded | no debug sections or build paths in the module; nothing here uses threads |

Zig cannot place a custom section from source, so `tools/describe.zig` appends `rweb.guest`
to the linked module. The output depends only on the source and the compiler: building twice,
in another folder, with empty caches gives the same bytes.

**The app build.** A module can say which build of its app it belongs to (the `build` field,
`docs/GUEST.md` section 10), and the rweb server refuses one that does not carry the identity
of the page it serves. `#[page]` gives a page the identity of its crate's `Cargo.toml` and
`src/`, which says nothing about a page written in Zig. So the app registers the page without
one, and the module names none, as `examples/zig-guest/src/lib.rs` does:

```rust,ignore
AppManifest::new().page(PageMeta { build: None, ..page })
```

The server then takes any module that lists the page's route: keeping the module current is up
to the app's own build (`zig build check`, for a committed one). For a server that does ask
for an identity, `.app_build` writes the bytes that server compares with, in hexadecimal.

`addCommitted` adds `update` (write the built module where it is committed) and `check` (fail
when the committed module is not what the source builds), for a guest whose module is
committed so that tools without Zig can use it.

**Validate what you build.** The linker of Zig 0.17.1 can write a module that is not valid
WebAssembly, and say nothing of it: when the page calls through a function pointer of a type that no
function in the module has, such as an optional hook that nothing sets. The build goes through, and
`zig build check` only compares bytes; a server reads the module's description and not its code, so
the first to refuse it would be a browser. Any engine finds it at once. With Node:

```sh
node -e 'assert(WebAssembly.validate(fs.readFileSync("counter.wasm")))'
```

It fails for a module that is not valid. A function of that type that the page uses mends it, and so
does a call that goes through no pointer.

## The vocabulary

`src/vocab.zig` is generated from `crates/rweb-view/vocabulary.json` by `tools/vocab.zig`:
elements and their fallbacks, properties and their typed values, events, commands and outcomes.
Regenerating it is the whole update when the vocabulary grows by elements and properties of
known types; `zig build check` fails until then. A property whose type the generator does not
know is written as raw bytes (`values.Raw`), and a rule about where an element may be is written
by hand, in `Tree.check`.

## What it does not do

It looks for no rows that are alike: only what the page makes with a template goes as uses of one.

It reads no event of a control. A page can draw forms and controls (`.form`, `.text_input`,
`.checkbox`, ...), placed and named as a reader requires, but a control's value, its changes and
a form's submit (`docs/VIEW.md`, section 14) are passed over: `click`, `viewport` and `timer` reach
the page. So the page never hears of an edit: a value it writes to a control the user has changed is
dropped by the reader, and an edit count (`.edits`) other than 0 is an error in the page. Links
need no event: the browser follows a `.link` or `.link_box` by itself. Nor do the looks of a node
under the pointer (`.hover_background` and the like), a `.disclosure`, a text input's `.quiet_time`
or a `.shortcut`, nor a `.tooltip`, nor the opening and closing of a `.dialog`, `.popover` or `.menu`: a page declares
them, and the browser carries them out.

It calls no server functions: a `call` request is written as the contract says (`Request.call`),
but the function's schema hash comes in the page's input, which the rweb server writes as
postcard (`docs/GUEST.md`, section 8), and the argument and answer bytes are postcard too. A
page that calls server functions needs a postcard reader and writer for its types, and the
server functions themselves are Rust.
