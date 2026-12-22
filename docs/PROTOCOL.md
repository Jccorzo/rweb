# The rweb protocol

This document describes every byte and header a browser and an rweb server exchange, precisely
enough to write a second implementation. It is protocol major 2. The reference implementation is
the `rweb-protocol` crate; where this document and the crate disagree, that is a bug in one of
them.

The only code a client runs is WebAssembly: an interactive page is a guest module
(`docs/GUEST.md`) that the server names in the page's stream, and every other page travels as
data (a document or a 3D scene) that the client draws. No page source ever reaches a client.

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
specific media range that matches it (`type/subtype` over `type/*` over `*/*`; of several
equally specific ones, the last); a range whose `q` is not a valid qvalue (`0`, `1`, `0.`,
`0.d`, `0.dd`, `0.ddd`, `1.`, `1.0`, `1.00`, `1.000`) is ignored; type and subtype compare
case-insensitively (ASCII); parameters other than `q` are ignored. The highest non-zero quality
wins. On equal quality, the representation matched by the more specific range wins, then the
earlier of HTML, Markdown, frame stream. Several `Accept` headers are one list, joined with
`, `; one whose value is not visible ASCII (spaces and tabs allowed) leaves the request as if it
had none. A request without `Accept` gets HTML; a request that accepts none of the three gets
`406`.

Examples: `text/html,application/xhtml+xml,*/*;q=0.8` is HTML; `*/*` is HTML;
`text/markdown, */*` is Markdown; `application/x-rweb-frame` is the frame stream;
`text/*, text/html;q=0` is Markdown; `application/json` is `406`.

Every page response carries `Vary: Accept, X-Rweb-Mode, X-Rweb-Purpose, X-Rweb-Guests`: the
body depends on all four (the last three only for frame streams, which a server may decline
when fetched ahead, and which carry a guest module's bytes only to a client that lacks them).

## 2. Request headers

| Header | On | Value |
|---|---|---|
| `X-Rweb-Mode` | page `GET` with the frame media type | `full` (or absent): the whole stream (section 4.3). `frame`: the route header and the page's first frame only (section 4.8); the stream has the `FRAME_ONLY` flag. Anything else is a `400`, `code` (a mode of major 1) included. |
| `X-Rweb-Schema` | RPC `POST` | The schema hash (section 8) the page got in its input for the function it calls: `0x` then exactly 16 hex digits. Written in uppercase; read in either case. |
| `X-Rweb-Purpose` | page `GET` with `X-Rweb-Mode: frame` (optional) | `ahead`: the client fetches the page before the user follows a link to it, and may never show it (section 4.8). On any other request, or with another value, it is a `400`. |
| `X-Rweb-Guests` | page `GET` with the frame media type (optional) | The guest modules of the page's origin the client holds (section 4.7): a comma-separated list of tokens, each the first 8 bytes of a module's BLAKE3 hash as 16 lowercase hex digits; an empty value is an empty list (the client runs guest modules and holds none of this origin's). A client sends it only if it runs guest modules, and lists at most 16. A server reads it leniently: a value longer than 1,024 bytes is ignored whole, as if absent; tokens are trimmed; a token that is not exactly 16 lowercase hex digits is ignored; only the first 16 tokens are read. Only a full load reads it. |

Each of these headers appears at most once; a repeated one, or one whose value is not visible
ASCII (spaces and tabs allowed), is a `400`. Header names are case-insensitive; the crate's constants are lowercase
(`x-rweb-mode`, `x-rweb-schema`, `x-rweb-purpose`, `x-rweb-guests`, and the response header
`x-rweb-idempotent`).

`X-Rweb-Cache` and `X-Rweb-Data` are retired with major 1 (section 5): a server ignores them,
and they are never given another meaning.

## 3. Paths

Every path the protocol serves starts with `/_rweb/`. Routes of an app may not start with
`/_rweb/` or be `/_rweb`.

- `POST /_rweb/rpc/<segment>/<segment>/...`: a server function (section 7), its name's `::`
  written as `/`.
- `GET /_rweb/shell/<hash>/<name>` (and `HEAD`): a file of the wasm shell, when the server is
  configured with one (section 3.3).
- `GET /_rweb/guest/<hash>` (and `HEAD`): the app's guest module, when the server was given
  one (section 3.4).
- Any other path under `/_rweb/`, and `/_rweb` itself, is `404`; so is `/_rweb/sym/`, major
  1's path of page source items (section 5).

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
5. For the frame stream, `X-Rweb-Mode`, `X-Rweb-Purpose` and `X-Rweb-Guests` (section 2):
   `400`. A fetch ahead the server declines is answered here, before the loader runs: `503`
   with a plain-text body and `Cache-Control: no-store` (section 4.8).
6. The loader runs. A loader that fails with a `4xx` (a missing record is `404`; a route value
   its parameter type does not parse is `404`) is shown with its own message; any other failure,
   or a panic, is `500` with a generic message (the detail goes to the server's log).

A frame stream's status and headers are sent before the loader finishes (section 4.3: the guest
module's announcement and the route header go first), so a loader failure after that point is
not a status but a `SERVER_ERROR` frame after the route header (in a page-data stream, section
4.9, the only frame). `HEAD` gets the status and headers of a `GET` and no body; for the frame
stream it does not run the loader.

HTML, Markdown, the first frame and the guest's input come from the same loader result: a page
has one content, whoever asks. A document or scene page is rendered once per request, natively, from
that result, and every representation (HTML, Markdown, a page-data stream, a frame-only stream)
uses that one render.

### 3.2 The HTML representation

Semantic HTML5: `<main><article>` holding the page's document (headings, paragraphs, `pre/code`,
tables with `text-align`, lists, `blockquote`, `figure`/`img`/`figcaption`, `hr`). For an
interactive page, `<main>` holds the page's first frame instead (section 4.8), each view node
written as the view format's HTML definition says (`rweb_view::html`: a `div` per box with
`data-rweb-node`, its class, inline style, id, role, `tabindex` and label; text as text), which
is exactly what the wasm shell builds from the same frame; a page whose first render fails, or
that has none (no Rust body: a guest written in another language), gets the document HTML. `<title>`,
`og:title`, `og:type`, `description` and `og:description` from the document; `og:url` and a
canonical link only when the server is configured with its public origin; and
`<link rel="alternate" type="text/markdown">` to the same URL. Every value is escaped for its
position; URLs other than relative, `http:`, `https:` and `mailto:` are dropped.

Exactly, a page's HTML is these lines, each ending in a line break: `<!DOCTYPE html>`,
`<html lang="en">`, `<head>`, `<meta charset="utf-8">`,
`<meta name="viewport" content="width=device-width, initial-scale=1">`, `<title>`, the
`og:type` (`website`) and `og:title` metas, the `description` and `og:description` metas
(when there is a description), the `og:url` meta and the canonical link (with a public
origin), the `alternate` link (when the path is a safe URL), the shell's tags (below), then
`</head>`, `<body>`, `<main>`, the first frame's HTML on one line (or `<article>`, the
document's blocks, `</article>`), `</main>`, the boot data (below), `</body>` and `</html>`.
The title is the document's own, else its first heading's text, else the request's path; the
description is the text of its first paragraph that has any, trimmed, at most 200 characters.
A page without a loader has an empty document: its title is the path, it has no description,
and its Markdown is a single line break. An error page's document has the status's reason
phrase (`Not Found`) as its title and as a level-1 heading, then the message as a paragraph.

When the server has a wasm shell (section 3.3) and a guest module (section 3.4) for an
interactive page's route, and the page's input encodes, the page loads the shell. Its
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
- `frame` (absent when the page has no first frame: its render failed, or it has no Rust body): the page's first frame, the one in `<main>`, as
  the view format's snapshot bytes (the payload of the `FIRST_FRAME_ZSTD` frame, section 4.8,
  uncompressed), so the shell can take the DOM over without rendering it;
- `guest`: the module (its BLAKE3 hash as 64 lowercase hex digits, its size in bytes, its
  contract and vocabulary levels, as in the `GUEST_MODULE` frame, section 4.7) and `input`, the
  page's guest input (the `GUEST_INPUT` frame's payload, section 4.7).

Byte strings are unpadded base64url. Strings in the JSON escape `<`, `>`, `&`, U+2028 and U+2029
as `\uXXXX`, so no value can close the element. The shell reads the page's module and input
from here. Module scripts run after the document is parsed, so the boot data is there when the
shell starts.

Every other page has no script at all: documents, scenes, interactive pages without a guest
module, error pages, and every page of a server without a shell.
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
whose route the module lists (section 4.7). The reference server does not start while an
interactive page of the app has no module serving it: no client could run that page. Nor does
it start with a module that does not carry the identity of the app build its pages were
compiled from (the self-description's optional `build` field): its page code is not the
server's (`docs/SERVER.md`, section 2).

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
u8       protocol major = 2
u8       stream flags
```

A reader refuses another magic, and another major at once, before any frame (section 6).
Stream flags:

| Bit | Name | Meaning |
|---|---|---|
| 0..3 | retired | Major 1's code flags (section 5). Must be 0; a reader refuses a stream that sets one. |
| 4 | `FRAME_ONLY` | The stream is a route header and at most the page's first frame, or its document or scene (section 4.8): no guest frames. |
| 5 | `PAGE_DATA` | The stream is a route header and the page's document or scene (section 4.9): no guest frames. |
| 6..7 | reserved | Must be 0; a reader refuses a stream that sets one. |

At most one of `FRAME_ONLY` and `PAGE_DATA` is set: a reader refuses a stream that sets both. A
stream with neither is an interactive page's full stream.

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
frame (both lengths), 64 MiB per stream (headers included) and 4 KiB for the route header's
target. It checks the kind, both lengths, the stream limit and the frame order (section 4.3) on
the header alone, before reading the payload, and it allocates for a payload only as its bytes
arrive.

| Kind | Name | Compressed | Payload |
|---|---|---|---|
| `0x01` | `ROUTE_HEADER` | no | route header (4.4) |
| `0x40` | `GUEST_MODULE` | no | the guest module that runs the page (4.7) |
| `0x41` | `GUEST_INPUT` | no | the page's input for that module (4.7) |
| `0x42` | `FIRST_FRAME_ZSTD` | zstd | the page's first frame, rendered by the server (4.8) |
| `0x43` | `DOCUMENT_ZSTD` | zstd | a document page's document, rendered by the server (4.9) |
| `0x44` | `SCENE_ZSTD` | zstd | a 3D page's scene, rendered by the server (4.9) |
| `0x45` | `GUEST_BYTES_ZSTD` | zstd | the bytes of the guest module the stream announced (4.7) |
| `0x7F` | `SERVER_ERROR` | no | server error (4.6) |

Kinds `0x02` to `0x05` are retired (section 5). Unknown kinds in `0x40..=0x7E` are optional
extensions: a reader that does not know one skips its payload (without buffering it; the limits
still apply) and it does not count in the frame order. Any other unknown kind (`0x00`,
`0x02..=0x3F`, `0x80..=0xFF`), the retired ones included, is an error. A change that an older
reader must not misread increments the protocol major.

A compressed payload is a zstd frame. A decompressor must stop at the declared uncompressed
length and treat more output, or less, as an error.

### 4.3 Frame order

An interactive page's full stream (no flag) is, in this order:

```text
GUEST_MODULE        at most once, first: the module that runs the page (4.7)
ROUTE_HEADER        exactly once (4.4)
FIRST_FRAME_ZSTD    at most once: the page's first frame (4.8)
GUEST_INPUT         exactly once after a GUEST_MODULE, never without one (4.7)
                    end, unless the GUEST_MODULE said the module's bytes follow:
GUEST_BYTES_ZSTD    exactly once then, and last (4.7)
```

So the client learns which module to fetch and compile before anything else, draws the page's
first frame before the module runs, and gets the module's bytes, when they come in the stream,
after everything the page shows first. A stream without a `GUEST_MODULE` is the route header and
at most a first frame: the server has no module for the page, and a client cannot run it.

A stream moves through these phases; a frame not allowed in the current phase is an error:

| Phase | Allowed next | Then |
|---|---|---|
| awaiting route header | `GUEST_MODULE` (a full stream only) | awaiting guest header |
| awaiting route header | `ROUTE_HEADER` | (`FRAME_ONLY`) awaiting frame; (`PAGE_DATA`) awaiting data; else unannounced |
| awaiting guest header | `ROUTE_HEADER` | awaiting guest input |
| awaiting guest input | `FIRST_FRAME_ZSTD` | guest framed |
| awaiting guest input, guest framed | `GUEST_INPUT` | awaiting guest bytes when the `GUEST_MODULE` said its bytes follow, else tail |
| awaiting guest bytes | `GUEST_BYTES_ZSTD` | tail |
| unannounced | `FIRST_FRAME_ZSTD` | tail |
| awaiting frame (`FRAME_ONLY`) | `FIRST_FRAME_ZSTD`, `DOCUMENT_ZSTD`, `SCENE_ZSTD` | tail |
| awaiting data (`PAGE_DATA`) | `DOCUMENT_ZSTD`, `SCENE_ZSTD` | tail |
| tail | nothing but ignorable kinds | |
| failed | nothing | |

`SERVER_ERROR` is allowed in every phase except failed, and moves to failed: it may replace any
frame, and nothing follows it. A stream may end only in tail, failed, unannounced or (`FRAME_ONLY`)
awaiting frame; ending anywhere else (or inside a frame) is a truncated stream. In particular a
stream that announced a module is truncated without its `GUEST_INPUT`, and one whose
announcement promised the module's bytes is truncated without them. The reference encoder
follows the same table, so a stream it writes is one its decoder reads.

### 4.4 Route header

```text
u32 len, UTF-8    target: the route pattern the request matched (/orders/{id})
u32               capability mask (section 9); unknown bits are an error
```

No bytes may follow. The target is at most the reader's name limit (4 KiB by default).

### 4.5 Retired kinds

Major 1 carried page source in its streams, and these kinds with it: `0x02`
(`CODE_BUNDLE_ZSTD`), `0x03` (`INITIAL_PROPS_POSTCARD`), `0x04` (`DEFERRED_CODE_ZSTD`) and
`0x05` (`STREAM_DELTA_POSTCARD`). A major 2 reader refuses them as unknown kinds (section 4.2);
section 5 lists everything else major 2 retired.

### 4.6 Server error

```text
u16               status, with HTTP meanings (500, 404, 503 ...)
[u8]              the rest of the payload: a UTF-8 message for the developer console
```

The reference server sends it for a page that does not exist or whose request is bad (then it is
the only frame, with the same HTTP status); for a loader that fails after the route header went
out (then it follows the route header, and the HTTP status was already `200`); for a page whose
input it cannot send (in place of the `GUEST_INPUT`); and for a document or scene page whose
render fails (then it is the only frame, `500`).

### 4.7 Guest page

A guest page is announced in two frames: the module first, so a client can fetch and compile
it while the rest of the stream arrives, and the page's input last, once the page's loader
produced it.

`GUEST_MODULE`:

```text
[u8; 32]          module: the BLAKE3 hash of the module's bytes (its address, section 3.4)
u32               size: the module's length in bytes
u32               contract: the guest contract level it speaks
u32               level: the view vocabulary level it needs
u32               flags (optional): bit 0 = the module's bytes follow in this stream, in a
                  GUEST_BYTES_ZSTD frame after the input; other bits are written 0 and ignored
```

The flags are written only when a bit is set: an announcement whose bytes do not follow is 44
bytes.

`GUEST_BYTES_ZSTD`: the module's bytes, zstd-compressed; its uncompressed length is `size`.

`GUEST_INPUT`:

```text
u32 len, [u8]     input: the start record's `input` for this page
```

All integers little-endian. Bytes after the last field of either frame are ignored, so later
fields can be added without a new major. For an rweb app `input` is a postcard
`PageInput { props, schemas }` (`docs/GUEST.md`, section 8): the props, the postcard bytes the
page's loader produced, and the schema hash (section 8) of each of the app's server functions,
which the page's calls carry.

The server sends `GUEST_MODULE` only in a full stream of a page whose route the module lists, as
the stream's first frame, before the route header: it knows the module from the route alone,
before the loader runs. It sends `GUEST_INPUT` once the loader has finished, after the first
frame. If it cannot send the input (it would be larger than a frame), it sends a
`SERVER_ERROR` (`500`) in its place, and the stream ends there.

**The module in the stream.** A client that runs guest modules lists, on each full load, those
of the page's origin it holds (`X-Rweb-Guests`, section 2: hash prefixes, at most 16). When the
page's module is not in the list, a server may put the module's bytes in the stream: the
announcement says they follow (flags bit 0) and `GUEST_BYTES_ZSTD` carries them as the stream's
last frame, after the input, so nothing the page shows first waits for them. The reference
server compresses the module once, when it starts, and sends it this way only when the
compressed bytes are at most its bound (`ServerConfig::module_in_stream_limit`, 256 KiB by
default); a larger module is announced only. It never sends the bytes to a client that did not
send the header, to one that listed the module, in a `FRAME_ONLY` or `PAGE_DATA` stream (so
never in a fetch ahead), or after a failure (the `SERVER_ERROR` ends the stream).

A page whose guest cannot run is not run (`docs/BROWSER.md`). A client that runs the module
checks `contract` and `level` against its own and `size` against its module limit as soon as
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
guest produces on its first render from the same route values and props. A client may draw it
at once, before it has fetched or compiled anything, and keep it until the guest takes over
(`docs/BROWSER.md`). The guest is complete without it: a reader may ignore it.

The reference server renders the page natively when the loader has produced the props: it calls
the page's render function once with the route values (as the client's page gets them: the
path's segments as they are, not percent-decoded) and the props, through the same producer a
guest uses. No task runs, no capability is granted (a page that asks for one gets an inert
handle), and nothing but the loader's result and the route values reaches the render. A render
that fails or panics sends no frame and the stream goes on; the server logs it once per route.

In a full stream the server sends it after the route header and before `GUEST_INPUT`
(section 4.3).

**Frame-only streams.** A page `GET` with `X-Rweb-Mode: frame` gets a stream with the
`FRAME_ONLY` flag: the route header, then the page's frame, if it has one, and nothing else: no
`GUEST_MODULE`, no `GUEST_INPUT`. An interactive page's
frame is its first frame; a document page's is its `DOCUMENT_ZSTD` and a 3D page's its
`SCENE_ZSTD` (section 4.9). A page whose render fails ends after the route header; a loader
that fails sends its `SERVER_ERROR` instead of the frame. The flag tells the server's logs and a reader that this is
not a load. Nothing with a side effect runs beyond the loader.

**Fetching ahead.** A client may ask for a page's frame-only stream before the user follows a
link to it, so that following it draws at once; such a request carries `X-Rweb-Purpose: ahead`
and otherwise what a navigation by that link would carry (the same cookies). Only frame-only
requests to the origin of the page shown are made this way; never a module or a server
function. A server may decline them all (for load, or because its loaders cost something):
it answers `503` before running the loader, and the client drops that quietly and loads the
page as usual when the link is followed. A served answer is the same stream a frame-only
request without the header gets. The client treats what it holds as a hint, never as the page:
the load that follows the click is made as always, and what it brings takes over.

### 4.9 Page data

A document page (one whose function returns `Document`) and a 3D page (one returning
`Scene3dDesc`) travel as their value: the server calls the page natively with its loader's
result, and the client draws what comes. A full load of such a page gets a stream with the
`PAGE_DATA` flag:

```text
ROUTE_HEADER      the route and the capabilities
DOCUMENT_ZSTD     or SCENE_ZSTD: the page's value
```

and nothing else: no guest frames. Nothing is sent before the loader has finished and the page
has rendered. A loader that fails gets a stream holding its `SERVER_ERROR` alone (no flag), and
so does a page whose render fails (a route value that does not parse as the page takes it, a
panic): `500`, with a generic message. A frame-only request for such a page gets its value in a
`FRAME_ONLY` stream (section 4.8).

`DOCUMENT_ZSTD` and `SCENE_ZSTD` are zstd frames whose decompressed bytes are the postcard
encoding of the SDK's `rweb::doc::Document` and `rweb::scene::Scene3dDesc` (the `rweb::data`
module encodes and decodes both). These two payloads are versioned with the protocol: a change
to either type that an older reader would misread increments the protocol major. They are not
part of the view vocabulary (`docs/VIEW.md`). A reader decodes them as hostile: the reference
reader bounds nesting at 192 levels and the number of values at the frame limit, and refuses
trailing bytes.

The size of each data frame is recorded as a first frame's is: raw and compressed, against the
same first-flight budget, and never enforced. A long document is not split.

## 5. Retired numbers

Protocol major 1 carried page source to clients, which interpreted it. Major 2 retired everything
that served that, and never gives any of these numbers or names another meaning:

| What | Retired |
|---|---|
| Frame kinds | `0x02` `CODE_BUNDLE_ZSTD`, `0x03` `INITIAL_PROPS_POSTCARD`, `0x04` `DEFERRED_CODE_ZSTD`, `0x05` `STREAM_DELTA_POSTCARD`: refused as unknown kinds |
| Stream flags | bit 0 `SYMBOL_SLICED`, bit 1 `HAS_DEFERRED_CODE`, bit 2 `LIVE_STREAM`, bit 3 `CODE_ONLY`: refused as reserved |
| Route header fields | the entry point and the module manifest (module names, item hashes, bundled flags) |
| Request headers | `X-Rweb-Cache` (the cache digest of items a client held) and `X-Rweb-Data` (the kinds of page a client drew from data): ignored |
| Request mode | `X-Rweb-Mode: code`: a `400` |
| Paths | `/_rweb/sym/<hash>` (an item's source): a `404` |
| Payloads | the code bundle, the cache digest (a 256-byte cuckoo filter) and the source-derived schema hash (context `rweb schema hash v1`) |
| `409` body | a code-only frame stream: now a short plain text (section 7) |

## 6. Another major

There is no compatibility between majors: a client reads only streams of its own major, and a
server writes only its own.

- **A client meets a stream of another major.** It refuses the stream at its header, before any
  frame, so nothing of the page is shown. An older major means the site's server is out of date
  (`VersionSkew::SiteOutOfDate`); a newer one that the client is (`ClientOutOfDate`). The client
  shows an error page saying which, in place of the page; the reference browser offers to try
  again only when it is the site. A tab whose last page was good keeps that page, with the error
  as its banner.
- **A major 1 client meets a major 2 server.** A major 1 reader refuses another major at the
  header too, so it shows its own error, never part of a major 2 stream.
- **A server.** It has no header to learn a client's major from; it answers every client with
  major 2. A page's HTML representation (section 3.2) needs no major: it is complete without
  scripting.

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
`200`. When the request's schema hash is not the server's current one, the page was loaded from
an older build: the server answers `409 Conflict` with a short plain-text body
(`the server function changed; load the page again`), its current hash in `X-Rweb-Schema`, and
nothing else. The answer carries no code. The client loads the page again, once per module: the
first stale answer of a module reloads the page (with a notice), and a second one, after that
reload, shows that the page is out of date instead of reloading again (`docs/GUEST.md`; the host
core's `stale_step` decides it, for the browser and the wasm shell alike).

Every response for a function that exists carries `X-Rweb-Schema` (the server's current hash)
and `X-Rweb-Idempotent` (`true` or `false`, as the function is declared). The server checks, in
this order, each failure ending the request:

| Check | Failure |
|---|---|
| method is `POST` | `405`, `Allow: POST` |
| the path names a function of the app | `404` |
| `Content-Type` is `application/x-rweb-rpc` (parameters ignored) | `415` |
| `X-Rweb-Schema` is present, once, and well formed | `400` |
| the schema hash is current (before any of the body is read) | `409`, as above |
| the body is within the server's limit (1 MiB by default), by `Content-Length` and as it streams | `413` |
| the body decodes as the argument tuple, within depth and value-count limits, with no bytes left over | `400`, a generic message |
| the function runs and its result encodes | `500`, a generic message (a panic too) |

Error bodies are short plain text; they never carry the function's error detail, which goes to
the server's log. A page gets each function's schema hash in its input (section 4.7) as a
`u64`; the header carries section 8's text form.

## 8. The schema hash

A 64-bit value that names one server function as one server build serves it. Clients never
compute it: a page gets the hash of each server function in its input, and sends it back with
each call. The reference server computes it, in one place (`rweb_server::build::schema_hash`),
as the first 8 bytes (as a little-endian `u64`) of a BLAKE3 hash in key-derivation mode with
context `rweb schema hash v2`, over:

```text
u64      the length of the function's name (section 7), little-endian
[u8]     the name
[u8; 32] the BLAKE3 hash of the guest module the server offers (32 zero bytes without one)
```

So every new guest module changes every hash: a page loaded before a deployment gets a `409` on
its next call and is loaded again, and a server restarted with the same module keeps its hashes.
The module's hash stands for the server's own build because the reference server refuses to
start with a module from another build of the app (section 3.4): a server whose app source
changed is given a module built from the changed source, and so a new hash for every function.
Another server may compute it otherwise; the protocol only requires that a hash changes whenever
a page loaded before might misread the function's arguments or result.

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
