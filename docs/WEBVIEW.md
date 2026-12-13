# The HTML fallback

Some servers answer the rweb browser with an ordinary HTML page instead of rweb frames: a
sign-in provider, a payment page, documentation. The HTML fallback is how the browser shows
such a page in an isolated web surface, and how a sign-in that passes through HTML pages lands
back in the Rust page with its session.

`crates/rweb-webview` holds every rule of that which needs no window and no web view: the
policy, the set of known Rust origins, the seam a backend implements, the navigation rule, the
cookie bridge rules and the lifecycle of a window's surfaces, all plain data and pure functions
(no I/O, no clock, no threads), tested headlessly. The browser's tab model applies them (see
[In the browser](#in-the-browser) below). **This version has no web view backend**: in the
desktop browser an HTML page the policy would show is a page saying that this build cannot show
it; the tests drive the whole path with scripted surfaces.

The crate depends only on `rweb-protocol`. The runtime does not depend on it, so the runtime,
the wasm shell and headless builds compile no web view code; `cargo tree -p rweb-runtime
--all-features` and `cargo tree -p rweb-wasm-shell` name neither this crate nor any web view
crate.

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
visibility, focus, read the cookies that would go to a URL, read all cookies, set and delete a
cookie, developer tools, close) and `WebSurfaceFactory` (make one from a `SurfaceConfig`: its
generation, first address, scroll offset, visibility, bounds, whether its storage is ephemeral,
whether developer tools may open, and the cookies to put in its store before the first load).
Bounds are plain numbers in the window's logical pixels; no
GUI type appears. An operation a backend cannot perform answers `SurfaceError::Unsupported`.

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
open (at a scroll offset, and shown at once when its tab is the active one, so it never counts
as a hidden surface), show (its tab became the active one), hide, navigate, a page committed or scrolled
(reported by the surface), close (its tab closed or went back to the Rust engine), and the count
of overlays open over the page area. It returns the effects for the backend, in order: create,
navigate, show or hide, hibernate, destroy.

- A surface is visible when it is live, its tab is the active one and no overlay is open; this
  is computed, never stored. A move that changes visibility hides before it shows.
- At most 8 live surfaces (a parameter) may be hidden; past that, the least recently used
  (shown, opened or navigated) is hibernated. The active one never is.
- Showing or navigating a hibernated surface makes a new web view with a new generation, at the
  kept address and scroll offset or at the new address. Reports from the old web view are stale
  and change nothing.

## For tests

Feature `test-support` adds `scripted::ScriptedSurface`, a surface without a web view that
records every call, keeps its own cookie store (fed by `store_set_cookie` as a web view would
be by responses) and lets a test play the platform: ask the listener about a navigation, load a
page, set a title, scroll, ask for a window. `ScriptedFactory` keeps a handle to every surface
it made, and `RecordingListener` answers navigations with a function or with the navigation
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

- **Every navigation goes to the Rust engine first.** The runtime asks for frames. A frame
  stream stays in the runtime and its origin is noted as a known Rust origin. An answer of
  `text/html` or `application/xhtml+xml` (nothing of its body read, its `Set-Cookie` headers
  kept out of the jar) is decided by the policy as an HTML answer: shown in a surface of the
  window's pool, opened in the system browser (the tab stays where it was: the runtime shows its
  last good page again, or the page before is loaded again), or blocked (the tab shows the
  address and the reason; no surface is made). Any other media type is the error page as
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
- **The tab list** tells the window's surfaces which tab is in front on every select, new tab
  and close: that tab's surface is shown, the others hidden (hibernated past the bound);
  closing a tab closes its surface.
- **The command line** sets the policy for the process (`--web-policy`, `--primary-origin`,
  `--allow-html`, `--rust-only`, `--rust-origin`, `--unlisted-html`, `--web-ephemeral`; see
  `docs/BROWSER.md`), checked by `WebFallbackPolicy::new` before the window opens; the default
  is `UnrestrictedPublic`.

`apps/rweb-browser/tests/e2e_dual_engine_oauth_handoff.rs` drives a whole sign-in headlessly
over real HTTP: the Rust engine through the network thread and the jar, and a test surface that
fetches its HTML pages with its own cookie store and follows a page's refresh after asking the
browser.

## Not built yet

- A web view backend: no OS web view, no placement over the page area, no overlay guard. The
  window draws a placeholder naming the address where the web view goes.
- A new tab for a page's request for a new window (it opens in the same tab, or outside).
- A capture lock for managed windows, and promotion of an origin from a response header (web
  views offer no response-header hook across platforms).
- Telling frames apart where the platform's navigation callback does not say which frame it is
  for: such navigations are judged as top-frame ones.
