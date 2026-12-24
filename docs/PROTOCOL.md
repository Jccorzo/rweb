# The rweb protocol

This document describes every byte and header a browser and an rweb server exchange, precisely
enough to write a second implementation. It is protocol major 2. The reference implementation is
the `rweb-protocol` crate; where this document and the crate disagree, that is a bug in one of
them.

The only code a client runs is WebAssembly: an interactive page is a guest module
(`docs/GUEST.md`) that the server names in the page's stream, and every other page travels as
data (a document or a 3D scene) that the client draws. An interactive page may also keep its
logic on the server (section 11): then no code of it reaches the client at all, only its first
frame, and the client sends the page's events up. No page source ever reaches a client.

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
case-insensitively (ASCII); parameters other than `q` are ignored, except `frames`, `level` and
`scene` on the frame stream's own media type (below), which never change what is picked. The highest non-zero quality
wins. On equal quality, the representation matched by the more specific range wins, then the
earlier of HTML, Markdown, frame stream. Several `Accept` headers are one list, joined with
`, `; one whose value is not visible ASCII (spaces and tabs allowed) leaves the request as if it
had none. A request without `Accept` gets HTML; a request that accepts none of the three gets
`406`.

Examples: `text/html,application/xhtml+xml,*/*;q=0.8` is HTML; `*/*` is HTML;
`text/markdown, */*` is Markdown; `application/x-rweb-frame` is the frame stream;
`text/*, text/html;q=0` is Markdown; `application/json` is `406`.

A client that does not want to decompress a stream's frames itself asks for them plain:
`Accept: application/x-rweb-frame;frames=plain`. The parameter is read from the one range that
gave the frame stream its quality, when that range names the type in full (never from `*/*` or
`application/*`); its name and its value compare case-insensitively (ASCII), of several the last
counts, and any other value is as none. Section 4.11 says what the stream is then.

A client says which level of the view vocabulary it reads (`docs/VIEW.md`, section 12) the same
way: `Accept: application/x-rweb-frame;level=7`, one to nine decimal digits, read where `frames` is
read; of several the last counts, and any other value is as none. A server that does not know the
parameter ignores it. Two things depend on it:

- A server sends a document page as content (section 4.12) only to a client whose level is 6 or
  more. To any other it sends what it always did (section 4.9).
- It may send the rows of a page's lists as uses of templates (`docs/VIEW.md`, section 20) only to a
  client whose level is 7 or more. To any other, and to one that names no level, they go node by node:
  in the page's first frame (section 4.8), and, when the server drives the page, in all that it sends
  as long as the page is open (section 11.1). The page is the same either way.

Everything else of a page's view frames is the same at every level, and an older reader draws the
fallback of what it does not know.

A client says the same way which version of the written form of a scene it reads (`docs/SCENE.md`):
`Accept: application/x-rweb-frame;level=7;scene=1`, a number as `level` is, read where it is read. A
server sends a `SCENE_DESC_ZSTD` or a `SCENE_DESC` (section 4.9) only to a client that said a version
of 1 or more, and no scene of a later version than that. What any other client gets is in section 4.9.
A server that does not know the parameter ignores it.

Every page response carries `Vary: Accept, X-Rweb-Mode, X-Rweb-Purpose, X-Rweb-Guests`: the
body depends on all four (the last three only for frame streams, which a server may decline
when fetched ahead, and which carry a guest module's bytes only to a client that lacks them). A
stream of plain frames (section 4.11) carries `Accept-Encoding` after them.

## 2. Request headers

| Header | On | Value |
|---|---|---|
| `X-Rweb-Mode` | page `GET` with the frame media type | `full` (or absent): the whole stream (section 4.3). `frame`: the route header and the page's first frame only (section 4.8); the stream has the `FRAME_ONLY` flag. Anything else is a `400`, `code` (a mode of major 1) included. |
| `X-Rweb-Schema` | RPC `POST` | The schema hash (section 8) the page got in its input for the function it calls: `0x` then exactly 16 hex digits. Written in uppercase; read in either case. |
| `X-Rweb-Purpose` | page `GET` with `X-Rweb-Mode: frame` (optional) | `ahead`: the client fetches the page before the user follows a link to it, and may never show it (section 4.8). On any other request, or with another value, it is a `400`. |
| `X-Rweb-Guests` | page `GET` with the frame media type (optional) | The guest modules of the page's origin the client holds (section 4.7): a comma-separated list of tokens, each the first 8 bytes of a module's BLAKE3 hash as 16 lowercase hex digits; an empty value is an empty list (the client runs guest modules and holds none of this origin's). A client sends it only if it runs guest modules, and lists at most 16. A server reads it leniently: a value longer than 1,024 bytes is ignored whole, as if absent; tokens are trimmed; a token that is not exactly 16 lowercase hex digits is ignored; only the first 16 tokens are read. Only a full load reads it. |
| `X-Rweb-Page` | events request and leave (section 11) | The page's token, as the `SERVER_PAGE` frame gave it. |
| `X-Rweb-Seq` | events request (section 11) | The request's number: decimal digits, from 1 to 4,294,967,295, no sign and no leading zero. |
| `X-Rweb-Leave` | leave (section 11) | `1`. |
| `X-Rweb-Wait` | held request (section 11.9) | The number of the client's last events request, written as `X-Rweb-Seq` is. |
| `X-Rweb-Taken` | held request, and an events request after one (section 11.9) | How many outputs the client has applied since its last events request: decimal digits, from 0 to 4,294,967,295, no sign and no leading zero. |

Each of these headers appears at most once; a repeated one, or one whose value is not visible
ASCII (spaces and tabs allowed), is a `400` (for `X-Rweb-Page`, a `403`: section 11.2). Header
names are case-insensitive; the crate's constants are lowercase (`x-rweb-mode`,
`x-rweb-schema`, `x-rweb-purpose`, `x-rweb-guests`, `x-rweb-page`, `x-rweb-seq`,
`x-rweb-leave`, `x-rweb-wait`, `x-rweb-taken`, and the response header `x-rweb-idempotent`).

`X-Rweb-Cache` and `X-Rweb-Data` are retired with major 1 (section 5): a server ignores them,
and they are never given another meaning.

## 3. Paths

Every path the protocol serves starts with `/_rweb/`. Routes of an app may not start with
`/_rweb/` or be `/_rweb`.

- `POST /_rweb/rpc/<segment>/<segment>/...`: a server function (section 7), its name's `::`
  written as `/`.
- `GET /_rweb/shell/<hash>/<name>` (and `HEAD`): a file of the wasm shell, when the server is
  configured with one (section 3.3).
- `GET /_rweb/guest/<hash>` (and `HEAD`): a guest module of the app, when the server was given
  any (section 3.4).
- `POST /_rweb/page`: the events of a page whose logic stays on the server, or word that it was
  left (section 11). The path names no page: the token is in a header, never in a URL.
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

When the server has a wasm shell (section 3.3) and something runs the interactive page, the
page loads the shell. What runs it is a guest module (section 3.4) that serves the page's route,
when the page's input encodes, or the server itself (section 11). The head, after the
`alternate` link, preloads the module and the shell and loads the shell's entry:

```html
<link rel="preload" href="/_rweb/guest/<module hash>" as="fetch" type="application/wasm" crossorigin>
<link rel="modulepreload" href="/_rweb/shell/<hash>/rweb_wasm_shell.js">
<link rel="preload" href="/_rweb/shell/<hash>/rweb_wasm_shell_bg.wasm" as="fetch" type="application/wasm" crossorigin>
<script type="module" src="/_rweb/shell/<hash>/boot.js"></script>
```

one `modulepreload` per other script of the shell and one `preload` per module of the shell,
then the entry `boot.js`: everything the shell loads, so none of it waits for a script to run.
A page the server drives has no module to preload; the rest is the same. The body ends with the
boot data:

```html
<script type="application/json" id="rweb-boot">{"route":"/orders/{id}/actions","capabilities":0,"frame":"<base64url>","guest":{"module":"<64 hex digits>","size":<bytes>,"contract":1,"level":2,"input":"<base64url>"}}</script>
```

- `route`: the page's route pattern (section 10), which the location's path must match;
- `capabilities`: the page's capability mask (section 9), what the shell grants the guest;
- `frame` (absent when the page has no first frame: its render failed, or it has no Rust body): the page's first frame, the one in `<main>`, as
  the view format's snapshot bytes (the payload of the `FIRST_FRAME_ZSTD` frame, section 4.8,
  uncompressed), so the shell can take the DOM over without rendering it. A request for HTML names no
  level of the view vocabulary, so this frame is one that a reader of any level takes;
- `guest`: the module (its BLAKE3 hash as 64 lowercase hex digits, its size in bytes, its
  contract and vocabulary levels, as in the `GUEST_MODULE` frame, section 4.7) and `input`, the
  page's guest input (the `GUEST_INPUT` frame's payload, section 4.7);
- `runs`: `"server"`, in place of `guest`, on a page the server drives. A page has exactly one
  of the two.

The HTML of a page the server drives makes no instance and names none: its first frame is
rendered as any page's, and the shell's loader asks for the page's frame stream (section 4.10), its
frames plain (section 4.11), which makes the instance and brings its token; the shell then follows
section 11. Nothing in the HTML asks for the stream (no preload, no hint): that would make an
instance for a visitor whose browser runs no script.

Byte strings are unpadded base64url. Strings in the JSON escape `<`, `>`, `&`, U+2028 and U+2029
as `\uXXXX`, so no value can close the element. The shell reads the page's module and input
from here. Module scripts run after the document is parsed, so the boot data is there when the
shell starts.

The HTML of a long document page is sent as its frame stream is (section 4.12): the head and the
first blocks are written to the connection before the rest is made. Such an answer has no
`Content-Length`.

Every other page has no script at all: documents, scenes, interactive pages that nothing runs,
error pages, and every page of a server without a shell.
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
any other request gets it as it is. A server that has no zstd compressor (the TypeScript one, on a
Node without zstd) does the same with `gzip` in its place, and `ETag: "<hash>.gz"`. A request whose `If-None-Match` lists the tag of the form it
would get (or `*`) gets `304` with no body. Another hash (an older build), a name not in the set, any
other spelling (uppercase hex, a trailing slash, `.` or `..` segments, percent escapes) and a
server without a shell are `404`. Other methods are `405` with `Allow: GET, HEAD`.

`crates/rweb-server/vectors/shell.json` has the addresses of a small shell's files, hashes of other
lengths, and the exact HTML of pages the server drives that load it (section 3.2); the tests of both
servers read it.

### 3.4 The guest module

An app may give its server a guest module at startup: its interactive pages compiled to
WebAssembly, following the guest contract (`docs/GUEST.md`). It may give several, each with some
of the pages; what follows holds for each of them, and a page has to do with the one that lists
its route. The server reads the module's
self-description (`docs/GUEST.md`, section 10) when it starts, refuses to start with a module
it cannot offer (no self-description, another contract level, a route the app does not have, a
document page, more than 16 MiB), and announces the module in the frame stream of each page
whose route the module lists (section 4.7), unless the server drives that page itself (section
11). The reference server does not start while an interactive page that runs as a guest has no
module serving it: no client could run that page. Nor does it start while two of its modules
serve one such page, nor with a module for such pages
that does not carry the identity of the app build its pages were
compiled from (the self-description's optional `build` field): its page code is not the
server's (`docs/SERVER.md`, section 2).

`GET /_rweb/guest/<hash>` serves the module's bytes, `<hash>` being their BLAKE3 hash as 64
lowercase hex digits, whichever of the server's modules that is. The response is `200` with `Content-Type: application/wasm`,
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
| 4 | `FRAME_ONLY` | The stream is a route header and at most the page's first frame, or its document, its scene or the first of its content (section 4.8): no guest frames. |
| 5 | `PAGE_DATA` | The stream is a route header and the page's document, scene (section 4.9) or content (section 4.12): no guest frames. |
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
| `0x46` | `SERVER_PAGE` | no | the page's logic stays on its server: its token (4.10) |
| `0x47` | `FIRST_FRAME` | no | what `FIRST_FRAME_ZSTD` carries, as it is (4.11) |
| `0x48` | `DOCUMENT` | no | what `DOCUMENT_ZSTD` carries, as it is (4.11) |
| `0x49` | `SCENE` | no | what `SCENE_ZSTD` carries, as it is (4.11) |
| `0x4A` | `CONTENT_ZSTD` | zstd | some of a document page's content, as view snapshots (4.12) |
| `0x4B` | `CONTENT` | no | what `CONTENT_ZSTD` carries, as it is (4.11) |
| `0x4C` | `CONTENT_END` | no | nothing: the content before it is all of the page (4.12) |
| `0x4D` | `SCENE_DESC_ZSTD` | zstd | a 3D page's scene, as any language writes it (4.9) |
| `0x4E` | `SCENE_DESC` | no | what `SCENE_DESC_ZSTD` carries, as it is (4.11) |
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
SERVER_PAGE         at most once, last: only after a FIRST_FRAME_ZSTD and never with a
                    GUEST_MODULE (4.10)
```

So the client learns which module to fetch and compile before anything else, draws the page's
first frame before the module runs, and gets the module's bytes, when they come in the stream,
after everything the page shows first. A stream without a `GUEST_MODULE` is the route header and
at most a first frame, and then, when the page's logic stays on its server, a `SERVER_PAGE`.
Without that frame nothing runs the page: it is a page without logic, and its first frame, if
it came, is all of it. A client shows that frame, says that it does not respond to input, and
knows so when the stream ends; without a first frame there is nothing to show, and it is an
error.

A stream moves through these phases; a frame not allowed in the current phase is an error:

| Phase | Allowed next | Then |
|---|---|---|
| awaiting route header | `GUEST_MODULE` (a full stream only) | awaiting guest header |
| awaiting route header | `ROUTE_HEADER` | (`FRAME_ONLY`) awaiting frame; (`PAGE_DATA`) awaiting data; else unannounced |
| awaiting guest header | `ROUTE_HEADER` | awaiting guest input |
| awaiting guest input | `FIRST_FRAME_ZSTD` | guest framed |
| awaiting guest input, guest framed | `GUEST_INPUT` | awaiting guest bytes when the `GUEST_MODULE` said its bytes follow, else tail |
| awaiting guest bytes | `GUEST_BYTES_ZSTD` | tail |
| unannounced | `FIRST_FRAME_ZSTD` | framed |
| framed | `SERVER_PAGE` | tail |
| awaiting frame (`FRAME_ONLY`) | `FIRST_FRAME_ZSTD`, `DOCUMENT_ZSTD`, `SCENE_ZSTD`, `SCENE_DESC_ZSTD` | tail |
| awaiting frame (`FRAME_ONLY`) | `CONTENT_ZSTD` | begun |
| begun | `CONTENT_END` | tail |
| awaiting data (`PAGE_DATA`) | `DOCUMENT_ZSTD`, `SCENE_ZSTD`, `SCENE_DESC_ZSTD` | tail |
| awaiting data (`PAGE_DATA`), growing | `CONTENT_ZSTD` | growing |
| growing | `CONTENT_END` | tail |
| tail | nothing but ignorable kinds | |
| failed | nothing | |

`FIRST_FRAME`, `DOCUMENT`, `SCENE`, `CONTENT` and `SCENE_DESC` are allowed where the compressed kind
that carries the same is, in its place, and lead where it leads.

`SERVER_ERROR` is allowed in every phase except failed, and moves to failed: it may replace any
frame, and nothing follows it. A stream may end only in tail, failed, unannounced, framed or
(`FRAME_ONLY`) awaiting frame or begun; ending anywhere else (or inside a frame) is a truncated stream. In particular a
stream that announced a module is truncated without its `GUEST_INPUT`, and one whose
announcement promised the module's bytes is truncated without them; and a page-data stream that
sent content is truncated without its `CONTENT_END`, however whole its last frame is. The reference encoder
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
u32               level: the view vocabulary level it needs, as it says itself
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
server compresses each module once, when it starts, and sends it this way only when the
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
guest produces on its first render from the same route values and props under a host of the level the
client named (section 1). A client may draw it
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
`SCENE_ZSTD` or `SCENE_DESC_ZSTD` (section 4.9), or, for a client that takes content, the first `CONTENT_ZSTD` of a
document page, with a `CONTENT_END` after it when that is all of it (section 4.12). A page whose render fails ends after the route header; a loader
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
DOCUMENT_ZSTD     or SCENE_ZSTD, or SCENE_DESC_ZSTD: the page's value
```

and nothing else: no guest frames. A document page sends its content instead (section 4.12) to a
client that says it reads it (section 1). Nothing is sent before the loader has finished and the page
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

A scene has a second form, `SCENE_DESC_ZSTD`, for a client that says it reads it (section 1): a zstd
frame whose decompressed bytes are the scene as `docs/SCENE.md` describes it. It is no SDK's encoding,
so a server in any language can write it, and it has a version and limits of its own. It says the
same page: a stream carries one of the two, never both. A scene that has no such form (one past its
limits, say, or with a number or an address it does not allow) goes to every client as a
`SCENE_ZSTD`, from a server that can write one.

**A server in another language** writes the scene in this second form alone. `SCENE_ZSTD` it need not
write: a client that does not say it reads the second form gets a page that says in words what the scene
shows, as any page of that server's that is read: its content (section 4.12), one first frame when the
client is older still, HTML and Markdown.

The size of each data frame is recorded as a first frame's is: raw and compressed, against the
same first-flight budget, and never enforced. A document sent as its value is not split, however
long.

**When `DOCUMENT_ZSTD` and `SCENE_ZSTD` can be retired.** Two readers still need each. One is a
client that does not say it reads the newer form: every client from before content frames names no
level of 6 or more, and every client from before the written form of a scene names no version of it.
The other is any client, for a value the newer form does not hold: a document that is past what a
reader takes as content (section 4.12), a scene that `docs/SCENE.md` refuses. The two kinds, and
their plain twins, can go when both have: with the next protocol major, whose clients all read both
forms, once a server answers such a value with an error, or splits the document over pages and mends
the scene. Until then a server sends them and a reader reads them. Retiring them takes the postcard
encodings of `Document` and `Scene3dDesc` out of the protocol, the last page values that only one
language writes.

### 4.10 Server-driven page

`SERVER_PAGE` says that the page's logic stays on its server, and names the page's instance
there:

```text
u32 len, [u8]     token: 1 to 128 ASCII letters, digits, `-` and `_`
u8                flags: bit 0 = busy: the page's work went on after the first frame, it made
                  requests, or it watches (section 11.9): the client sends an events request at
                  once (section 11.2). The other bits are reserved: a reader refuses a payload
                  that sets one
```

Bytes after the flags are ignored, so later fields can be added without a new major. The token
is the only name of the instance: opaque to the client, which sends it back as it came, and
never to be logged or put in a URL. A server makes it from at least 128 bits of the operating
system's randomness (the reference server: 256 bits, as 43 characters of unpadded base64url).
The stream that carries it is one client's alone: a server should send it with
`Cache-Control: no-store`, so that no cache between them keeps it.

The full stream of such a page is the route header, the first frame, then this frame; nothing
in it names a module. The first frame is the first output of the instance (unlike an ordinary
first frame, which is a render of its own), so it is not optional: if the page cannot be
started, a `SERVER_ERROR` comes in its place. The status is the loader's or, when a loader or a
server function refused the user, `403`; `503` when the server holds as many pages as it may;
`500` otherwise.

The kind is in the extension range. A client that does not know it skips it, and shows the first
frame as a page without logic, as it does any page that came without a module. A `FRAME_ONLY`
stream of such a page is what it is for any interactive page: the route header and a first
frame, no token, and no instance is made.

### 4.11 Plain frames

A client that asked for plain frames (`frames=plain`, section 1) gets a stream with no compressed
payload in it: the page's first frame comes in a `FIRST_FRAME`, a document or a scene in a
`DOCUMENT`, a `SCENE` or a `SCENE_DESC`, its content in `CONTENT` frames, each holding exactly the bytes its compressed twin decompresses to, and a
guest module's bytes never come in the stream (`X-Rweb-Guests` is checked and otherwise ignored):
the module is at its address, section 3.4. Nothing else of the stream differs. A server sends the
five kinds only to a client that asked: one that did not know them would skip them.

What is worth compressing is compressed by HTTP instead, for the client's HTTP to undo: a server
may give the answer a `Content-Encoding` the request's `Accept-Encoding` takes, as long as that
holds nothing back (what is ready of the stream goes out so that the client can decode all of it
before any more comes) and needs a window of at most 8 MiB. The reference servers offer `zstd`,
each part of the stream they send being whole zstd frames of its own (RFC 8878: the frames'
contents, one after the other, are the content); the TypeScript one offers `gzip` too, on a Node
without zstd. The answer's `Vary` names `Accept-Encoding`, coded or not.

A server that does not know the parameter ignores it, and its stream holds the compressed kinds.
A client that asked for plain frames because it can read no other must be ready for that: it does
not show such a page, and when the stream names an instance (section 4.10) it tells the server that
it leaves it, as it would on leaving the page. The wasm shell then keeps the page the HTML showed,
with a notice that it could not start.

### 4.12 Content

A document page is something to read: it has no state, no events and no code. To a client that
reads the elements of a text (section 1) it travels as view trees, in as many frames as it takes:

```text
ROUTE_HEADER      the route and the capabilities
CONTENT_ZSTD      the article itself, and its first blocks (docs/VIEW.md, section 19)
CONTENT_ZSTD      more blocks, which follow those; any number of these
CONTENT_END       that was all
```

Any language can write it: `docs/VIEW.md` says what the tree holds (section 19), and nothing in it
is the encoding of one SDK's type. The kinds say that the page is content: no module comes, no
instance is made on the server, and a client draws the page with what it draws texts with, not as an
interactive page.

**A frame's payload** is one or more view snapshot batches, each after its length in bytes (unsigned
LEB128, as in `docs/VIEW.md`), to the payload's end. Each is a tree of its own whose root is an
`article`. The first of the first frame is the page's article: its properties (the title) are the
page's, and it may be empty. Every other holds at least one block, and what its article itself says
is not read. The page is the blocks of all of them, one after another. The reference servers write
the page's article without a block, and then one article for each block:

```text
ROUTE_HEADER
CONTENT_ZSTD      article (title)  |  article: heading  |  article: paragraph
CONTENT_ZSTD      article: paragraph  |  article: table  |  article: paragraph
CONTENT_END
```

So the nodes of a block have the same numbers wherever the block is, and nothing in one frame says a
number that depends on another. That is what makes a long text small: two paragraphs differ by their
words, and not by a number in each of their records, which no compressor finds twice.

**The first frame** holds the article and as many whole blocks as fit in the first flight, so that a
client draws a screen of the page from what arrives before it could have asked for more. A server
writes it to the connection before it waits for, or works on, the rest. The reference servers keep
its payload under the first-flight budget less room for the headers; one block that takes more than
that goes alone, whole: a page is only ever cut between two blocks. **Each frame after it** holds at
least one block. Each is compressed by itself, so a reader never needs an earlier one to open it, and
the larger it is the less that costs; and the more of the page a reader has, the longer it can do
without the next. So the reference servers put about 64 KiB of view bytes in the second frame and in
each later one twice as many as in the one before, up to 256 KiB. A frame after the first, or a batch
after the first, with no block in it is an error, and so is a batch whose root is no `article`.

**A client draws** when it has to wait for the next frame. What is there already it may take in one
turn, however many frames it came in, with a bound on how much, so that it stays responsive.

**The end** is said, not inferred: a stream that ends without its `CONTENT_END` was cut short. A
client keeps what it has of such a page on screen, says that the rest is missing, and offers to load
it again. So it does when a frame is refused or the stream ends in a `SERVER_ERROR`.

A `FRAME_ONLY` stream holds the first frame only, and then a `CONTENT_END` if that is all of the
page. Without it the client knows that there is more, and the full load brings it.

A reader decodes every frame as hostile, the hundredth as the first. The whole page is held to the
limits of a content tree (`docs/VIEW.md`, section 4), whatever number of frames it came in, and to
the stream limit (section 4.2), so a stream that never ends ends there. No batch of it declares a
template. A server checks its document against the same limits before it sends a byte; one that is
past them goes as its value (section 4.9), or, from a server that has no such value to send, is
refused with a `SERVER_ERROR`.

**A server in another language** sends an older client the page as an interactive page without logic
(section 4.3): one `FIRST_FRAME_ZSTD` with the whole tree, which an older reader draws by the
fallbacks. `DOCUMENT_ZSTD` it need not write.

The size of the first frame is recorded as a first frame's is (section 4.8), against the same
budget.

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
`200`. When the request's schema hash is not a current one (section 8), the page was loaded from
an older build: the server answers `409 Conflict` with a short plain-text body
(`the server function changed; load the page again`), its current hash in `X-Rweb-Schema`, and
nothing else. The answer carries no code. The client loads the page again, once per module: the
first stale answer of a module reloads the page (with a notice), and a second one, after that
reload, shows that the page is out of date instead of reloading again (`docs/GUEST.md`; the host
core's `stale_step` decides it, for the browser and the wasm shell alike).

Every response for a function that exists carries `X-Rweb-Schema` (the call's own hash when it is
current, else the server's)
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
[u8; 32] the BLAKE3 hash of the guest module that runs the calling page (32 zero bytes on a
         server without one)
```

So a new guest module changes every hash its pages call with: a page loaded before the
deployment gets a `409` on its next call and is loaded again, and a server restarted with the
same module keeps its hashes. A server with several modules has one current hash of a function
for each that runs a page and takes a call with any of them, so the pages of a module that did not
change are not loaded again for one that did; a `409` from it names the hash of the first of these
modules it was given. A module that runs no page, because the server drives all of its pages, was
not checked against the server's build, and a call with its hash is stale.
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

## 11. Server-driven pages

A server-driven page is a guest page whose instance runs on the server. It speaks the
guest contract's records (`docs/GUEST.md`): the input records go up as the body of a `POST`,
the output records come down in its answer. What the page is started with, what it may ask for
and what a batch holds are the guest contract's, and a client checks everything that comes down
as it checks a guest's output. This section is all a server in another language needs beyond
sections 1 to 4, `docs/GUEST.md` and `docs/VIEW.md`.

### 11.1 The first frame

The server runs the page's loader, makes an instance of the page and starts it, as a host starts
a guest: with a start record holding the route pattern, the path, the route values, the origin,
the capabilities the page asks for, the loader's result, and the level of the view vocabulary that the
client named in the `Accept` of this `GET` (section 1; 0 when it named none). The start's output must hold a
snapshot. That snapshot is the page's first frame; the stream carries it and the instance's token
(section 4.10). If the start also made requests, they are kept for the first answer and the token
is sent with `busy`.

A server that learns that this stream was given up before it named the page (its connection was
gone while the page started, say) ends the instance at once: nobody has its token. A client that
has read the `SERVER_PAGE` frame has the page, whether or not it reads on to the stream's end, and
a request for the page says that somebody has it. What the server does not learn of, because the
last bytes were lost after it wrote them, expires like any page nobody asks for.

The capabilities in the start record are those the page asks for. The server cannot know what the
client grants: the client keeps its own grants, and carries out only what it granted.

The level is the instance's as long as it lives: everything it sends is for a reader of that level,
the first frame, the answers of sections 11.2 and 11.9 and every snapshot among them. No later request
says it again, and what one says in `Accept` changes nothing.

### 11.2 An events request

```text
POST /_rweb/page HTTP/1.1
Host: shop.example
Origin: https://shop.example
Cookie: session=...
Content-Type: application/x-rweb-input
X-Rweb-Page: 3q2-7wAAAAA...
X-Rweb-Seq: 1

<input records>
```

The body is what a host hands a guest in one input call: any number of `events`, `response` and
`resync` records (`docs/GUEST.md`, section 2), in order, or nothing. A `start` record is an
error. The request carries the page's cookies as a same-site request does.

The client sends at most one request at a time. What the user does meanwhile waits in the page's
bounded queue and goes up together in the next request, in order. A newer value of a text input
takes the place of the one that waits, as the rows a long list needs do, and when 64 records wait
(by default) a click, a change or a submit does nothing (`docs/VIEW.md`, section 14). A client may
put each event in an `events` record of its own, or several in one: they mean the same. The first
request is number 1, and each new one is one more.

A request's body is at most 1,048,640 bytes: one `submit` of the largest size
(`max_submit_bytes`, `docs/VIEW.md`, section 4) and 64 bytes for the records around it. A server
takes a body that large; the client sends no larger one, and what does not fit goes, in order,
with the next request. A form over the submit's own limit is refused in the browser, with the
form's error, and nothing of it is sent. An answer to one of the page's requests that no body
could hold goes up as a failed one.

A server takes at least 2,048 events in one request, in however many records they come, and the
client sends no more in one: the rest goes, in order, with the requests after it. A page
started again (section 11.6) can bring a report of every control of the largest form at once
(`max_form_controls`, 1,024), and the rest is room for what the user did meanwhile. A server that
takes no more than it must ends the instance at more, as at a body over its limit. Neither typing
nor scrolling fills that room, however long an answer takes: of the `value`s of one input that
wait, and of the `viewport`s of one long list, the client sends only the newest (`docs/VIEW.md`,
section 14, "What waits to be sent"). The server holds the events of a request to the same table
before it runs a handler, so a client that sends them all costs the page no more.

The server checks, in this order; each failure is a short plain text and changes nothing:

| Check | Failure |
|---|---|
| method is `POST` | `405`, `Allow: POST` |
| `X-Rweb-Page` is present, once, and is a token | `403` |
| the request comes from a page of the same origin: `Origin` is present and its host and port are the request's `Host`; `Sec-Fetch-Site`, if present, is `same-origin` | `403` |
| `X-Rweb-Seq` is present, once, and well formed | `400` |
| `Content-Type` is `application/x-rweb-input` (parameters ignored) | `415` |
| the body arrives whole | `400` |
| the server has an instance of that token | `410` |
| the page was loaded from the same host: `Origin`'s host and port are the `Host` of that load too | `403` |
| the number is not older than the last applied | `409` |

Hosts compare in one way, in the origin check and in the check of the page's host: without case, and
a port that `Origin` or a `Host` does not write is the default of the origin's scheme.
`https://shop.example` is of `shop.example` and of `shop.example:443`, so a page loaded from one of
the two takes requests that name the other. An `Origin` of `null`, or of a scheme other than `http`
and `https`, is of no host.

Otherwise the answer is `200`, `Content-Type: application/x-rweb-output`,
`Cache-Control: no-store`, and its body is an answer (section 11.3). A request that breaks the
exchange (a number ahead of the next, a body over the server's limit, more events than it takes,
records or events that do not decode, a `start` record) also gets a `200`, whose one record says
the instance ended: such a client has lost track of the page, and going on would show it something
else than what it did.

What a number means, when the last applied one is `n`:

| Number | Meaning |
|---|---|
| `n + 1` | The next request: the body is applied, once. |
| `n` (and not 0) | A retry of a request whose answer was lost: the body is not applied again. The answer is a snapshot of the page as it is now, with every request of the page still waiting for the client's answer. |
| less than `n` | An older request: `409`, nothing changes. |
| more than `n + 1` | The instance ends. |

If an answer is still open when a request for the same instance comes, the client gave that
answer up: the server drops it.

**Authority.** The server checks the user on every events request, not only on the load: loaders
and server functions the page calls while it handles a request see that request's headers and
cookies. When one refuses the user, the instance ends, and the answer says so.

### 11.3 The answer

The body is a sequence of records in the form of `docs/VIEW.md`: `tag, length, payload`, each
number an unsigned LEB128 integer in its shortest form.

| Tag | Name | Payload |
|---|---|---|
| 2 | `output` | One call's output, as a guest hands it over (`docs/GUEST.md`, section 3): at most one batch, then requests, then log lines. |
| 4 | `end` | An integer: 0 `quiet` (nothing of the page runs) or 1 `busy` (the page's work goes on). The answer is over; the page lives on. |
| 5 | `watching` | None. The page draws by itself when something changes on the server (section 11.9). It comes just before `end`. |
| 6 | `ended` | An integer (below), then a message in UTF-8 to the end. The instance is gone. |

An answer is any number of `output` records, then exactly one `end` (with a `watching` before it, if
the page does) or `ended`, and nothing after it. An odd tag a reader does not know is skipped; an
even one is an error. An answer that stops before its last record was cut short.

The server writes each output as the page makes it, and keeps the answer open while the page's
own tasks work (a server function awaiting a database, say; a task that waits for the client's
answer to a request does not count). It ends the answer with `quiet` once nothing runs, or with
`busy` after a time bound (3 seconds in the reference server) or a number of outputs (64). What
the page draws while no answer is open is kept, within a bound, and goes first in the next.
A page that ends while no answer is open has nobody to tell: its server may keep why, and say it
with an `ended` in answer to the next request, or forget the instance, whose next request then
gets `410`.

The client applies each output as it arrives. After `quiet` it sends nothing until it has input.
After `busy` it sends the next request at once, with whatever is queued or with an empty body. So
nothing comes down that no request asked for. For a page that changes on the server without an event
the client leaves a request there that asks for just that (section 11.9); one that does not know of
it shows the change at its next request.

The kinds of `ended`; one a client does not know is shown as 0:

| Kind | Why |
|---|---|
| 0 `failed` | The page's code gave up or panicked, or its output broke the contract. |
| 1 `refused` | A loader or a server function refuses the user now; the message is its own. |
| 2 `broken` | The request broke the exchange's rules (section 11.2). |
| 3 `evicted` | The server ended it to stay within its bounds. |

The message of `failed` says that the page failed and nothing of how: an error's text can name what
is behind the server, and whoever has the page reads it. What failed goes to the server's log. The
same holds for the `SERVER_ERROR` in place of the first frame of a page that cannot be started
(section 4.10). Only what the page's own code says to the user, a refusal, goes down in its words.

### 11.4 Requests of the page

Commands in an `output` (`docs/GUEST.md`, section 4) go to the client, which carries them out or
refuses them by its grants, and sends the answer up as a `response` record in its next request.
Calls to the app's own server functions never go down: the server runs them in place.

A client keeps the highest request number it has seen and drops any request at or below it, so a
request that a retry's answer brings again is carried out once.

### 11.5 A lost answer

An answer is lost when the connection fails, when it is cut short, when its status is `5xx`, or
when the client has waited for it longer than its bound (30 seconds by default). The wait begins
with sending the request, and again once the client has shown an output that draws or asks for
something, so what an answer takes to show does not count. The client then sends the same request
again, once: the same number and the same body. A server that applied it answers with a snapshot, and
one that never got it applies it now; either way the page is as if the answer had come. If the second
answer is lost too, the page stops: its last frame stays, not interactive, with a notice.

### 11.6 The end of an instance

`410` is the one status for a token the server does not know: the instance expired, was evicted,
ended, was lost in a restart, or never existed; the answer does not say which. A server that
drives no page (it did before it was started again, say) makes the same checks and knows no
token, so it answers `410` too. The client loads
the page again, once per navigation, and says that the page was started again. If it gets `410`
again in the same navigation, the page stays as it is, not interactive, with a notice, and
nothing reloads by itself. This is the rule of a stale module (section 7), decided by the same
function.

In the rweb browser what the user entered is not lost with the instance. Until the fresh page's
first frame is there the last frame of the old one stays, and takes what the user does. Then the
values the user changed move to the fresh page's controls, by form, kind and name
(`docs/VIEW.md`, section 14, "A page started again"), and the client's next request reports them.
If the page cannot be loaded, the last frame stays with them, not interactive, and says so. The
wasm shell loads a new document instead, and carries the same values over by the same rule
(`docs/WEB.md`). In both, whatever was in the request that got the `410` is not sent again.

A client that leaves a page whose instance is alive says so, best effort, and does not wait for
the answer:

```text
POST /_rweb/page HTTP/1.1
Host: shop.example
Origin: https://shop.example
X-Rweb-Page: 3q2-7wAAAAA...
X-Rweb-Leave: 1
```

It has no number and no body, and passes the same checks of method, token, origin and host. The
instance ends: `204`, or `410` when there was none. The header's one value is `1`; a request with
another is malformed (`400`).

### 11.7 What a server implements

- the frame of section 4.10 after a first frame that is the instance's own first output;
- if it sends templates at all, templates only from an instance whose client named a level of 7 or
  more (section 11.1);
- a table of instances with a bound, an idle expiry, and tokens that cannot be guessed;
- the checks of section 11.2 in their order, and the four meanings of a number;
- the answer's three records, an answer that ends in bounded time, and a snapshot with every
  waiting request for a retry or a `resync` record;
- `410` for every token it does not know, and the leave;
- what section 11.8 says of controls, if any page has one;
- the held request of section 11.9, if any page changes without an event;
- the guest contract's output rules: numbers of requests that only grow, one batch per output,
  a snapshot first.

[`SERVER_DRIVEN.md`](SERVER_DRIVEN.md) takes one through it, with the bytes of an exchange and
the choices this section leaves. It needs neither WebAssembly nor server functions over HTTP. In an
ordinary browser the wasm shell is the client of this section, by the same rules as the rweb
browser, on a page whose HTML loads it; without a shell such a page is its HTML first frame, not
interactive (section 3.2). Not in the protocol: anything the server sends without a request. A server
whose pages never change by themselves can leave section 11.9 out: it never says `watching`, and no
client then holds a request.

### 11.8 Forms: what a server does with edit counts

The user owns what they type (`docs/VIEW.md`, section 14), and a server hears of it one answer
late. The client decides whether a write of the server applies, from one number the server hands
back. For that to work, a server does the following, in any language. "The tree" is what the
server's batches so far have built: what it compares its next render with.

1. **Keep a count for every control**, 0 when its node is created. A node that is created again
   (another id) starts at 0.
2. **Take every report the page hears of into the tree, in order, before the page's code sees it**,
   but for one that comes too late (8). A `value`, a `change`, and each field of a `submit` carry a
   control's node, its count and its value. If the count is higher than the one kept, the tree's
   value becomes the reported one (`text`, `checked` or `value`) and the count kept becomes the
   reported one. If it is not higher, the report changes nothing in the tree. A count may rise by
   more than one from one report to the next.

   **An equal count with another value** is no mistake: the client dropped what the page wrote (5),
   and the control still shows what the report says. The tree keeps what the page wrote, and the
   page's code hears the reported value. **A lower count** comes from no client that keeps to this
   document: a `value` or `change` with one is not taken (8), and for a field of a `submit` with one
   the page's code hears what the tree holds.

   **A report no handler of the page hears of** stays out of the tree, its value and its count: a
   checkbox nobody listens to, or the fields of a form nobody submits to. The page was not told, so
   what the user did there is theirs alone. In the tree it would be undone: the page goes on
   describing the value it had, and that would go down as a write based on the count just reported,
   which the client applies. What the page's form hears of such a control comes with the `submit`.
3. **Say in the next batch what was taken.** The client's copy of the tree is only what the batches
   make it: it does not take the user's text by itself. So the next batch, whatever it is sent
   for, starts by writing each value taken since the last one, with `edits` set to its count.
4. **Then write a value only where the page's differs from the tree's**, with the control's `edits`
   at the count kept. A page that keeps what the user typed therefore writes nothing more; one
   that changes it writes the new value, based on that count. The count never goes down and is
   never above what the client reported: either refuses the whole batch.
5. **Do not look for the outcome.** The client drops a write the user typed past, or into an input
   they are in, and does not say so. The tree still holds what was written. The next report says
   what the control shows.
6. **Never hold a value back or send it twice** to make it stick. A page that wants to rewrite what
   the user typed does so in answer to a report of an input that reports `done`: the user has left
   it.
7. **A snapshot is writes too.** A snapshot for a retry or a `resync` carries every control's value
   and its `edits` as the tree has them, with the same node ids. It takes nothing back from the
   user, and needs no other care.
8. **Ignore an event that comes too late**: one whose node is gone, or that the page's view as it
   is does not take, raced a patch (`docs/GUEST.md`, section 2). The events after it still count.
9. **A `submit` is one event.** It carries every named control's value at that moment, so its
   handler reads the values from it, not from earlier reports. Apply it once for its request number
   (section 11.2): a retry is answered with a snapshot and runs nothing. A second click before the
   button was drawn `pending` is a second submit, in the same request or the next, and a server
   need not have drawn between them: a page that must act once draws its button `pending` while it
   works, and checks its own state too. What the handler reads is each named control the form has in
   the tree, in the tree's order and under the name it has there, with the value the submit gives
   for its node. For a control the submit leaves out, or gives a value it cannot hold, it is the
   value in the tree. A field of any other node is dropped.
10. **Check it.** `max_length`, `required` and the options of a choice are shown by the client and
    promised by no one. The first and the last are the view's own, and checked before the page's code
    hears a value (8, 9); `required`, and what a value means, are for the page's code to check. Bound
    what a submit may hold, and check the user's authority on the request that carries it (section
    11.2, "Authority"): a function that refuses the user ends the instance.

What a page declares for the browser to carry out (`docs/VIEW.md`, section 17) comes as these events
and is taken by the same rules. A key pressed in the page is a `click` of its node (or, where a click
on that node is a `change` or a `submit`, that). The `value` of an input with a quiet time is a
`value`, sent later. A disclosure is a control with a count: opened or closed by the user it is a
`change`, which is taken only while the disclosure has a `report`. With none the server hears
nothing, and what it writes to `checked` after the user has opened or closed it changes nothing in
the client. A dialog, popover or menu (section 18 there) is what a disclosure toggles, so the same is
true of it, however it was closed.

A page started again (section 11.6) needs nothing of its own from the server: its first request
brings a `value` or `change` for each control that kept the user's value, with a count above 0,
and step 2 takes them. Inputs that report with the form are not reported then; their values come
with the `submit`.

**A long list's `viewport` needs none of this.** It carries no count and nothing of the user's: it
says which rows the page should hold (`docs/VIEW.md`, section 16). A server takes it by the rule
of 8, checked against the list in the tree: a range the list does not have now, or cannot have,
runs nothing and is no error, and the client asks again once it draws the list as it is.

### 11.9 Changes that no event asked for

A page may watch something on its server: the state of an order, a queue, what another user
writes. When that changes the page draws, and the client shows it without the user having done
anything. The server says that a page watches; the client then leaves one request with the
server, which holds it until the page has drawn. It is an ordinary `POST` and an ordinary answer:
nothing here needs more than HTTP/1.1.

**The page watches.** The record `watching` (tag 5, section 11.3) just before an answer's `end`
says that the page draws by itself when something changes on the server. Each answer says it for as
long as it holds, and one without it says that the page watches no longer. A page may watch while
its work goes on: then the answer has the record, and its `end` is `busy`. A page that watches from
its start has `busy` in its `SERVER_PAGE` frame (section 4.10), so that the client asks at once, and
that answer says the rest.

The tag is odd: a client that does not know it skips it, and shows what changed at its next
request.

**A held request:**

```text
POST /_rweb/page HTTP/1.1
Host: shop.example
Origin: https://shop.example
Cookie: session=...
X-Rweb-Page: 3q2-7wAAAAA...
X-Rweb-Wait: 7
X-Rweb-Taken: 1
```

`X-Rweb-Wait` is the number of the client's last events request. `X-Rweb-Taken` is how many outputs
the client has applied since it sent that request, in the answer to it and in every held answer
after it. Together they are the client's place in the one sequence of the page's outputs. The
request has no body.

The client sends one when the last answer said `watching`, that answer is over, nothing waits to go
up, and the page is shown. It is a request like any other in that the client has at most one open.

The server makes the checks of section 11.2 in the same order, but for two: in place of the one of
`X-Rweb-Seq`, `X-Rweb-Wait` and `X-Rweb-Taken` are each present, once and well formed, and there is
no `X-Rweb-Seq` (`400`); and there is no check of the type or the body. What the number means, when
the last applied events request is `n`:

| `X-Rweb-Wait` | Meaning |
|---|---|
| `n` (and not 0) | The request is held. |
| less than `n` | It was overtaken by an events request on its way: `409`, nothing changes. |
| more than `n` | The instance ends (`broken`), as for an events request ahead of the next. |

**The held answer** is an answer of section 11.3, whose status and headers the server sends as soon
as it holds the request:

1. The server compares `X-Rweb-Taken` with the number of outputs it has put into answers since
   request `n`. If they differ, something was lost on its way, and the first output is a snapshot,
   with every request of the page still waiting for the client's answer, as for a retry; the server
   goes on counting from the client's number. If they are the same, what the page drew while no
   answer was open goes first.
2. The answer ends once an output is in it and nothing of the page runs. It ends at once when the
   page neither watches nor works, and in any case within 25 seconds, with or without an output:
   sooner than a client gives it up (section 11.5). An output is written when the page makes it, not
   at the end.
3. After its `end`, the client holds the next request at once if the answer said `watching` or
   `busy`.

**One order.** Whatever request comes for an instance, an answer still open for it is over: its body
ends there, with no last record. A client that has something to send does not wait for the held
answer. It gives it up, applies nothing more of it, and sends its events request with one header
more: `X-Rweb-Taken`, its place before this request. The server compares as in 1. If the numbers
differ, an output was on its way when the client gave the answer up; the body is applied all the
same, once, and the answer holds a snapshot in place of a patch against a tree the client does not
have. An events request without the header is one of a client that has held nothing since its last
events request, and there is nothing to compare; one with a malformed value is a `400`. Applying an
events request, and answering a retry, start the count at 0 again. So every output has one place,
and a client applies it there or never.

Reading the rest of an answer given up, and dropping it, keeps the connection for the next request.

**A held answer that is lost** (section 11.5) took nothing with it that the client sent. The client
asks again from its place: at once the first time, then after pauses that grow to 30 seconds, for as
long as the page is shown; the page stays interactive, and an event goes up at once in a request of
its own. What it missed comes as a snapshot, by the rule above. `410`, `403` and `ended` mean what
they do for an events request. After any other `4xx` the client holds no request until an answer to
an events request says `watching` again.

**Bounds.** A server keeps what a page draws while no answer is open within a number of outputs (64
in the reference server) and of bytes. Past either it drops all of it and owes the client a
snapshot, which is then the first output of the next answer, whatever request asks for it. It lets a
page draw of its own accord only so often (every 50 milliseconds in the reference server): what
changes faster than that is drawn once, as it is by then. An instance whose request is held is not
idle; one whose client asks no more is, and expires. Each page that is shown and watches keeps one
connection open.

**A page that is not shown**, such as one in a background tab, sends no new held request; one that
is open runs to its end. The client asks again as soon as the page is shown, and gets what waited or
a snapshot. If the instance expired in the meantime it gets `410` (section 11.6). A client that
leaves the page gives up its held request and sends the leave.

**What the browser owns stays the browser's.** An output that comes in a held answer is applied by
the rules of any other: edit counts (section 11.8) decide about controls the user has touched, and
nothing in it opens, closes, scrolls or reports what `docs/VIEW.md` leaves to the client.
