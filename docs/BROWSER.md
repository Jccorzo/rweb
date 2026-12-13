# The desktop browser

`apps/rweb-browser` is a desktop browser for rweb sites, on GPUI. Each browser tab drives one
runtime tab (`Runtime::open_tree_tab`, see `RUNTIME.md`): the browser translates the runtime's
`View<TreeElement>` itself, draws documents with `rweb-flow`'s `DocumentFlow` and scenes with
`rweb-3d`'s `Scene3dView`, and runs page tasks on GPUI's foreground executor. Network I/O runs
on one background thread. A page a server answers with HTML instead goes to the HTML fallback
(see [HTML pages](#html-pages)).

The crate builds in two layers:

- Without features (the workspace's minimum Rust): the model. Addresses, the URL bar, history,
  tabs, prompts and pills, find, devtools snapshots, the network thread, the command line, and
  which engine shows a page. Its tests (`tests/controller.rs` against a scripted server,
  `tests/example.rs` against the orders example, and over real HTTP `tests/navigation.rs`,
  `tests/router.rs`, `tests/surfaces.rs` and `tests/e2e_dual_engine_oauth_handoff.rs`) run with
  plain `cargo test`.
- Feature `gpui` (current stable Rust): the window (`rweb_browser::gpui`) and the
  `rweb-browser` binary. Feature `gpui-test` adds the headless window tests (`tests/gpui.rs`).

```sh
cargo +stable run -p rweb-browser --features gpui -- [OPTIONS] [URL]
cargo +stable run -p rweb-browser --features gpui -- [OPTIONS] --smoke URL
cargo +stable test -p rweb-browser --all-features
```

## Running against the example server

```sh
RWEB_ADDR=127.0.0.1:3000 cargo run -p rweb-example-orders
cargo +stable run -p rweb-browser --features gpui -- localhost:3000/orders
```

An address typed without a scheme gets `http://` for loopback hosts (`localhost`, `127.0.0.1`,
`[::1]`) and `https://` for everything else.

`--smoke URL` opens a window, loads the URL, draws one frame once the load settles, prints one
line and exits:

```text
ok http://127.0.0.1:3000/orders ready 37
error http://127.0.0.1:3000/missing http://127.0.0.1:3000/missing answered 404
```

The fields are the URL, the runtime tab's state and the milliseconds from start to the drawn
frame. The exit status is 0 for `ok` and 1 for `error`. The frame is drawn directly rather than
waiting for the display, which does not draw a covered or hidden window. If nothing settles in
60 seconds the line says how far the load came.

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
and exits with status 2.

## Chrome

From the top of the window:

1. **Tab strip.** One entry per tab with its host and path (an HTML page's own title), a close
   button, and `+`. Closing the last tab leaves one empty tab.
2. **Toolbar.** Back, forward, reload (stop while loading), then the URL bar, find and devtools.
3. **URL bar.** Shows the security state (`https`, or `dev http` for plain HTTP to loopback), the
   host in bold and the path after it. It is in one of four states, derived each time from what
   the user is typing and how the tab's load stands, never stored:
   - `Idle`: the page's address.
   - `Editing { text }`: the user is typing; enter opens it, escape goes back.
   - `Loading { progress }`: connecting, then loading code, then loading data (or loading the
     HTML page in a web surface), with a bar.
   - `Failed { error }`: why the load failed or the page was blocked, with Retry.
4. **Permission prompt and pills** (see below).
5. **Notice line.** Says the page's code was updated by its server, that a call was not retried
   after an update, or that a version skew (a 409 from the server) reset the page's state; that
   an address opened in the system browser; that an HTML page's navigation or frame was not
   allowed.
6. **Find bar**, while open.
7. **Page area.** Documents scroll; interactive pages are laid out in the area's flow; scenes
   fill it. While the page has failed since it last showed, the last good version stays with a
   banner saying what failed. A page with no good version shows an error page with Try again.
   A page whose code panicked the browser shows "The page crashed"; other tabs are unaffected.
   An HTML page shows where its web view goes, naming the address; a page that was not shown
   names the address and why.
8. **Devtools drawer**, while open.

Plain HTTP is refused off loopback, in the URL bar and in links and `Navigator.go`.

### History

Each tab has one history across origins and engines (at most 100 entries). Following a link to
another origin closes the runtime tab and opens one for the new origin; back returns across the
switch. Back and forward within one runtime tab reuse its kept pages with no network; each entry
remembers which engine showed it and where its page was scrolled, and restores it. Which engine
shows an entry is decided again on every visit. A navigation that ends somewhere else after the
server's redirects records where it ended.

A navigation started while another is in flight drops the older one: its response, however
late, changes nothing, whichever engine either went to.

### HTML pages

Every address goes to the Rust engine first. When the server answers with an HTML page, the
fallback policy decides: the page is shown in a web surface (an isolated web view, placed over
the page area), opened in the system browser (the tab stays where it was), or blocked (the page
area says why; nothing of the page is read). This version has no web view backend: a page the
policy would show says that this build cannot show it. A redirect to another origin is
followed as a new navigation there, as a cross-site one when the site changes (at most 10 such
redirects, and never round in a loop).

When an HTML page goes to an origin known to serve rweb frames (the end of a sign-in at another
site, say), the browser stops it, brings the web view's cookies for that origin into the
profile's jar, closes the web view and opens the address in the Rust engine. A request of the
page for a new window opens in the same tab (or outside, as the policy says). When the web
page's process ends, the tab shows it crashed; reload opens it again. Each window keeps at most
8 hidden web views live; past that, the least recently used sleeps and is made again when its
tab comes back. The rules are in [`WEBVIEW.md`](WEBVIEW.md#in-the-browser).

## Permissions

A page gets only the capabilities its signature declares (the route header lists them). Ordinary
ones (requests to its own origin, its key-value store, `Navigator`) need no prompt. Elevated ones
need the user's consent: the clipboard and the file picker are asked for when the page loads (the
page renders meanwhile, and a use waits for the answer), and cross-origin requests are asked for
per other origin at the first request to it ("wants to send requests to https://api.example.com").
A second request while a prompt shows waits behind it; a prompt of a page the tab has left is
dropped, and an answer to it is ignored.

- The prompt is drawn by the browser in the chrome, below the URL bar and above the page area.
  A page's elements are laid out inside the page area and clipped to it, and their styles have
  no positioning, so a page cannot draw over the prompt or draw something that looks like it
  in its place.
- It names the origin and what is asked: "http://app.test wants to read your clipboard".
- **Allow on this page** lasts until the tab leaves the page. **Allow until quit** lasts for the
  origin until the browser exits. **Deny** makes the page's call return an error for the rest of the page's life.
- Each granted permission shows as a pill under the URL bar. Clicking a pill revokes it at once:
  the token the page holds stops working and its next call fails.
- Nothing is persisted: grants live in memory.

Clipboard reads and writes go through the window's clipboard; the file picker is the platform's
open dialog (one file, at most 4 MiB, as text).

## Find and copy

`secondary-f` opens find for documents. Matches are counted as you type; enter and shift-enter
(or the arrow buttons) go to the next and previous match, the first being the one nearest where
you are reading. `secondary-c` copies the document's selection.

## Devtools

`secondary-alt-i` opens the drawer for the active tab. It shows only what the tab already has
and grants the page nothing:

- **Source.** The page's modules, read-only. **Edit locally** makes the editor writable;
  **Apply here** compiles the edit and runs it in this tab only. A compile error is shown and
  the page is left as it was. An applied edit keeps the page's state, is never sent anywhere,
  marks the page "locally modified", and is dropped by reload.
- **Network.** Each request and each frame received, with its time since the load began and its
  size on the wire.
- **Resources.** Symbol cache hits and misses (bundled and fetched) and the bytes the cache
  saved; the tab's memory against the soft and hard limits; GPU memory for the tab and its
  origin against the origin's budget; bytes received.
- **Diagnostics.** The current error and the page's recent diagnostics.
- **Console.** What the page printed (`println!`, `eprintln!`, `dbg!`, ..), oldest first, with
  a count of the lines dropped to keep the tab's console within its bound.
- **Cookies.** The cookies that go to the page's host: name, host-only or `Domain`, path,
  `Secure`, `HttpOnly`, `SameSite` and expiry, and the value unless the cookie is `HttpOnly`.
- **Engine.** Which engine shows the page (`rust` or `web`), the HTML fallback policy's mode,
  and how many origins are known to serve rweb frames.

## Shortcuts

`secondary` is command on macOS and control elsewhere.

| Keys | Action |
|---|---|
| `secondary-t` | New tab |
| `secondary-w` | Close tab |
| `secondary-r` | Reload (retry after a failure) |
| `secondary-.` | Stop |
| `secondary-[`, `alt-left` | Back |
| `secondary-]`, `alt-right` | Forward |
| `secondary-l` | Focus the URL bar |
| `secondary-f` | Find in page |
| `secondary-alt-i` | Devtools |
| `secondary-c` | Copy |
| `escape` | Leave the URL bar, or close find |

## Storage

The only thing written to disk is the symbol cache: verified code items, per origin, under
`v1/<partition>/` in

- macOS: `~/Library/Caches/rweb`
- Linux and others: `$XDG_CACHE_HOME/rweb`, else `~/.cache/rweb`
- Windows: `%LOCALAPPDATA%\rweb`

The partition name is derived from the origin, so one origin's items never serve another's.
Each origin's cache is held to its budget. Grants, history, cookies and each origin's key-value
store live in memory and end with the browser.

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
a 64 KiB console, 50 runtime history entries. Per origin: a 32 MiB
symbol cache, a 1 MiB key-value store, 64 MiB of GPU memory. Per load: 256 symbol fetches of at
most 1 MiB, 16 MiB server function responses, 32 MiB model files. The browser adds: at most 100
history entries per tab, interactive pages of at most 20,000 elements nested at most 128 deep
(deeper or larger parts are replaced by a note), at most 64 queued clipboard, file or
system-browser requests, at most 64 diagnostics kept per tab, at most 10 redirects across
origins per navigation, at most 8 hidden web views live per window and at most 256 web view
events waiting for their tabs. The cookie jar holds at most 50 cookies per domain and 3000
in all.

Closing a tab closes its runtime tab or its web view: its memory is released, its prompts go,
and its GPU account is closed, with the scene's models released as its view is dropped.

## Not built

Bookmarks and settings are not built.
