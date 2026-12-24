# Pages written in TypeScript

Pages for the rweb browser, written in TypeScript with [`sdk/typescript`](../../sdk/typescript)
and served by Node's own `http` module. Nothing here is compiled to WebAssembly, and no code of
a page reaches the browser: the pages with logic run in this server, one instance for each
browser that has one open.

| Page | What it shows |
|---|---|
| `/basket` | A heading and text with a link, which the browser follows; a counter; a list whose rows a click removes; a form that the page checks, with its error; a button that refuses who is not signed in; a line the browser shows and hides, of which the page hears once; a long list that holds the rows in view; a box and a text input that no handler hears of, which stay as the user left them (`src/basket.ts`) |
| `/note` | A note kept in the browser's store for this origin, and a link that the page follows itself (`src/note.ts`) |
| `/orders/{id}/parcel` | Where the parcel of an order is, for `id` from 1 to 999. It changes while you look: every few seconds, or when a button in any open window moves it on (`src/parcel.ts`) |
| `/hello/{name}` | A page without logic: its first frame is all there is (`src/page.ts`) |
| `/guide` | An article: headings, a list in a list, a quote, a table, code. It is sent as content: no logic, no instance, and HTML with no script (`src/guide.ts`) |
| `/handbook/{chapters}` | A long article of 1 to 2,000 chapters, sent a screen at a time (`src/guide.ts`) |
| `/showroom` | A 3D scene: parcels on a floor under a shader sky, which turns by itself and which the user can turn (`src/showroom.ts`). Its two models are made when the server starts (`src/models.ts`). In an ordinary browser, and for an agent, it is the same in words |

`src/server.ts` serves them, and the models at `/models/parcel.glb` and `/models/floor.glb`: a site
answers for its pages, and what files a page needs the server around it answers for.

## Running it

With Node 20 or later, from the root of the repository:

```sh
cd sdk/typescript && npm ci --ignore-scripts && npm run build && cd ../..
PORT=8080 node examples/node-pages/dist/server.js
cargo run -p rweb-browser --features gpui -- localhost:8080/basket
```

With the wasm shell's files, built as [`docs/WEB.md`](../../docs/WEB.md) says, the pages with logic
run in an ordinary browser too:

```sh
RWEB_SHELL_DIR=target/rweb-shell PORT=8080 node examples/node-pages/dist/server.js
# then open http://127.0.0.1:8080/basket
```

| Variable | What it sets | Default |
|---|---|---|
| `PORT`, `HOST` | where it listens; port 0 is any free one, which it prints | `0`, `127.0.0.1` |
| `RWEB_MAX_PAGES` | how many pages may be open at once | 1024 |
| `RWEB_IDLE_MS` | how long a page may be idle before it ends, in milliseconds | 10 minutes |
| `RWEB_PARCELS_MS` | how often the parcels somebody looks at move on, in milliseconds; 0: only when a button is pressed | 4000 |
| `RWEB_ZSTD=raw` | first frames as raw zstd blocks, also where Node has zstd | Node's zstd |
| `RWEB_SHELL_DIR` | the folder with the wasm shell's files | none: an ordinary browser gets HTML only |

## What it does not do

- **It signs nobody in.** "Empty the basket" asks for a cookie named `session` and takes any
  value: it is there to show where a page checks who is asking (each click, by the click's own
  cookies), not how. Without the cookie the page ends, and says why.
- **It keeps nothing.** A basket belongs to one open page. Loading the page again starts a new
  one, and so does a restart of the server. A parcel is the same for everybody, until the server
  stops.
- **Without the wasm shell's files it does nothing in an ordinary browser** but show its pages and
  follow their links. There they are HTML that does not respond to input. `/note` keeps its note
  there only as long as the page is open, with the shell too.
- **It draws no 3D in an ordinary browser.** `/showroom` is an article there, with the shell too.
- **It is one process, over plain HTTP**, for this machine.

`apps/rweb-browser/tests/node_driven.rs` drives `/basket` in the browser next to the same page
written in Rust, and `/orders/{id}/parcel` next to the page of the orders example, and compares what
the two servers answer. `apps/rweb-browser/tests/node_pages.rs` compares `/hello/{name}`, `/guide` and
`/showroom` in the same way, with its models, and reads a long `/handbook`.
