// The rweb wasm shell's loader. The server loads it as a module script on a page a guest runs;
// the page's content is already in the HTML, so if anything here fails the page stays as it is.
//
// The server serves it next to the shell's other files under one path named by the hash of
// them all, so the relative URLs below always name files of the same build.
//
// Before the shell's module is in, it starts the guest's worker, starts compiling the guest
// module the head preloads, and keeps the first clicks on the page's buttons; then it hands all
// of that to the shell, and every later click. Everything it loads the head already asked for:
// the worker's source is written into this file when the shell is built, so starting the
// worker costs no request.
import init, { boot } from "./rweb_wasm_shell.js";

performance.mark("rweb-loader");

// `worker.js`, as a string: `tools/rweb-shell-build` puts it in place of this placeholder.
const WORKER_SOURCE = "@rweb-worker-source@";

const MAX_EARLY_CLICKS = 64;
const main = document.querySelector("main");
const early = [];
let dropped = 0;
let deliver = (node) => (early.length < MAX_EARLY_CLICKS ? early.push(node) : dropped++);

// The node id of the button an event happened in, if it is one of the page's.
const button = (event) => {
  const target = event.target instanceof Element ? event.target : null;
  const found = target && target.closest("[data-rweb-node][role=button]");
  return found && main.contains(found) ? found.getAttribute("data-rweb-node") : null;
};
if (main) {
  main.addEventListener("click", (event) => {
    const node = button(event);
    if (node !== null) {
      event.preventDefault();
      deliver(node);
    }
  });
  main.addEventListener("keydown", (event) => {
    const node = (event.key === "Enter" || event.key === " ") && !event.repeat && button(event);
    if (node) {
      event.preventDefault();
      deliver(node);
    }
  });
}

// The module at `url`, compiled as its bytes arrive, and its bytes (the shell reads the
// module's interface from them): one fetch, the one the head's preload made.
const compiled = new Map();
const compile = (url) => {
  if (!compiled.has(url)) {
    compiled.set(
      url,
      fetch(url).then((response) => {
        if (!response.ok) throw new Error(`${url} answered ${response.status}`);
        const copy = response.clone();
        return Promise.all([WebAssembly.compileStreaming(response), copy.arrayBuffer()]);
      }),
    );
  }
  return compiled.get(url);
};
const preloaded = document.querySelector('link[rel="preload"][href^="/_rweb/guest/"]');
if (preloaded) compile(preloaded.getAttribute("href")).catch(() => {});

const worker = new Worker(
  URL.createObjectURL(new Blob([WORKER_SOURCE], { type: "text/javascript" })),
);

init({ module_or_path: new URL("./rweb_wasm_shell_bg.wasm", import.meta.url) })
  .then(() => {
    const page = boot(worker, compile, early, dropped);
    deliver = (node) => page.click(node);
  })
  .catch((error) => {
    worker.terminate();
    console.error("rweb shell:", error);
  });
