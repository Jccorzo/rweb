# The rweb protocol

This document describes every byte and header a browser and an rweb server exchange, precisely
enough to write a second implementation. The reference implementation is the `rweb-protocol`
crate; where this document and the crate disagree, that is a bug in one of them.

Conventions: integers are unsigned and little-endian unless stated otherwise. `u32 len, UTF-8`
means a 4-byte length followed by that many bytes of valid UTF-8. A reader treats all input as
hostile: every length is checked against the bytes that remain and against its limits before
anything is allocated, and every failure is an error, never a guess.

## 1. One URL, three representations

A page has one URL (`https://example.com/orders/42`). The server picks the representation from
the `Accept` request header:

| Representation | Media type of the response | For |
|---|---|---|
| Frame stream | `application/x-rweb-frame` | the rweb browser and the wasm shell |
| Markdown | `text/markdown; charset=utf-8` | agents and command-line clients |
| HTML | `text/html; charset=utf-8` | everything else |

Negotiation follows RFC 9110. Each representation gets the quality (`q`, default 1) of the most
specific media range that matches it (`type/subtype` over `type/*` over `*/*`); a range whose
`q` is not a valid qvalue (`0`, `1`, `0.d`, `0.dd`, `0.ddd`, `1.0`, `1.00`, `1.000`) is ignored;
type and subtype compare case-insensitively; parameters other than `q` are ignored. The highest
non-zero quality wins. On equal quality, the representation matched by the more specific range
wins, then the earlier of HTML, Markdown, frame stream. A request without `Accept` gets HTML; a
request that accepts none of the three gets `406`.

Examples: `text/html,application/xhtml+xml,*/*;q=0.8` is HTML; `*/*` is HTML;
`text/markdown, */*` is Markdown; `application/x-rweb-frame` is the frame stream;
`text/*, text/html;q=0` is Markdown; `application/json` is `406`.

Every page response carries `Vary: Accept, X-Rweb-Mode, X-Rweb-Cache, X-Rweb-Data,
X-Rweb-Purpose, X-Rweb-Guests`: the body depends on all six (the last four only for frame
streams, whose code part depends on the client's cache, whose shape on what the client draws
from data, which a server may decline when fetched ahead, and which carry a guest module's
bytes only to a client that lacks them).

## 2. Request headers

| Header | On | Value |
|---|---|---|
| `X-Rweb-Mode` | page `GET` with the frame media type | `full` (or absent): route header, missing code, props. `code`: route header and code only; the stream has the `CODE_ONLY` flag. `frame`: route header and the page's first frame only (section 4.8); the stream has the `FRAME_ONLY` flag. Anything else is a `400`. |
| `X-Rweb-Cache` | page `GET` with the frame media type; RPC `POST` (optional, used only for a `409`'s code) | The cache digest (section 6) as exactly 342 characters of unpadded base64url (RFC 4648 section 5, alphabet `A-Z a-z 0-9 - _`). Padding, other alphabets, other lengths and non-zero trailing bits are refused (`400`). Leading and trailing whitespace is ignored. |
| `X-Rweb-Schema` | RPC `POST` | The schema hash (section 8) the calling code was built with: `0x` then exactly 16 hex digits. Written in uppercase; read in either case. |
| `X-Rweb-Purpose` | page `GET` with `X-Rweb-Mode: frame` (optional) | `ahead`: the client fetches the page before the user follows a link to it, and may never show it (section 4.8). On any other request, or with another value, it is a `400`. |
| `X-Rweb-Data` | page `GET` with the frame media type (optional) | The kinds of page the client draws from their data rather than from their code: a comma-separated list of `document` and `scene` (section 4.9). Tokens are trimmed and compared case-insensitively; unknown and empty tokens are ignored, so a later kind is no error for an older server, and a server that does not know the header at all ignores it. Only a full load (`X-Rweb-Mode: full` or absent) reads it. |
| `X-Rweb-Guests` | page `GET` with the frame media type (optional) | The guest modules of the page's origin the client holds (section 4.7): a comma-separated list of tokens, each the first 8 bytes of a module's BLAKE3 hash as 16 lowercase hex digits; an empty value is an empty list (the client runs guest modules and holds none of this origin's). A client sends it only if it runs guest modules, and lists at most 16. A server reads it leniently: a value longer than 1,024 bytes is ignored whole, as if absent; tokens are trimmed; a token that is not exactly 16 lowercase hex digits is ignored; only the first 16 tokens are read. Only a full load reads it. |

Each of these headers appears at most once; a repeated one, or one that is not visible ASCII,
is a `400`. Header names are case-insensitive; the crate's constants are lowercase
(`x-rweb-mode`, `x-rweb-cache`, `x-rweb-schema`, `x-rweb-data`, `x-rweb-purpose`,
`x-rweb-guests`, and the response header `x-rweb-idempotent`).

## 3. Paths

Every path the protocol serves starts with `/_rweb/`. Routes of an app may not start with
`/_rweb/` or be `/_rweb`.

- `GET /_rweb/sym/<hash>` (and `HEAD`): the source text of one item (section 5), `<hash>` as 64
  lowercase hex digits. Uppercase hex, a trailing slash or anything after the hash is not this
  path, so every item has exactly one URL. The response is `200` with
  `Content-Type: text/plain; charset=utf-8`, `Cache-Control: public, max-age=31536000,
  immutable` and `ETag: "<hash>"`; a request whose `If-None-Match` lists that tag (or `*`) gets
  `304` with no body. A hash the server has no client item for is `404`: the endpoint serves
  only items some client of the app can receive, never anything server-only. Other methods are
  `405` with `Allow: GET, HEAD`.
- `POST /_rweb/rpc/<segment>/<segment>/...`: a server function (section 7), its name's `::`
  written as `/`.
- `GET /_rweb/shell/<hash>/<name>` (and `HEAD`): a file of the wasm shell, when the server is
  configured with one (section 3.3).
- `GET /_rweb/guest/<hash>` (and `HEAD`): the app's guest module, when the server was given
  one (section 3.4).
- Any other path under `/_rweb/`, and `/_rweb` itself, is `404`.

### 3.1 Page responses

A page accepts `GET` and `HEAD`; another method is `405` with `Allow: GET, HEAD`. The checks run
in this order, and each failure is answered in the negotiated representation (an HTML or
Markdown error page, or a frame stream holding only a `SERVER_ERROR` frame with the status):

1. `Accept` (section 1): none of the three is `406` (a plain-text body).
2. The method.
3. The route: no pattern matches, `404`. When several patterns match, the most specific wins:
   segment by segment, a literal before a parameter before a catch-all.
4. The captured values are percent-decoded (`%XX`, UTF-8): a bad escape or bytes that are not
   UTF-8 are `400`.
5. For the frame stream, `X-Rweb-Mode`, `X-Rweb-Cache`, `X-Rweb-Data`, `X-Rweb-Purpose` and
   `X-Rweb-Guests` (section 2): `400`. A fetch ahead the server declines is answered here, before the loader
   runs: `503` with a plain-text body and `Cache-Control: no-store` (section 4.8).
6. The loader runs. A loader that fails with a `4xx` (a missing record is `404`; a route value
   its parameter type does not parse is `404`) is shown with its own message; any other failure,
   or a panic, is `500` with a generic message (the detail goes to the server's log).

A frame stream's status and headers are sent before the loader finishes (section 4.3: the code
goes first), so a loader failure after that point is not a status but a `SERVER_ERROR` frame
after the code (in a page-data stream, section 4.9, the only frame). `HEAD` gets the status and headers of a `GET` and no body; for the frame stream
it does not run the loader.

HTML, Markdown and the frame stream's props come from the same loader result: a page has one
content, whoever asks. A document or scene page is rendered once per request, natively, from
that result, and every representation (HTML, Markdown, a page-data stream, a frame-only stream)
uses that one render.

### 3.2 The HTML representation

Semantic HTML5: `<main><article>` holding the page's document (headings, paragraphs, `pre/code`,
tables with `text-align`, lists, `blockquote`, `figure`/`img`/`figcaption`, `hr`). For an
interactive page, `<main>` holds the page's first frame instead (section 4.8), each view node
written as the view format's HTML definition says (`rweb_view::html`: a `div` per box with
`data-rweb-node`, its class, inline style, id, role, `tabindex` and label; text as text), which
is exactly what the wasm shell builds from the same frame; a page whose first render fails gets
the document HTML. `<title>`,
`og:title`, `og:type`, `description` and `og:description` from the document; `og:url` and a
canonical link only when the server is configured with its public origin; and
`<link rel="alternate" type="text/markdown">` to the same URL. Every value is escaped for its
position; URLs other than relative, `http:`, `https:` and `mailto:` are dropped.

When the server has a wasm shell (section 3.3) and a guest module (section 3.4) for an
interactive page's route, and the page's first frame rendered, the page loads the shell. Its
head, after the `alternate` link, preloads the module and the shell and loads the shell's
entry:

```html
<link rel="preload" href="/_rweb/guest/<module hash>" as="fetch" type="application/wasm" crossorigin>
<link rel="modulepreload" href="/_rweb/shell/<hash>/rweb_wasm_shell.js">
<link rel="preload" href="/_rweb/shell/<hash>/rweb_wasm_shell_bg.wasm" as="fetch" type="application/wasm" crossorigin>
<script type="module" src="/_rweb/shell/<hash>/boot.js"></script>
```

one `modulepreload` per other script of the shell and one `preload` per module of the shell,
then the entry `boot.js`: everything the shell loads, so none of it waits for a script to run.
Its body ends with the boot data:

```html
<script type="application/json" id="rweb-boot">{"route":"/orders/{id}/actions","capabilities":0,"frame":"<base64url>","guest":{"module":"<64 hex digits>","size":<bytes>,"contract":1,"level":2,"input":"<base64url>"}}</script>
```

- `route`: the page's route pattern (section 10), which the location's path must match;
- `capabilities`: the page's capability mask (section 9), what the shell grants the guest;
- `frame` (absent when the server has none): the page's first frame, the one in `<main>`, as
  the view format's snapshot bytes (the payload of the `FIRST_FRAME_ZSTD` frame, section 4.8,
  uncompressed), so the shell can take the DOM over without rendering it;
- `guest`: the module (its BLAKE3 hash as 64 lowercase hex digits, its size in bytes, its
  contract and vocabulary levels, as in the `GUEST_MODULE` frame, section 4.7) and `input`, the
  page's guest input (the `GUEST_INPUT` frame's payload, section 4.7).

Byte strings are unpadded base64url. Strings in the JSON escape `<`, `>`, `&`, U+2028 and U+2029
as `\uXXXX`, so no value can close the element. The shell reads the page's module and input
from here and never asks for the page's code. Module scripts run after the document is parsed,
so the boot data is there when the shell starts.

Every other page has no script at all: documents, scenes, interactive pages without a guest
module or whose first render failed, error pages, and every page of a server without a shell.
With or without the shell, the page's HTML is complete without scripting.

### 3.3 The wasm shell's files

`GET /_rweb/shell/<hash>/<name>` serves one file of the shell the server was configured with.
`<hash>` is the BLAKE3 hash, 64 lowercase hex digits, of the whole set: for each file in name
order, its name's length (u64, little-endian), its name, its length (u64, little-endian) and
its bytes. One hash names every file, so the files load each other by relative URLs and a page
never mixes two builds. Names are ASCII letters, digits, `_`, `-` and `.`, end in `.js` or
`.wasm`, and one of them is `boot.js`.

The response is `200` with `Content-Type: text/javascript; charset=utf-8` or
`application/wasm`, `Cache-Control: public, max-age=31536000, immutable`, `ETag: "<BLAKE3 hash
of the file>"`, `X-Content-Type-Options: nosniff` and `Vary: Accept-Encoding`. A request whose
`Accept-Encoding` takes `zstd` gets the file zstd-compressed, as the guest module (section 3.4),
with `Content-Encoding: zstd` and `ETag: "<hash>.zst"`, when that form is smaller than the file;
any other request gets it as it is. A request whose `If-None-Match` lists the tag of the form it
would get (or `*`) gets `304` with no body. Another hash (an older build), a name not in the set, any
other spelling (uppercase hex, a trailing slash, `.` or `..` segments, percent escapes) and a
server without a shell are `404`. Other methods are `405` with `Allow: GET, HEAD`.

### 3.4 The guest module

An app may give its server a guest module at startup: its interactive pages compiled to
WebAssembly, following the guest contract (`docs/GUEST.md`). The server reads the module's
self-description (`docs/GUEST.md`, section 10) when it starts, refuses to start with a module
it cannot offer (no self-description, another contract level, a route the app does not have, a
document page, more than 16 MiB), and announces the module in the frame stream of each page
whose route the module lists (section 4.7). Without a module the server behaves exactly as it
would otherwise.

`GET /_rweb/guest/<hash>` serves the module's bytes, `<hash>` being their BLAKE3 hash as 64
lowercase hex digits. The response is `200` with `Content-Type: application/wasm`,
`Cache-Control: public, max-age=31536000, immutable`, `ETag: "<hash>"`,
`X-Content-Type-Options: nosniff` and `Vary: Accept-Encoding`. A request whose
`Accept-Encoding` takes `zstd` (a nonzero `q`, or `*`) gets the bytes zstd-compressed, with
`Content-Encoding: zstd` and `ETag: "<hash>.zst"`; any other gets them as they are. A request
whose `If-None-Match` lists the tag of the form it would get (or `*`) gets `304` with no body.
Another hash, any other spelling and a server without a module are `404`. Other methods are `405` with
`Allow: GET, HEAD`. The hash names the bytes, so a new build is a new address and a client never
needs to revalidate one it holds.

A client that lacks the module may get its bytes in the page's own stream instead, with no
request of their own (section 4.7): this endpoint is where it fetches them otherwise, and where
it asks when the bytes the stream promised do not arrive or do not check.

## 4. Frame streams

### 4.1 Stream header

```text
[u8; 4]  magic "RWEB" (0x52 0x57 0x45 0x42)
u8       protocol major = 1
u8       stream flags
```

A reader refuses another magic and another major. Stream flags:

| Bit | Name | Meaning |
|---|---|---|
| 0 | `SYMBOL_SLICED` | The code bundle leaves out items the client's cache digest claims. Informational. |
| 1 | `HAS_DEFERRED_CODE` | `DEFERRED_CODE_ZSTD` frames may follow the props. |
| 2 | `LIVE_STREAM` | `STREAM_DELTA_POSTCARD` frames may follow the props. |
| 3 | `CODE_ONLY` | The stream has no props frame. |
| 4 | `FRAME_ONLY` | The stream is a route header and at most the page's first frame, or its document or scene (section 4.8): no code, no props, no guest frames. |
| 5 | `PAGE_DATA` | The stream is a route header and the page's document or scene (section 4.9): no code, no props, no guest frames. |
| 6..7 | reserved | Must be 0; a reader refuses a stream that sets one. |

At most one of `CODE_ONLY`, `FRAME_ONLY` and `PAGE_DATA` is set: a reader refuses a stream that
sets two.

### 4.2 Frames

Each frame is a 9-byte header and a payload:

```text
u8       kind
u32      uncompressed payload length
u32      payload length on the wire
[u8]     payload (wire length bytes)
```

Both lengths are at most 16 MiB (16,777,216). For a kind that is not compressed the two lengths
must be equal. A reader may set lower limits; the reference reader's defaults are 16 MiB per
frame (both lengths), 64 MiB per stream (headers included), 1,024 modules and 65,536 items in a
route header or bundle, and 4 KiB per name. It checks the kind, both lengths, the stream limit
and the frame order (section 4.3) on the header alone, before reading the payload, and it
allocates for a payload only as its bytes arrive.

| Kind | Name | Compressed | Payload |
|---|---|---|---|
| `0x01` | `ROUTE_HEADER` | no | route header (4.4) |
| `0x02` | `CODE_BUNDLE_ZSTD` | zstd | code bundle (4.5) of the items the client lacks |
| `0x03` | `INITIAL_PROPS_POSTCARD` | no | the page's props, postcard-encoded |
| `0x04` | `DEFERRED_CODE_ZSTD` | zstd | code bundle (4.5) not needed for the first render |
| `0x05` | `STREAM_DELTA_POSTCARD` | no | an update of a live stream, postcard-encoded |
| `0x40` | `GUEST_MODULE` | no | the guest module that may run the page instead of its code (4.7); an optional extension |
| `0x41` | `GUEST_INPUT` | no | the page's input for that module (4.7); an optional extension |
| `0x42` | `FIRST_FRAME_ZSTD` | zstd | the page's first frame, rendered by the server (4.8); an optional extension |
| `0x43` | `DOCUMENT_ZSTD` | zstd | a document page's document, rendered by the server (4.9); an optional extension |
| `0x44` | `SCENE_ZSTD` | zstd | a 3D page's scene, rendered by the server (4.9); an optional extension |
| `0x45` | `GUEST_BYTES_ZSTD` | zstd | the bytes of the guest module the stream announced (4.7); an optional extension |
| `0x7F` | `SERVER_ERROR` | no | server error (4.6) |

Unknown kinds in `0x40..=0x7E` are optional extensions: a reader that does not know one skips
its payload (without buffering it; the limits still apply) and it does not count in the frame
order. Any other unknown kind (`0x00`, `0x06..=0x3F`, `0x80..=0xFF`) is an error. A change that
an older reader must not misread increments the protocol major.

A compressed payload is a zstd frame. A decompressor must stop at the declared uncompressed
length and treat more output, or less, as an error.

### 4.3 Frame order

A stream moves through these phases; a frame not allowed in the current phase is an error:

| Phase | Allowed next | Then |
|---|---|---|
| awaiting route header | `ROUTE_HEADER` | (`PAGE_DATA`) awaiting data, and an error if the header marks any item as bundled; else awaiting code if the header marks any item as bundled; else (`CODE_ONLY`) tail; else (`FRAME_ONLY`) awaiting frame; else awaiting props |
| awaiting route header | `GUEST_MODULE` (a reader that knows it; not with `CODE_ONLY`) | awaiting guest header |
| awaiting code | `CODE_BUNDLE_ZSTD` | tail if `CODE_ONLY`, else awaiting props |
| awaiting props | `INITIAL_PROPS_POSTCARD` | tail |
| awaiting props | `FIRST_FRAME_ZSTD` (a reader that knows it) | framed, awaiting props |
| framed, awaiting props | `INITIAL_PROPS_POSTCARD` | tail |
| awaiting guest header | `ROUTE_HEADER` | awaiting guest code if the header marks any item as bundled, else awaiting guest input |
| awaiting guest code | `CODE_BUNDLE_ZSTD` | awaiting guest input |
| awaiting guest input | `GUEST_INPUT` | awaiting guest props |
| awaiting guest input | `FIRST_FRAME_ZSTD` (a reader that knows it) | guest framed |
| awaiting guest input | `INITIAL_PROPS_POSTCARD` | as from awaiting guest props |
| guest framed | `GUEST_INPUT` | awaiting guest props |
| guest framed | `INITIAL_PROPS_POSTCARD` | as from awaiting guest props |
| awaiting frame (`FRAME_ONLY`) | `FIRST_FRAME_ZSTD`, `DOCUMENT_ZSTD`, `SCENE_ZSTD` | tail |
| awaiting data (`PAGE_DATA`) | `DOCUMENT_ZSTD`, `SCENE_ZSTD` | tail |
| awaiting guest props | `INITIAL_PROPS_POSTCARD` | tail, or awaiting guest bytes when the `GUEST_MODULE` said its bytes follow |
| awaiting guest bytes | `GUEST_BYTES_ZSTD` | tail |
| tail | `DEFERRED_CODE_ZSTD` (only with `HAS_DEFERRED_CODE`), `STREAM_DELTA_POSTCARD` (only with `LIVE_STREAM`) | tail |
| failed | nothing | |

`SERVER_ERROR` is allowed in every phase except failed, and moves to failed. A stream may end
only in tail, failed or (`FRAME_ONLY`) awaiting frame; ending anywhere else (or inside a frame,
or in a `PAGE_DATA` stream before its data) is a truncated stream. `GUEST_MODULE` is not
allowed in a `PAGE_DATA` stream. So:
exactly one route header, first; exactly one code bundle when the route header announces bundled
items and none otherwise; the code before the props; exactly one props frame unless
`CODE_ONLY`, where there is none; nothing after an error. A reader that knows the guest frames
allows at most one `GUEST_MODULE`, first (before the route header), and at most one
`GUEST_INPUT`, only after a `GUEST_MODULE` and right before the props; one that does not know
them skips them (section 4.2), so for it the stream is the same stream without those frames,
byte for byte. The same holds for `FIRST_FRAME_ZSTD`: at most one, after the code and before
the guest input and the props; a reader that does not know it reads the stream without it.
`DOCUMENT_ZSTD` and `SCENE_ZSTD` come only in `FRAME_ONLY` and `PAGE_DATA` streams, which the
server sends only to a client that asked for them (section 4.9). `GUEST_BYTES_ZSTD` comes
exactly once in a stream whose `GUEST_MODULE` says the module's bytes follow, never in any
other, and as the stream's last frame: in such a stream the props are not the last frame, and a
stream whose announcement promised the bytes is truncated without them. A reader that does not
know it skips it, and reads the announcement's flags (bytes after the fields it knows) not at
all.

### 4.4 Route header

```text
u32 len, UTF-8    target: the route pattern the request matched (/orders/{id}), or in an RPC
                  conflict response the server function's name
u8                0 = no entry point, 1 = entry point follows (other values are an error)
  u32 len, UTF-8  entry module
  u32 len, UTF-8  entry function
u32               capability mask (section 9); unknown bits are an error
u32               module count
  u32 len, UTF-8  module name
  u32             item count
    [u8; 32]      item hash (section 5)
    u8            item flags: bit 0 = bundled; other bits must be 0
```

No bytes may follow. Each module's items are listed in source order, all of them, cached or
not: the cache digest has false positives, so the client must always learn every item it needs.
An item marked bundled is carried by this stream's code bundle; any other item the client takes
from its cache, or fetches from `/_rweb/sym/<hash>` when it does not have it.

The source of a module is every item's source in manifest order, each followed by one `\n`.
A module name is the module's path in the crate (`orders`, `pages::orders`); the crate root is
`crate`.

### 4.5 Code bundle (after decompression)

```text
u32               item count
  [u8; 32]        item hash
  u32 len, UTF-8  item source
```

No bytes may follow. Each hash must equal the BLAKE3 hash of its source, and no hash may appear
twice. The set of hashes in a `CODE_BUNDLE_ZSTD` must equal the set the route header marks as
bundled.

### 4.6 Server error

```text
u16               status, with HTTP meanings (500, 404, 503 ...)
[u8]              the rest of the payload: a UTF-8 message for the developer console
```

The reference server sends it for a page that does not exist or whose request is bad (then it is
the only frame, with the same HTTP status), and for a loader that fails after the code went out
(then it follows the code, and the HTTP status was already `200`).

### 4.7 Guest page

A guest page is announced in two frames: the module first, so a client can fetch and compile
it while the rest of the stream arrives, and the page's input where the props are, once the
page's loader produced it.

`GUEST_MODULE`:

```text
[u8; 32]          module: the BLAKE3 hash of the module's bytes (its address, section 3.4)
u32               size: the module's length in bytes
u32               contract: the guest contract level it speaks
u32               level: the view vocabulary level it needs
u32               flags (optional): bit 0 = the module's bytes follow in this stream, in a
                  GUEST_BYTES_ZSTD frame after the props; other bits are written 0 and ignored
```

The flags are written only when a bit is set: an announcement whose bytes do not follow is the
44 bytes it always was.

`GUEST_BYTES_ZSTD`: the module's bytes, zstd-compressed; its uncompressed length is `size`.

`GUEST_INPUT`:

```text
u32 len, [u8]     input: the start record's `input` for this page
```

All integers little-endian. Bytes after the last field of either frame are ignored, so later
fields can be added without a new major. For an rweb app `input` is a postcard
`PageInput { props, schemas }` (`docs/GUEST.md`, section 8): the props, as the props frame
carries them, and the schema hash (section 8) of each server function the page's code can
reach.

The server sends `GUEST_MODULE` only in a full stream (not `CODE_ONLY`) of a page whose route
the module lists, as the stream's first frame, before the route header: it knows the module
from the route alone, before the loader runs. It sends `GUEST_INPUT` after the code and right
before the props. If it cannot write the input (the props do not encode), it sends the props
without it, and a client that runs only guests cannot run the page (the desktop browser shows
why).

**The module in the stream.** A client that runs guest modules lists, on each full load, those
of the page's origin it holds (`X-Rweb-Guests`, section 2: hash prefixes, at most 16). When the
page's module is not in the list, a server may put the module's bytes in the stream: the
announcement says they follow (flags bit 0) and `GUEST_BYTES_ZSTD` carries them as the stream's
last frame, after the props, so nothing the page shows first waits for them. The reference
server compresses the module once, when it starts, and sends it this way only when the
compressed bytes are at most its bound (`ServerConfig::module_in_stream_limit`, 256 KiB by
default); a larger module is announced only. It never sends the bytes to a client that did not
send the header (that client gets the stream it always got, byte for byte), to one that listed
the module, in a `CODE_ONLY`, `FRAME_ONLY` or `PAGE_DATA` stream (so never in a fetch ahead),
or after a loader failure (the `SERVER_ERROR` ends the stream).

The stream with these frames still carries the page's code and props, as every full stream
does, so a client that interprets code reads the same stream as one that runs the module. The
reference server serves an interactive page only with a module (it does not start otherwise),
and the desktop browser and the wasm shell run only guests: they read past the code bundle and
drop it unread, and a page whose guest cannot run is not run (`docs/BROWSER.md`). A client that
runs the module checks `contract` and `level` against its own and `size` against its module limit as soon as
`GUEST_MODULE` arrives. It takes the module from those it holds (in memory, or bytes it kept on
disk, through the same check), else from the stream when the bytes follow, else fetches it from
`/_rweb/guest/<module>` on the page's origin. Bytes from the stream pass the fetch's checks: the
frame's uncompressed length must be `size`, the payload must decompress to exactly that, and
the bytes must hash to `module`, all before any engine sees them. Bytes the stream promised and
did not bring (it ended, failed, was cut or overtaken by another navigation), or that fail a
check, are fetched from the module's address once; a failure there is the page's failure. The
module is compiled once its bytes verified, while the stream goes on where it can. The guest
starts once both the compiled module and the input are there.

### 4.8 First frame

`FIRST_FRAME_ZSTD` carries an interactive page's first frame as the server renders it: after
decompression, the bytes of a view snapshot batch (`docs/VIEW.md`), exactly what the page's
code produces on its first render from the same route values and props. A client may draw it
at once, before it has fetched or compiled anything, and keep it until what produces the page
takes over (`docs/BROWSER.md`). The guest is complete without it: a reader may ignore it.

The reference server renders the page natively when the loader has produced the props: it calls
the page's render function once with the route values (as the client's page gets them: the
path's segments as they are, not percent-decoded) and the props, through the same producer a
guest uses. No task runs, no capability is granted (a page that asks for one gets an inert
handle), and nothing but the loader's result and the route values reaches the render. A render
that fails or panics sends no frame and the stream goes on; the server logs it once per route.

In a full stream the server sends it only for a page whose guest module it announces
(section 4.7), after the code and before `GUEST_INPUT`; a reader that runs no guests ignores
it. A `CODE_ONLY` stream never has one.

**Frame-only streams.** A page `GET` with `X-Rweb-Mode: frame` gets a stream with the
`FRAME_ONLY` flag: the route header, with its manifest (every item marked not bundled, the
entry point and the capabilities as in a full stream), then the page's frame, if it has one,
and nothing else: no code, no `GUEST_MODULE`, no `GUEST_INPUT`, no props. An interactive page's
frame is its first frame; a document page's is its `DOCUMENT_ZSTD` and a 3D page's its
`SCENE_ZSTD` (section 4.9). A page whose render fails ends after the route header; a loader
that fails sends its `SERVER_ERROR` instead of the frame. The flag tells the server's logs and a reader that this is
not a load. Nothing with a side effect runs beyond the loader.

**Fetching ahead.** A client may ask for a page's frame-only stream before the user follows a
link to it, so that following it draws at once; such a request carries `X-Rweb-Purpose: ahead`
and otherwise what a navigation by that link would carry (the same cookies). Only frame-only
requests to the origin of the page shown are made this way; never code, a module or a server
function. A server may decline them all (for load, or because its loaders cost something):
it answers `503` before running the loader, and the client drops that quietly and loads the
page as usual when the link is followed. A served answer is the same stream a frame-only
request without the header gets. The client treats what it holds as a hint, never as the page:
the load that follows the click is made as always, and what it brings takes over.

### 4.9 Page data

A document page (one whose function returns `Document`) and a 3D page (one returning
`Scene3dDesc`) can travel as their value instead of their code: the server calls the page
natively with its loader's result, and the client draws what comes. A client says it can draw
such pages from their data with `X-Rweb-Data` (section 2). A server answers a full load of a
page whose kind the client listed with a stream that has the `PAGE_DATA` flag:

```text
ROUTE_HEADER      the route, entry point and capabilities as in a full stream, and no module
DOCUMENT_ZSTD     or SCENE_ZSTD: the page's value
```

and nothing else: no code, no props, no guest frames. The data frame comes as soon as the
loader has finished and the page has rendered; nothing is sent before. A loader that fails
gets a stream holding its `SERVER_ERROR` alone (no flag). A page whose render fails (a route
value that does not parse as the page takes it, a panic) gets exactly the stream a client
without the header gets: the code and the props, and the client runs the page. Every other
request (no header, a kind the page is not, `X-Rweb-Mode: code` or `frame`, an interactive
page) gets exactly the stream it would get without the header, byte for byte, so an older
client sees no change and an older server ignores the header.

`DOCUMENT_ZSTD` and `SCENE_ZSTD` are zstd frames whose decompressed bytes are the postcard
encoding of the SDK's `rweb::doc::Document` and `rweb::scene::Scene3dDesc` (the `rweb::data`
module encodes and decodes both). These two payloads are versioned with the protocol: a change
to either type that an older reader would misread increments the protocol major. They are not
part of the view vocabulary (`docs/VIEW.md`). A reader decodes them as hostile: the reference
reader bounds nesting at 192 levels and the number of values at the frame limit, and refuses
trailing bytes.

The size of each data frame is recorded as a first frame's is: raw and compressed, against the
same first-flight budget, and never enforced. A long document is not split.

## 5. Items and their hashes

The server splits a module's projected source into top-level items (`use` declarations, structs,
enums, type aliases, consts, traits, impls, functions, and inline modules as one item), each
printed in a normalized form: the syntax tree printed again, so no comment survives, with
documentation and attributes clients do not need removed. An item's hash is the plain, unkeyed
BLAKE3 hash of its source's UTF-8 bytes (32 bytes; 64 lowercase hex digits in text). A client
verifies every item it receives, from a bundle or from `/_rweb/sym/`, against its hash.

A route's modules hold only the items its page reaches (see `docs/SERVER.md`), so two
routes may list different items for the same module name; the client assembles each route's
modules from that route's header. A `use` item lists only the names the route's items use, so
its text, and its hash, may differ between routes.

## 6. The cache digest

A cuckoo filter of item hashes in exactly 256 bytes: 32 buckets of 4 slots, each slot a `u16`
fingerprint (0 = empty), stored bucket 0 slot 0, bucket 0 slot 1, ..., bucket 31 slot 3,
little-endian. Every 256-byte string is a valid digest.

For an item hash `h` (bytes `h[0..32]`):

```text
fp      = u16 from h[0], h[1] (little-endian); if it is 0, fp = 1
i1      = h[2] & 31
alt(fp) = ((fp as u32) * 0x9E3779B1 mod 2^32) >> 27
i2      = i1 xor alt(fp)
```

`contains(h)`: `fp` is in bucket `i1` or bucket `i2`.

`insert(h)` (the client's side; any algorithm that only ever stores `fp` in bucket `i1` or `i2`
produces a digest the server reads correctly): the reference implementation does nothing if
`contains(h)`; otherwise stores `fp` in the first empty slot of `i1`, else of `i2`; otherwise
starts at bucket `i1` if `fp` is even, else `i2`, and up to 64 times writes the carried
fingerprint into slot `(fp + kick) mod 4` of the current bucket (`fp` being the fingerprint
carried at that step, `kick` counting from 0), carries the fingerprint it replaced to that one's
other bucket (`bucket xor alt(evicted)`), and stops at the first empty slot there. If 64 moves
find no empty slot, every move is undone and the insertion fails.

There are no false negatives. The false-positive rate is about `2 * (n / 32) / 65535` for `n`
stored items: measured 0.006% at 50 items and 0.0095% at 100 items over 200,000 probes. The
reference insertion fills 124 of the 128 slots before its first failure on a typical sequence.
The server sends an item whenever the digest does not contain it; a false positive costs the
client one fetch of `/_rweb/sym/<hash>`.

## 7. Server functions (RPC)

A server function's name is its module path inside the crate, then its function name, joined
by `::` (`orders::load_order`; `ping` at the crate root). Each segment is an ASCII identifier
(`[A-Za-z_][A-Za-z0-9_]*`, not `_` alone; a raw identifier's `r#` is dropped); the name is at
most 1,024 bytes.

```text
POST /_rweb/rpc/orders/load_order
Content-Type: application/x-rweb-rpc
X-Rweb-Schema: 0x8F2A19C04411B002

<postcard encoding of the argument tuple>
```

The success response (`200`, `Content-Type: application/x-rweb-rpc`) is the postcard encoding
of the function's return value, a `Result<T, E>`; a function's own error is an `Err` inside a
`200`. When the request's schema hash is not the server's current one, the server answers `409
Conflict` with a code-only frame stream (`Content-Type: application/x-rweb-frame`, flag
`CODE_ONLY`) whose route header has the function's name as its target, no entry point, no
capabilities, and the modules the function's client stub needs, with every item the request's
optional `X-Rweb-Cache` digest does not claim bundled. The modules of a `409` are partial: they
hold what the stub needs, not the whole page, so the client merges them into the calling page's
modules of the same names (an item replaces the item that declares the same name; items the
response does not mention stay). The client loads that code and retries the call by itself only
if the function is idempotent; otherwise it tells the user the page was updated.

Every response for a function that exists carries `X-Rweb-Schema` (the server's current hash)
and `X-Rweb-Idempotent` (`true` or `false`, as the function is declared). The server checks, in
this order, each failure ending the request:

| Check | Failure |
|---|---|
| method is `POST` | `405`, `Allow: POST` |
| the path names a function of the app | `404` |
| `Content-Type` is `application/x-rweb-rpc` (parameters ignored) | `415` |
| `X-Rweb-Schema` is present, once, and well formed | `400` |
| the schema hash is current (before any of the body is read) | `409` with the code above |
| the body is within the server's limit (1 MiB by default), by `Content-Length` and as it streams | `413` |
| the body decodes as the argument tuple, within depth and value-count limits, with no bytes left over | `400`, a generic message |
| the function runs and its result encodes | `500`, a generic message (a panic too) |

Error bodies are short plain text; they never carry the function's error detail, which goes to
the server's log. A client stub carries its schema hash as a `u64` literal (`0x8F2A19C04411B002u64`);
the header carries section 8's text form.

## 8. The schema hash

A 64-bit hash of a server function's name, argument types and return type, and of the
definitions of every named type they reach, computed by the server's build step from the parsed
source and written both into the client stub and into the server's check table. It is the first
8 bytes (as a little-endian `u64`) of a BLAKE3 hash in key-derivation mode with context
`rweb schema hash v1`, over this byte form:

```text
str(name)                         the RPC name
list(argument types)              in order; argument names are not hashed
type(return type)                 `()` when the function returns nothing
u64 count                         number of reached definitions
  str(path) def(definition)       sorted by path, byte-wise
```

with the leading numbers below (tags) one byte each, `u64` 8 bytes little-endian, `str(s)` = `u64` byte length then the bytes, `strs` = `u64`
count then each `str`, `list` = `u64` count then each `type`, and:

```text
type   = 1 str(std name) list(args)                  primitive or standard library type
       | 2 str(path) list(args)                       declared struct or enum
       | 3 str(path) str(fingerprint) list(args)      registered external type
       | 4 u64(index)                                  generic parameter of the definition
       | 5 list(items)                                 tuple; () is the empty tuple
       | 6 type(element) str(length)                   array
       | 7 str(text)                                   const generic argument
def    = 1 u64(generic count) strs(serde) fields       struct
       | 2 u64(generic count) strs(serde) u64(count) { str(name) strs(serde) fields }   enum
fields = 1 u64(count) { str(name) strs(serde) type }  named
       | 2 u64(count) { strs(serde) type }             tuple
       | 3                                             unit
```

Normalizations: references, `Box`, `Rc`, `Arc` and `Cow` are their content; `str` is `String`;
`[T]` is `Vec<T>`; type aliases are replaced by what they name; standard types (primitives, the
prelude's `String`, `Vec`, `Option`, `Result`, `Box`, and any path starting with `std`, `core` or
`alloc`) are named by their last path segment; an integer array length is its decimal value; a
declared type's path is its module path inside the crate and its name (`models::Order`, or
`Order` at the root); lifetimes are dropped; identifiers lose `r#`.

`serde` strings are the options of every `#[serde(..)]` attribute on the item, field or variant,
except `bound`, `borrow`, `crate` and `expecting`, each written canonically and the whole list
sorted byte-wise: a path as its segments joined by `::`; `name = "string"` as `name=` followed by
the string's value in Rust's debug formatting (double quotes, `escape_debug`); any other value as
its tokens (identifiers and literals each followed by a space, punctuation characters followed
by a space unless joined to the next, groups as their delimiters around their content); a list
`name(a, b)` as `name(` + its options canonical, sorted and joined by `,` + `)`. An attribute
whose content does not parse as a list of options is written as its tokens.

A type that cannot be resolved (not declared in the files given, not standard, not registered
as external with a fingerprint) is an error, never skipped.

## 9. Capabilities

A page's capabilities are a `u32` bitset. Bits that no capability has are an error when read.

| Bit | Capability | Elevated (the browser asks the user) |
|---|---|---|
| 0 | `OriginHttp`: HTTP to the page's own origin | no |
| 1 | `OriginKvStore`: the origin's key-value store | no |
| 2 | `Navigator`: navigate to `https://` URLs | no |
| 3 | `ClipboardRead` | yes |
| 4 | `ClipboardWrite` | yes |
| 5 | `FilePickerRead`: files the user picks | yes |
| 6 | `CrossOriginHttp`: HTTP to another named origin | yes |

## 10. Route patterns

```text
pattern  = "/" | ("/" segment)+
segment  = literal | "{" ident "}" | "{*" ident "}"      ; "{*name}" only as the last segment
literal  = 1*( ALPHA | DIGIT | "-" | "." | "_" | "~" )
ident    = (ALPHA | "_") *(ALPHA | DIGIT | "_")          ; ASCII, not "_" alone
```

No empty segments, no trailing `/` except the root pattern, no parameter mixed with literal text
in a segment, no parameter name twice, nothing under `/_rweb/`. Matching is case-sensitive and
exact: `{name}` matches one non-empty segment, `{*name}` one or more non-empty segments joined
by `/`, and a path with a trailing slash or an empty segment matches nothing. Captured values
are the raw path text, still percent-encoded; the server percent-decodes them before a loader
sees them (section 3.1).
