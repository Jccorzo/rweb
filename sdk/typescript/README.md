# rweb server SDK for TypeScript

Serve rweb pages from Node, and run their logic there. The package is a second implementation of
the view format's producer side ([`docs/VIEW.md`](../../docs/VIEW.md)), of a page's answers and of
the exchange that drives a page ([`docs/PROTOCOL.md`](../../docs/PROTOCOL.md)). The Rust crates
are the reference, and the same tree gives the same bytes. It is private (not published) and has
no runtime dependencies. It needs Node 20 or later.

```ts
import { box, button, livePage, serve, Site, text } from "rweb-sdk";

const counter = livePage({
  route: "/counter",
  start: () => 0,
  render: (n) =>
    box({ key: "counter" },
      text(`Clicked ${n} times`),
      button({ key: "add", clickable: true }, text("Click"))),
  on: { click: { add: (n) => n + 1 } },
});

await serve(new Site([counter]), 8080);
```

The rweb browser opens it and the button counts. [`examples/node-pages`](../../examples/node-pages)
has a page with a list and a form, one that uses the browser's store, and one without logic.

## A page whose logic runs here

A page is data and plain functions:

- `start(ctx)` makes its state for the request that loads it. It may be `async`. A `Refusal` thrown
  there is a `403`, a `LoadError` its own status, anything else a `500`.
- `render(state)` draws it. It is called again after each change, and only what changed goes down.
- `on` has its handlers: `click`, `value` (a text input's text), `change` (a checkbox, switch,
  radio group or select), `submit` and `viewport` (the rows a long list needs), each by the `key`
  of the node it is about. A handler takes the state, the event and a context, and gives the next
  state. In a list the rows' buttons share one handler: `event.keys` are the keys on the way to
  the node, the row's among them.
- `opened` runs once when a browser has the page, for what needs the browser.

**Handlers run one at a time.** An event waits for the handler before it, and is dropped when the
view that handler left no longer takes it (the row is gone, the button is disabled). Of the
`value`s of one input, the `viewport`s of one list and the times of one timer that wait, the handler
gets the newest. An `async` handler can draw on the way with `ctx.show(state)`. The answer stays open while it works, up to a
bound (3 seconds); after that the browser asks again, and what the handler does meanwhile goes
with the next answer. `ctx.signal` is aborted when the page ends.

**Who is asking.** `ctx.request` has the headers and cookies of the request that carried the
event, never of the page's load. Check a user there, in each handler that needs it: a page loaded
by somebody who signed in is no proof that they still are. Throwing `Refusal("...")` ends the
page with that message. Any other error ends it too; the browser hears only that the page failed,
and the error goes to the site's `log`.

**Controls.** What the user typed is theirs until a handler hears of it, by a `value`, `change` or
`submit`. What `render` gives a control after that is written over what the user had, unless they
changed it meanwhile. `submit` has `text(name)`, `on(name)` and `chosen(name)` for the form's
controls. A browser may send anything, so what an event brings is checked against the page's own
view (an option that is there, a length within `max_length`), and what the text means is the
handler's to check.

**Long lists.** A `list` says how many rows it has (`total_rows`) and about how high one is
(`row_height`), and holds `row`s, each with its `row_index` and a `key`, then a `list_rest` that
says there are more. Its `viewport` handler gets `first` and `last`, the rows the browser needs
now ([`docs/VIEW.md`](../../docs/VIEW.md), section 16): keep them in the state and draw those. The
list as it was drawn last has all of them, at most 1,000: a range it does not have, because it got
shorter meanwhile, is dropped, and the browser asks again. A browser that says it reads templates gets
rows that are alike as one **template** and what is each row's own
([`docs/VIEW.md`](../../docs/VIEW.md), section 20), and any other gets them node by node: the page is
the same, and has nothing to do for it. A `scroll` box needs no handler: the browser scrolls it.

**Asking the browser.** `ctx.store.get`, `set` and `remove` use the origin's store in the browser
(capability `OriginKvStore`), `ctx.navigate` sends it elsewhere (`Navigator`), and `ctx.log`
writes to the page's console there. A page lists its `capabilities`. What the browser refuses, or
cannot do, rejects with a `RequestError` that says which.

**Timers.** `ctx.timer(name, ms)` has the browser call the page's `on.timer[name]` once `ms` milliseconds
passed, and with `{ repeat: true }` each time they do, until `ctx.stopTimer(name)`. The clock is the
browser's, the call an events request like a click's, so a page has at most 16 timers, none shorter
than 100 ms, and one that nobody sees is not called: what came meanwhile comes once when the page is
shown again ([`docs/GUEST.md`](../../docs/GUEST.md), section 4). A page whose timer runs and is not
shown makes no request either, and may expire here like any idle page. A browser without timers is
noted once (`note`), and the page goes on without them.

**Changes with no event.** A page that shows what somebody else may change says so with `watch`,
and the browser shows the change without its user doing anything:

```ts
watch: {
  // Once, when a browser has the page open. Whatever tells of a change is to call `wake`.
  start: ({ state, wake }) => {
    parcels.listeners(state.id).add(wake);
    return () => parcels.listeners(state.id).delete(wake);
  },
  // After a wake: a handler without an event.
  changed: (s) => ({ ...s, step: parcels.step(s.id) }),
},
```

`wake` costs nothing and says nothing of what changed: `changed` reads that, once for all the wakes
before it, when a browser that shows the page waits for it, and not more often than `pushInterval`.
So a page nobody looks at runs nothing, and one that changes a thousand times a second is drawn
twenty times. `changed` also runs once to begin with, for what changed since the page was loaded.
What `start` gives back is called once, when the page ends; `done` says that nothing will change any
more. How the change travels is in [`docs/PROTOCOL.md`](../../docs/PROTOCOL.md), section 11.9: the
browser leaves one request here, which is answered when the page has drawn.
`examples/node-pages/src/parcel.ts` is such a page.

**An open page** lives in this process's memory, by an unguessable token its browser holds:

| State | Leaves it when | For |
|---|---|---|
| idle | its next request, or its last one again, or one that waits for a change, comes | handling |
| idle | it was idle for `idleExpiry`: seen by the request that finds it, or by a sweep | ended |
| idle | a new page needs its place and none was idle for longer | ended |
| idle | the connection of its load was gone before all of the stream was sent | ended |
| handling | nothing of the page runs, `answerBound` passed, `maxAnswerOutputs` went down, or the client is gone | idle |
| handling a request that waits for a change | the page has drawn and nothing of it runs, or it watches nothing, `waitBound` passed, or the client is gone | idle |
| any | its code fails or refuses the user, a request breaks the exchange, more waits than `maxEvents` or `maxQueuedBytes` allow, its client leaves, the site closes | ended |

`Site`'s `pageLimits` sets the bounds:

| Limit | Default | Over it |
|---|---|---|
| `maxInstances` | 1,024 | the page idle for the longest ends; with none idle, the new one is refused (`503`) |
| `idleExpiry` | 10 minutes | the page ends |
| `sweepEvery` | 30 seconds | |
| `answerBound` | 3 seconds | the answer ends, saying that the work goes on |
| `waitBound` | 20 seconds | a request that waits for a change is answered with nothing, and the browser asks again |
| `pushInterval` | 50 milliseconds | a page that drew because something changed does so again only after it |
| `maxAnswerOutputs` | 64 | the same |
| `maxBodyBytes` | 1 MiB and 64 bytes | the page ends |
| `maxEvents` | 2,048, the fewest a server takes | in one request, or waiting for a handler: the page ends |
| `maxRequests` | 64 | requests waiting for the browser: the next one rejects |
| `maxQueuedBytes` | 4 MiB | events and requests that wait: the page ends, or the request rejects |

What a page keeps in its state is not measured. `site.openPages` counts the pages, and
`site.close()` ends them all. A restart does too, and each browser then loads its page again,
once. With several processes, a page's requests must reach the one that loaded it.
[`docs/SERVER_DRIVEN.md`](../../docs/SERVER_DRIVEN.md) has the exchange step by step, for a server
in any language.

`ManualClock` is a clock a test turns: give it to the site as `clock`, and pages expire when the
test says so.

## A page that is read

An article, a page of documentation or a description has no logic, and `contentPage` serves it:

```ts
import { article, contentPage, heading, item, item_list, paragraph, text } from "rweb-sdk";

const guide = contentPage({
  route: "/guide",
  content: () =>
    article({ title: "How we pack an order" },
      heading({ heading_level: 1 }, text("How we pack an order")),
      item_list({}, item({}, paragraph({}, text("Pick a box."))))),
});
```

`content(ctx)` gives an `article` (section 19 of the view format), called once for each request, and
may be `async`. The site sends it to a browser that reads the elements of a text as content (section
4.12 of the protocol): the blocks that fit in the first flight, then the rest of it in larger and larger
frames, each made when the connection takes it. An older browser gets the whole article as one first
frame and draws the fallbacks. In an ordinary browser it is `ul`, `ol`, `blockquote`, `pre`, `table`,
with its first screen sent first and no script, whether the site has the shell's files or not; and as
Markdown it is the text as Markdown. An article that a reader would refuse is a `500`, and the log
says what is wrong with it: at most 100,000 nodes and 32 levels of lists and quotes, and tables of at
most 4,096 rows and 128 columns.

## A page with a 3D scene

`scenePage` serves a scene, which is plain data with the members that section 7 of
[`docs/SCENE.md`](../../docs/SCENE.md) lists; what may be left out, or is `undefined`, has the values
that section 3 there gives:

```ts
import { article, paragraph, scenePage, text } from "rweb-sdk";

const showroom = scenePage({
  route: "/showroom",
  scene: () => ({
    camera: { fov_y: 45, eye: [0, 3, 8], orbit: { min: 3, max: 20 } },
    lights: [{ kind: "ambient", intensity: 0.3 }, { kind: "directional", direction: [0, -1, -1], intensity: 3 }],
    models: [{ id: "chair", src: "/models/chair.glb", pickable: true }],
  }),
  describe: () => article({ title: "The showroom" }, paragraph({}, text("A chair, seen from the front."))),
});
```

A camera's `near` and `far` are the `clip` of section 3, and a spot light's `inner` and `outer` the
`cone`. Of an `orbit`, `min` is 0.5, `max` 50, `auto_rotate` 0 and `pan` `true` when they are left out.

Who gets what (section 4.9 of the protocol):

| Client | What it gets | From |
|---|---|---|
| says `scene=1`, as the rweb browser does | the scene, in a `SCENE_DESC_ZSTD` frame, or a `SCENE_DESC` in a plain stream | `scene` |
| an rweb browser from before that | the page in words, as a page that is read; not the frame the Rust server has for it, whose encoding is that SDK's own | `describe` |
| an ordinary browser, an agent | the page in words: HTML with no script and no 3D, Markdown | `describe` |

Each request runs one of the two functions, once; either may be `async`. `describe` gives an `article`
and a page without it is refused when the site is made, so nobody gets an empty page.

`encodeScene(scene)` gives the bytes, the same as the Rust SDK's for the same scene, and
`decodeScene(bytes)` reads them with every value said. The writer reads what it wrote: a scene that a
browser would refuse (a model that is not on the page's own origin, a number out of its range, more than
`SCENE_LIMITS` allow) is a `SceneError` with a code, the part it is about (`models[3]`) and a byte
offset. So is, without an offset, what the bytes could not show: a member that a scene does not have
(`castShadows` is `unknown_field`; the compiler does not see it in a function that is written without
its return type, as above) and a value of another type (`pickable: 0` is `bad_value`). From a page that
is a `500`, and the log has the error.

A model is a glTF binary (`.glb`) the browser fetches from the page's origin. The site serves pages, not
files: with `listener`, the server around it answers for those, as `examples/node-pages` does.

## What it offers

- **Building a tree.** One function per element of the vocabulary (`box`, `text`, `form`,
  `button`, `text_input`, `select`, ...; `switch_`, whose name JavaScript keeps) takes the
  vocabulary's properties by name; `px`, `color` and `rgba` make lengths and colors. A description is checked before anything is
  written, and an error names the node by its path (`/1/0`) and its key. The rules on forms
  (names unique in a form, options only in lists, and so on), on text, links and images (runs
  only in a paragraph or heading, which URLs a page may use, and so on) and on long lists (each
  row once, in order, within the total) are among the checks.
- **Encoding.** `snapshot(desc)` is the canonical first frame. A `Producer` keeps the tree a
  reader holds: `render(desc)` gives a snapshot the first time and a patch after that, the
  same patch the Rust producer writes, which a Rust reader applies.
- **Templates.** `new Producer(limits, level)` is for a reader of that vocabulary level: from 7 on, the
  rows it creates in lists go as uses of templates where that takes fewer bytes, again as the Rust
  producer writes them. The site gives each page the level its browser named, for as long as the page
  is open; without one, and in HTML, there are none. `Template.of(descs)` finds the template that
  several described nodes are uses of and `values(desc)` what fills its holes, for a batch written by
  hand (`encodeOps`).
- **Pages that are read**, as above: `contentPage`, and under it `Article`, `articleParts` (its content
  frames), `articleHtml` and `articleMarkdown`.
- **3D scenes**, as above: `scenePage`, and under it `encodeScene` and `decodeScene`.
- **What needs no logic.** `link` and `link_box` lead to their `href`, which the browser
  follows, and a `scroll` box scrolls: they work on pages without logic too.
- **What the browser does by itself.** A node's looks under the pointer, pressed, focused and disabled
  (`hover_background` and the like), a `disclosure` that shows and hides the node its `toggles` names,
  a text input's `quiet_time` and a `shortcut` are properties: the browser carries them out and
  asks this server for nothing. `shortcutProblem` says why a page may not bind a key.
- **What shows over the page.** A `dialog`, a `popover` and a `menu` are what a `disclosure` toggles:
  the browser opens and closes them, draws them over the page, moves the focus and reads the keys,
  again with no request. A button with `closes` closes the one it is in, and still does what it
  does by itself; `must_answer` is a dialog Escape does not close; `tooltip` is a few words the browser
  shows beside what the user presses; `side`, `side_align` and
  `anchor` say where a popover or menu goes.
- **Reading.** `Tree` applies snapshots and patches whole or not at all, with the reader's
  errors and byte offsets, and writes out the uses of templates in them within the reader's bounds.
  `dump`, `parseOps` and `formatOp` are the text forms.
- **HTML.** `treeHtml(tree)` is the tree's HTML (section 13 of the view format). `pageHtml`
  and `documentMarkdown` are a page's whole HTML and Markdown, as the Rust server writes them.
- **Frame streams.** `FrameWriter`, `pageStream` and `errorStream` write streams at protocol
  major 2. The first frame is a zstd frame, from Node's own zstd where it has one
  (`zlib.zstdCompressSync`) and raw blocks otherwise; both are standard zstd frames. For a
  client that asked for plain frames (`plainFrames`) it goes as it is, and the site gives the
  answer a content coding the client takes: `zstd` where Node has it, else `gzip`.
  The writer refuses what a reader would refuse: frames over 16 MiB, a target over 4096
  bytes, unknown capabilities, frames out of order.
- **Ordinary browsers.** `new Site(pages, { shell: ShellAssets.fromDir(dir) })` serves the wasm
  shell's files (built as [`docs/WEB.md`](../../docs/WEB.md) says) at the same addresses as the Rust
  server, and the HTML of a page with logic loads them: the shell then drives the page here as the
  rweb browser does. The files are read once, compressed once (zstd where Node has it, else gzip) and
  served for good. Their hash is BLAKE3, which Node does not have, so `src/blake3.ts` computes it.
- **A site.** `Site` answers a page request as the Rust server does, without the frames about
  a guest module. It does the same negotiation of HTML, Markdown and frame streams, returns the
  same `Vary`, `Allow` and content types, the same failures (`400`, `404`, `405`, `406`,
  `503` for a declined fetch ahead) and the same messages. Route parameters are
  percent-decoded strictly, up to 16 KiB, with typed errors.
- **Pages with logic**, as above: `livePage`, and under it `Instances` (the table), `answerEvents`
  (the checks of an events request) and `PageRun` (one page, with no HTTP in it).
- **Node.** `serve` and `listener` put a site on Node's `http` module. `serve` closes a connection
  that is silent for two minutes; with `listener` in a server of your own, its `timeout` must be
  longer than `waitBound` and `answerBound`. `site.close()` ends the requests that wait for a change,
  which would otherwise hold up the server's own `close`.

A page without `start` has no logic (type `Page`): `render` gets the path and its route values,
and what it draws is all there is. The rweb browser shows it marked not interactive.

**Not here yet:** calls to server functions (a handler is on the server and calls what it needs),
and the browser's other commands: HTTP requests through it (`origin_get`, `cross_origin_get`), the
clipboard and the file picker. Without the shell's files, and for a page without logic with them too,
an ordinary browser shows HTML that does not respond to input: its links work; a form shows, and what
is typed in it goes nowhere. It never draws a 3D scene. What a user picks in one is not told to the page.

## Generated tables

`src/vocab.ts` and `src/elements.ts` are generated from
[`crates/rweb-view/vocabulary.json`](../../crates/rweb-view/vocabulary.json), and no tag is
typed by hand. After a change to the vocabulary:

```sh
npm run generate          # writes the tables
npm run check-generated   # fails when they are stale (a test checks this too)
```

What the tables cannot say is written by hand, and the compiler names what is missing:

- **A new element** needs its HTML. The build fails in `src/html.ts` with the element's name
  until `shape()` has a case for it, written from section 13 of the view format. A control also
  needs its place in `controlOf()` (`src/tree.ts`), which says what the user changes in it.
- **A new event** needs its reader. The build fails in `src/events.ts` with the event's name
  until `READERS` has it. What it does to a page is a case in `src/live.ts`.
- **A new property** needs nothing more, unless it changes the HTML: then `src/html.ts` changes
  too, and only the comparison with the Rust side notices when it does not.
- **A new type of value**, or a new rule on where nodes may be, is code in `src/values.ts`,
  `src/text.ts` and `src/tree.ts`; a value that may fill a hole of a template is in `src/ops.ts`
  too. The schemes and characters a URL may have are in the tables; `src/url.ts` is the rule that reads them.

## Checks

```sh
npm ci --ignore-scripts   # typescript and @types/node, pinned, nothing else
npm run check-generated
npm test                  # builds the package and the example, then runs Node's test runner
```

The tests read the shared conformance vectors (`crates/rweb-view/vectors/`,
`crates/rweb-protocol/vectors/`, `crates/rweb-server/vectors/`). Rust tests compare
the package with the Rust side. They are ignored by default and run after `npm test`:

```sh
cargo test -p rweb-view --test typescript -- --ignored      # producer, patches, templates, HTML
cargo test -p rweb-browser --test node_pages -- --ignored   # a page without logic, an article and a scene, in the client runtime
cargo test -p rweb-browser --test node_driven -- --ignored  # a page Node drives, next to one Rust drives
# and in the browser's window, drawn without a screen:
cargo test -p rweb-browser --all-features --test gpui node_server -- --ignored
```

`RWEB_NODE` names the `node` they run.
