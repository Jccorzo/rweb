# The HTML fallback

Some servers answer the rweb browser with an ordinary HTML page instead of rweb frames: a
sign-in provider, a payment page, documentation. The HTML fallback is how the browser shows
such a page in an isolated web surface, and how a sign-in that passes through HTML pages lands
back in the Rust page with its session.

`crates/rweb-webview` holds every rule of that which needs no window and no web view: the
policy, the set of known Rust origins, the seam a backend implements, the navigation rule, the
cookie bridge rules, the lifecycle of a window's surfaces and the hand-over of a surface to its
window, all plain data and pure functions (no I/O, no clock, no threads), tested headlessly.
The browser's tab model applies them (see [In the browser](#in-the-browser) below).

**One backend is built: macOS**, WebKit's `WKWebView` through [wry](https://docs.rs/wry), behind
the crate's feature `os-webview` (see [The macOS backend](#the-macos-backend)). The windowed
browser turns it on (`--features gpui`). On Windows and Linux, and in any build without the
feature, an HTML page the policy would show is a page saying that this build cannot show it.

Without `os-webview` the crate depends only on `rweb-protocol`; with it, on macOS only, it adds
wry and the AppKit bindings, and on other platforms the feature adds nothing. The runtime does
not depend on this crate, so the runtime, the wasm shell and headless builds compile no web
view code; `cargo tree -p rweb-runtime --all-features` and `cargo tree -p rweb-wasm-shell` name
neither this crate nor any web view crate.

## Addresses

Every address is read by the protocol crate's one parser, `rweb_protocol::url::parse_url`,
which the runtime's navigation resolver and the browser's URL bar use too: `https`, or `http`
for the caller to restrict to loopback; ASCII host names and IP addresses only (international
names are refused, not converted); no user information. An origin (`Origin`) is the scheme,
host and port, with one trailing dot of the host ignored, so `https://app.example.` cannot step
around a rule written for `https://app.example`. "Same site" is the conservative reading
available without a public suffix list: the same scheme and the same host.

## The policy

`WebFallbackPolicy` is built from plain data, `WebFallbackMode` and a list of native origins
(origins known to serve rweb frames), and validated when built: a bad host pattern, an empty or
malformed primary origin, a list longer than 1024 entries, or a host that is both Rust-only and
allowed as HTML is a `PolicyError`.

| Mode | HTML shown | Rust-only | Other HTML |
|---|---|---|---|
| `UnrestrictedPublic` | any `https` page, and `http` to loopback | nothing | — |
| `BrandedAppShell` | hosts on its allow-list | its primary origin, and the native origins | blocked, or opened in the system browser |
| `EnterpriseZeroTrust` | hosts on its allow-list | hosts matching its strict patterns, and the native origins | blocked, or opened in the system browser |

`decide` answers one request (the address, what asked, who started it) with one of: show it in
a web surface, open it in the system browser, give it to the Rust engine, or block it with a
`BlockReason`. What asked is one of:

- **an HTML answer**: the Rust engine asked for the address and the server answered with HTML;
- **a navigation in a web surface**: an HTML page is about to take the surface somewhere;
- **a link out of a Rust page** to another origin, before anything is requested.

The rules, in order:

1. Text that is not a URL is `MalformedUrl`; a scheme other than `http` and `https` is
   `UnsupportedScheme` (a web surface never shows `javascript:`, `file:`, `data:`, `about:`
   ...); plain `http` to a host that is not loopback is `InsecureScheme`.
2. In the two restricted modes, a Rust-only address answering with HTML is
   `UnexpectedHtmlDowngrade`, whoever started the navigation, and it is never opened in the
   system browser either. A navigation or a link to a Rust-only address goes to the Rust engine.
3. In the restricted modes, other HTML is shown only on an allow-listed host. Anything else is
   `HostNotAllowed`, or opened in the system browser when the mode says so. A link out of a Rust
   page to an unlisted host goes to the Rust engine first when unlisted HTML is blocked (the host
   may serve frames; an HTML answer is blocked then), and to the system browser when unlisted
   HTML opens there.
4. `UnrestrictedPublic` shows any page that passed the first rule; a link out goes to the Rust
   engine first.

When the Rust engine gets an address, the decision carries the cookie context of the request:
same-site when the user started it (URL bar, bookmark, history) or a page on the same site did,
a cross-site top-level navigation otherwise (which carries `Lax` and `None` cookies but never
`Strict` ones).

### Host patterns

A pattern is an exact host (`checkout.pay.example`, `10.0.0.5`, `[::1]`) or `*.domain`, which
matches every host under `domain` but never `domain` itself: list both to allow both. Matching
is case-insensitive, ignores the port and one trailing dot, and compares labels, so
`*.corp.internal` does not match `evilcorp.internal`. A wildcard needs two labels after `*.`
(`*.internal` is refused as too broad) and never matches an IP address. Patterns with a
non-ASCII character are refused; write an international name in its `xn--` form.

## Known Rust origins

`KnownRustOrigins` is one set with two ways in: the origins the policy lists (the primary origin
among them), present from the start and never evicted; and `note_served_frames`, which the
browser calls when an origin has just served rweb frames. Learned origins are bounded (1024 by
default); past the bound, the one noted least recently is forgotten. Nothing else adds to the
set: no response header, link or page can.

## The navigation rule

Every backend's navigation handler answers through `judge_navigation`, given the policy, the
known origins and the navigation the surface is about to make:

- the load the browser itself asked for goes ahead (it was decided through the policy before);
- a top-frame navigation to a known Rust origin is cancelled and handed back to the Rust engine
  with its cookie context: the sign-in callback case;
- any other top-frame navigation is decided by the policy, as a navigation in a web surface: it
  goes ahead, is handed back, opened in the system browser, or blocked with a reason;
- a frame inside the page loads as in any browser, except a Rust-only address in a restricted
  mode, which is refused for that frame only;
- a navigation whose frame the backend cannot tell is judged as a top-frame one.

A web view's navigation callback sees only the address, not the method or the body, so a
callback that a sign-in provider sends as a form `POST` cannot be handed back with its body;
providers must be configured to return to the application with a redirect.

## The seam

A backend implements `WebSurface` (navigate, reload, stop, back and forward, bounds,
visibility, zoom, focus, read the cookies that would go to a URL, read all cookies, set and delete a
cookie, developer tools, close) and `WebSurfaceFactory` (make one from a `SurfaceConfig`: its
generation, first address, scroll offset, visibility, bounds, whether its storage is ephemeral,
whether developer tools may open, and the cookies to put in its store before the first load).
Bounds are plain numbers in the window's logical pixels; no
GUI type appears. An operation a backend cannot perform answers `SurfaceError::Unsupported`.

`WebSurface::set_zoom` shows a surface's pages so many times as large as they are by themselves: the one
it shows and each that it goes to, until it is given another factor. Not every platform can do that, and
whoever offers it has to know before it is asked for, so `WebSurface::can_zoom` says it, from the start and
also while a web view is still to be made. A backend that says nothing of either has no zoom.

A surface talks to a `SurfaceListener`. Before a navigation, the listener is asked and answers
at once (allow or cancel), because that is how platform web views ask; loads starting and
finishing, title changes, scrolling, requests for a new window (a surface never opens one) and
the end of the page's process arrive afterwards as `SurfaceEvent`s. Every event and request
carries the generation of the surface that sent it, so the model drops what an older surface
sends late. Page titles are cut to 1 KiB and stripped of control characters.

`LoadMark` tells the browser's own load from the page's: a backend sets it when the browser
asks for a load and checks it when the platform asks about a top-frame navigation; the first
top-frame navigation clears it whatever its address, so it vouches for one navigation at most.

## The cookie bridge

The rules are pure functions that return the list to apply; applying it is the backend's and
the browser's.

- **Web surface to Rust engine**, when a navigation to origin A is handed back: only the
  surface's cookies whose domain and path apply to the handed-back URL cross, at most 50. Each
  is written back as a `Set-Cookie` value and read again by the storage rules against that URL,
  so nothing reaches the jar that the rules refuse (a `Secure` cookie for an insecure URL, a
  domain that is a public suffix, a broken `__Host-` or `__Secure-` prefix, an oversized name
  and value). Expired cookies, and fields holding `;` or control characters, are dropped.
  `HttpOnly`, `Secure`, `SameSite`, domain, path and expiry survive; an unspecified `SameSite`
  reads as `Lax`, and the expiry is capped at 400 days as the jar caps it. Each dropped cookie
  is reported with its reason.
- **Rust engine to web surface**, only when A shows one of its own HTML pages: A's cookies that
  a same-site request to that page would carry, at most 50. For a page on any other origin the
  bridge refuses, so a sign-in provider gets none of A's cookies. A domain cookie of A keeps its
  domain, so the surface sends it where its server said it goes, as any browser would.
- **Afterwards**, an ephemeral surface deletes every cookie that does not go to A's host (the
  provider's), once the handoff is done.

## The lifecycle

`SurfacePool` holds a window's surfaces. Each is live (a web view exists and keeps its page),
hibernated (the web view is gone; its address and scroll offset are kept) or closed (gone for
good: every move on it is refused). `SurfacePool::apply` is the one function that moves them:
open (at a scroll offset, and shown at once when its tab is on the screen, alone or beside the
others there, so it never counts as a hidden surface), show one alone, show these and no other,
hide, navigate, a page committed or scrolled (reported by the surface), a tab in flight or
landed, close (its tab closed or went back to the Rust engine), and the count of overlays open
over the page area. It returns the effects for the backend (create, navigate, show or hide,
hibernate, destroy), in the order to carry them out.

- Up to 4 surfaces are shown at once (`MAX_SHOWN_SURFACES`): those whose tabs are on the
  screen. A move that would show more is refused (`MoveError::TooManyShown`), as is one that
  names a closed surface, and nothing changes. Hibernated ones among those to show wake
  together.
- A shown surface may be in flight (`SurfaceMove::SetInFlight`): its tab moves on or off the
  screen, or across another one there. A web view is above everything the window draws, so
  it hides while the window draws the tab moving, and the others stay as they are. The mark
  goes when the tab lands, when others are shown without it, and when the surface hides or
  closes. A tab may take off before it is shown, so that its surface is not seen before it
  lands.
- A surface is visible when it is live, shown, not in flight, and no overlay is open; this is
  computed, never stored. An overlay hides every surface. A move that changes visibility hides
  before it shows, each in the order the surfaces were opened. A visible one that the move
  hibernates is not hidden first: its web view is dropped, after the move's new ones are made.
- At most 8 live surfaces (a parameter) may be hidden; past that, the least recently used
  (shown, opened or navigated) is hibernated. One that is shown never is, also while it is in
  flight or under an overlay.
- Showing or navigating a hibernated surface makes a new web view with a new generation, at the
  kept address and scroll offset or at the new address. Reports from the old web view are stale
  and change nothing.

## The hand-over

A child web view is made inside its window, and `WebSurfaceFactory::create` has no window: the
browser's model makes surfaces while it handles a navigation, far from the window. A backend
that needs the window returns a `handover::Handover`, a surface whose state is one enum,
`Attachment`:

```text
  Pending ──build ok──▶ Built ──close──▶ Closed
     │    ──build failed──▶ Failed ──close──▶ Closed
     └──────────close──────────────────────▶ Closed
```

`Handover::build` is the one move out of `Pending`, and `close` the one way to `Closed`. Every
`WebSurface` call is defined in every state:

| call | Pending | Built | Failed | Closed |
|---|---|---|---|---|
| navigate | the first page becomes this one | loaded (marked as the browser's) | the error | `Closed` |
| reload | `Ok`, nothing to reload yet | reloaded (marked) | the error | `Closed` |
| stop, back, forward | `Ok`, nothing loads yet and there is no history | the platform's answer | the error | `Closed` |
| bounds, visibility, focus | kept for the build | applied | the error | `Closed` |
| zoom | kept for the build, or `Unsupported` where the platform has none | applied | the error | `Closed` |
| cookies | the cookies kept for the build | the platform's store | the error | `Closed` |
| developer tools | kept, or `Unsupported` when not allowed | opened, or `Unsupported` | the error | `Closed` |

Building applies what was kept in order: the cookies into the web view's store first, then the
bounds, the visibility and the zoom, then the first page as the browser's own load (`LoadMark`), then
focus and developer tools if asked for. If the platform refuses the web view or one of those steps but
the zoom, without which the page shows all the same, the surface is `Failed`, its listener hears `SurfaceEvent::Failed`, and the tab shows that the
page could not be shown (the same outcome as a backend that refuses at once); reload tries
again with a new surface.

What the platform reports goes through `handover::Callbacks`, shared by the surface and its
platform handlers: they stamp the generation, take the `LoadMark`, cut titles, refuse new
windows and go silent once the surface is closed (a navigation asked after that is cancelled).

## The macOS backend

`os::MacWebViews` (feature `os-webview`, macOS) is the factory; its surfaces are hand-overs. The
window builds every pending web view on its next turn with `MacWebViews::attach_pending`, given
anything with a window handle, and `MacWebViews::on_pending` tells it one waits. Each web view is
a child view of the window, built with wry; nothing in the crate uses `unsafe`.

- **Several at once.** Each web view has a frame of its own in the window's view and is hidden
  or shown alone; wry places it in whole logical pixels. At most one has the keyboard focus:
  `MacWebViews::has_focus` says whether any does, and `release_focus` gives it back to the
  window from whichever has it. A web view with the focus gives it to the window before it
  hides, because AppKit would hand it on to the next view that takes keys, which may be another
  web view.
- **Navigations.** wry's navigation handler (WebKit's `decidePolicyForNavigationAction`) asks the
  listener synchronously and obeys its answer.
- **Loads, title, process.** A load is reported when the top frame commits (with the committed
  address) and when it finishes; the title as it changes; the end of the page's content process.
- **New windows** (`window.open`, `target="_blank"`) are always refused and reported; the tab
  judges the address as the page going there itself.
- **Cookies** are read and written through the web view's `WKHTTPCookieStore`. wry waits for each
  answer by running the main run loop, so the browser calls them only from its own foreground
  tasks, never while it draws. Reading all cookies and filtering them with the bridge's matcher
  replaces wry's per-URL read, which matches the domain exactly and ignores the path. wry hands
  a domain cookie over without its leading dot, so a cookie read back is taken as host-only; and
  wry reports an unspecified `SameSite` as `None`, which is read as unspecified (`Lax`). Both
  narrow what crosses the bridge, never widen it.
- **Zoom** is the web view's own (`WKWebView`'s `pageZoom`), which macOS has from version 11 on; on an
  older one `can_zoom` says that there is none. It is a property of the web view and not of the page in
  it, so it stays when that goes to another page.
- **Storage.** An ephemeral profile gives each web view a non-persistent data store of its own;
  otherwise web views use the platform's default store for the program.
- **Developer tools** open only when the surface's config allows them; the browser allows them
  in debug builds (the HTML page's engine popover offers "Open web inspector" there).
- **Refused or absent:** permission requests (camera, microphone and the like) are denied;
  downloads are cancelled by WebKit (no download handler is set); back and forward swipe
  gestures are off.
- **Not offered:** stopping a load (`Unsupported`: wry has no call for it, and WebKit's own is
  only reachable through `unsafe` bindings), the page's scroll offset, and a snapshot of the page.
- **AppKit reads** for the window and its tests (`MacSurfaceRef::native_state`): whether the view
  is hidden, its frame in the window, whether it has the keyboard focus, and the window's number.
  `perform_menu_item` chooses an item of the application menu, so an edit command (Copy, Paste)
  reaches whichever view has the keyboard focus.

### Frames

wry's navigation handler is given the address only, and WebKit asks it about navigations in
frames inside the page as well as the top frame. Telling them apart (`targetFrame.isMainFrame`)
would take a navigation delegate of our own, written with `unsafe` Objective-C bindings, so the
backend reports every navigation as `Frame::Unknown`, and the rule judges it as a top-frame one
(failing closed). For a page with frames (`<iframe>`) that means, as built:

- **In every mode**, a frame whose address is a known Rust origin is cancelled and the whole tab
  is handed back to the Rust engine at that address. A frame whose address is not `https` or
  loopback `http` (`about:blank`, `about:srcdoc`, `data:`, `blob:`) is not loaded, and the notice
  line says so.
- **`UnrestrictedPublic`**: other frames on `https` (and loopback `http`) load; frames on plain
  `http` elsewhere are not loaded (notice).
- **`BrandedAppShell` and `EnterpriseZeroTrust`**: a frame on an allowed host loads; a frame on
  any other host is treated as the page going there: blocked with a notice, or, where the
  policy sends unlisted pages outside, opened in the system browser while the frame stays empty.
- The browser's own load is marked for one top-frame navigation. WebKit asks about the top
  frame's document before any frame inside it exists, so a frame cannot take the mark in
  practice; a frame of the previous page that navigates between a reload and its decision could.

So pages that embed frames (captchas, payment widgets) may not work as they do in a browser
until frames can be told apart.

### Per platform

| platform | web view | state | zoom |
|---|---|---|---|
| macOS | WebKit (`WKWebView`) through wry | built: `os::MacWebViews` | from macOS 11 on |
| Windows | WebView2 | not built: HTML pages say this build cannot show them | wry offers one |
| Linux | WebKitGTK | not built: HTML pages say this build cannot show them | wry offers one |

## For tests

Feature `test-support` adds `scripted::ScriptedSurface`, a surface without a web view that
records every call, keeps its own cookie store (fed by `store_set_cookie` as a web view would
be by responses) and lets a test play the platform: ask the listener about a navigation, load a
page, set a title, scroll, ask for a window. `ScriptedFactory` keeps a handle to every surface
it made (`without_zoom` makes those of a platform whose web views have none), and `RecordingListener` answers navigations with a function or with the navigation
rule and records everything it hears.

```sh
cargo test -p rweb-webview --lib
cargo test -p rweb-webview --features test-support
```

## In the browser

The browser's tab model (`apps/rweb-browser`, modules `tab` and `web`) applies the rules. One
`WebProfile` per process holds the policy, the one set of known Rust origins and the profile's
cookie jar (the one the network thread applies); each window has one `WebSurfaces`, which owns
the window's `SurfacePool`, the surfaces a backend made, and carries out the pool's effects in
one place. A tab's slot holds the `SurfaceId` of its surface, never a web view.

The window tells `WebSurfaces` of tabs, by their key, not of surfaces: which are on the screen
(`set_shown`, at most 4; `set_active` for one in front), where each is (`place_many`, or `place`
for one page area that all fill) and which moves on or off the screen, or lies over another one or
under it on its way to another place there (`set_in_flight`). A tab
whose page still loads has no surface yet; the one it opens later is shown, placed and hidden
as the tab is then. A tab keeps its place while it is on the screen or has a surface, so a web
view made again starts where its tab was last.

That may not be where the tab is when it comes on the screen again, beside others or in a window of
another size. So in a window that places its tabs (`place_many`), the web view of a tab that comes, or
lands, waits hidden until the tab is placed next. One tab alone that comes for another that was alone
gets the place of that one and shows at once.

- **Every navigation goes to the Rust engine first.** The runtime asks for frames. A frame
  stream stays in the runtime and its origin is noted as a known Rust origin. An answer of
  `text/html` or `application/xhtml+xml` (nothing of its body read, its `Set-Cookie` headers
  kept out of the jar) is decided by the policy as an HTML answer: shown in a surface of the
  window's pool, opened in the system browser (the tab stays where it was: the runtime shows its
  last good page again, or the page before is loaded again), or blocked (the tab says why, with
  the address below `Details`; no surface is made). Any other media type is the error page as
  before. Without a backend, a page the policy would show is a distinct state: the page is
  HTML and this build cannot show it.
- **Redirects.** The network thread follows same-origin redirects; the page is kept under the
  address they ended at (route values, history entry and the base its links resolve against).
  A redirect to another origin comes back to the tab, which decides the location as a link out
  of the redirecting page and starts a new navigation there: cross-site from the first hop that
  changes site on, at most 10 such hops, and refused when it comes back to an address it
  passed.
- **Cookies on the way.** A navigation's request says who started it: the user (URL bar,
  reload, back and forward) or a page on the same site is same-site; a link on another site's
  page, a redirect from another site, or a page handed back from another site's surface is a
  cross-site navigation, which carries `Lax` and `None` cookies but not `Strict` ones. A
  surface opened for a known Rust origin's own HTML page gets that origin's cookies; for any
  other page, none.
- **What a surface sends.** The listener answers a navigation at once with the navigation rule
  and queues every verdict other than "go", and every event, for the tab; the window hands the
  queue to its tabs on its next turn, and each item is dropped unless it comes from the
  surface's current generation. A hand-back reads the surface's cookies that apply to the
  address through the bridge into the jar, purges an ephemeral surface, closes it, and starts
  the Rust navigation in the cookie context the rule gave. A load that starts commits the
  address (the browser's own load keeps its entry; a page's own navigation adds one); a title, a
  scroll offset and the end of the load are kept. A request for a new window is judged as the
  page going there itself: in the same tab, in the system browser, or refused with a notice.
  When the page's content process ends, the tab shows it crashed; reload opens it again.
- **History across engines.** Each entry remembers which engine showed it and where it was
  scrolled. Back, forward and reload decide the engine again: an entry that was HTML may come
  back as a Rust page and the other way round; an HTML page comes back where it was scrolled.
- **The tab list** tells the window's surfaces after every move which tabs are on screen, one or
  several: their surfaces are shown, the others hidden (hibernated past the bound); closing a tab
  closes its surface.
- **The window** (`apps/rweb-browser/src/gpui`) reports where the page area of every tab on
  screen is on every frame (`WebSurfaces::place_many`, and `WebSurfaces::place` for the active
  one); web views move only when their area or the display's scale changed (`Placement`, one for
  the page area and one for each tab placed on its own). On macOS it builds pending web views on
  its service turn, takes the keyboard focus back from a web view when its own chrome is clicked
  or focused, gives it back (`WebSurface::focus`) when an overlay that took it closes, and keeps its
  shortcuts working while a web view has the focus: they go to the tab of
  that one (`NativeWebViews::focused`, `Tabs::tab_of_surface`). The window draws two things over page
  areas: an overlay of its own (the engine popover of the URL bar's badge, the menu, the sheet of
  shortcuts), and a tab, a square or the bar while the user drags it. Meanwhile `WebSurfaces::set_overlays` hides the web views, and the window's placeholder (title and
  address, no image of the page) shows in their place. See `docs/BROWSER.md`.
- **The size of text** is a tab's (`docs/BROWSER.md`, "The size of text"). The tab tells the one surface it has
  (`WebSurfaces::set_zoom`), which keeps it for each web view that is made for it, also one that is made
  because the last one slept. A web view is told once for each change, and one whose tab has the usual size is
  told nothing. `WebSurfaces::can_zoom` asks the web view that is there: where that has no zoom the browser
  offers no command for it, and the tab keeps its size.
- **The command line** sets the policy for the process (`--web-policy`, `--primary-origin`,
  `--allow-html`, `--rust-only`, `--rust-origin`, `--unlisted-html`, `--web-ephemeral`; see
  `docs/BROWSER.md`), checked by `WebFallbackPolicy::new` before the window opens; the default
  is `UnrestrictedPublic`.

`apps/rweb-browser/tests/e2e_dual_engine_oauth_handoff.rs` drives a whole sign-in headlessly
over real HTTP: the Rust engine through the network thread and the jar, and a test surface that
fetches its HTML pages with its own cookie store and follows a page's refresh after asking the
browser.

`apps/rweb-browser/tests/os_webview_window.rs` runs the same round trip in a real window with
the real web view on macOS: the sign-in page moves on by its own JavaScript, and the test checks
the model and what AppKit says (the view built, shown, hidden, over the page area, focused).
It opens a window only when asked:

```sh
RWEB_WINDOW_TEST=1 cargo test -p rweb-browser --features gpui --test os_webview_window
```

## Not built yet

- Web view backends for Windows and Linux.
- Telling frames apart on macOS (see [Frames](#frames)): it needs a navigation delegate of our
  own, which needs `unsafe` bindings.
- Stopping a load in the web view, its scroll offset, and a still image of the page under an
  overlay (a placeholder shows instead).
- A new tab for a page's request for a new window (it opens in the same tab, or outside).
- A capture lock for managed windows: the window toolkit has no call to keep a window out of
  screen captures, and the native window is reachable only through a web view, so a lock would
  start with the first HTML page. Promotion of an origin from a response header (web views
  offer no response-header hook across platforms).
