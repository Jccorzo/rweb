// The rweb wasm shell's loader. The server loads it as a module script on an interactive page;
// the page's content is already in the HTML, so if anything here fails the page stays as it is.
//
// The server serves it next to the shell's other files under one path named by the hash of
// them all, so the relative URLs below always name files of the same build.
//
// Before the shell's module is in, it keeps the first clicks on the page's buttons and, when the
// head preloads a guest module, starts compiling it and starts the guest's worker (a page that
// runs on its server has neither); then it hands all of that to the shell, and every later click
// and what the user does with the page's controls. Everything it loads the head already asked
// for: the worker's source is written into this file when the shell is built, so starting the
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

// The element of the page's an event happened in, matching `selector`.
const within = (event, selector) => {
  const target = event.target instanceof Element ? event.target : null;
  const found = target && target.closest(selector);
  return found && main.contains(found) ? found : null;
};
// The node id of the button an event happened in, if it is one of the page's: a box with a
// click handler, or a `<button>`. A link inside such a box is not part of it: the browser
// follows it, with nothing sent to the page.
const button = (event) => {
  const found = within(
    event,
    "[data-rweb-node][role=button], button[data-rweb-node], a[data-rweb-node]",
  );
  return found && found.localName !== "a" ? found.getAttribute("data-rweb-node") : null;
};
// The node id of the element of the page an event happened in.
const node = (event) => {
  const found = within(event, "[data-rweb-node]");
  return found ? found.getAttribute("data-rweb-node") : null;
};
// What the user does with the page's controls before the shell is in is not kept here: the
// elements hold it (what was typed, checked, chosen, focused), and the shell reads it from
// them when it takes the page over. Only an input method's uncommitted text is no value yet: the
// shell starts once it is committed or gone (`start`).
let page = null;
let composing = false;
let start = null;
const textual = (t) =>
  t instanceof HTMLTextAreaElement || (t instanceof HTMLInputElement && t.type === "text");
if (main) {
  main.addEventListener("click", (event) => {
    const node = button(event);
    if (node !== null) {
      event.preventDefault();
      deliver(node);
    }
  });
  main.addEventListener("keydown", (event) => {
    const t = event.target;
    if (event.key === "Enter" && t instanceof HTMLInputElement && t.type === "text") {
      // Enter in a single-line input: never the form's own submit; the shell decides.
      event.preventDefault();
      const n = node(event);
      if (n === null || event.isComposing || event.repeat) return;
      if (page) page.enter(n);
      else {
        // Before the shell is in, Enter is a click on the form's submitting button.
        const submit = t.form && t.form.querySelector("button[type=submit][data-rweb-node]");
        if (submit && !submit.disabled) deliver(submit.getAttribute("data-rweb-node"));
      }
      return;
    }
    // A `<button>` clicks itself on Enter and space.
    if (t instanceof HTMLButtonElement) return;
    const n = (event.key === "Enter" || event.key === " ") && !event.repeat && button(event);
    if (n) {
      event.preventDefault();
      deliver(n);
    }
  });
  // Without the shell (or with it) a form never submits by itself.
  main.addEventListener("submit", (event) => event.preventDefault());
  main.addEventListener("input", (event) => {
    const n = node(event);
    if (page && n !== null && textual(event.target)) page.input(n, event.target.value);
  });
  main.addEventListener("change", (event) => {
    const t = event.target;
    const n = node(event);
    if (!page || n === null) return;
    if (t instanceof HTMLInputElement && t.type === "checkbox") page.checked(n, t.checked);
    else if (t instanceof HTMLInputElement && t.type === "radio" && t.checked)
      page.choose(n, t.value);
    else if (t instanceof HTMLSelectElement) page.choose(n, t.value);
  });
  main.addEventListener("focusin", (event) => {
    const n = node(event);
    if (page && n !== null) page.focus(n);
  });
  main.addEventListener("focusout", (event) => {
    const next = event.relatedTarget;
    if (page && !(next instanceof Element && main.contains(next))) page.blur();
  });
  main.addEventListener("compositionstart", (event) => {
    composing = true;
    const n = node(event);
    if (page && n !== null && textual(event.target)) page.compose(n, true);
  });
  main.addEventListener("compositionend", (event) => {
    composing = false;
    if (start) return start();
    const n = node(event);
    if (page && n !== null && textual(event.target)) {
      page.compose(n, false);
      // The committed text, whether or not an input event follows.
      page.input(n, event.target.value);
    }
  });
}

// The page's own keys (docs/VIEW.md, section 16): one listener for them all, first to see a key
// pressed on the page. The shell says which node a key activates, if any, and the node is
// clicked; the key does nothing else then, and one held down does it once. The keys that are the
// browser's no page can bind, so none is taken from it.
const apple = /^(Mac|iP)/.test(navigator.platform);
document.addEventListener(
  "keydown",
  (event) => {
    const t = event.target;
    const here = t === document.body || t === document.documentElement || (main && main.contains(t));
    if (!page || !here || event.isComposing) return;
    const [secondary, other] = apple ? [event.metaKey, event.ctrlKey] : [event.ctrlKey, event.metaKey];
    const n = page.key(event.key, secondary, event.shiftKey, other || event.altKey);
    if (n === undefined) return;
    event.preventDefault();
    event.stopPropagation();
    if (!event.repeat) main.querySelector(`[data-rweb-node="${n}"]`).click();
  },
  true,
);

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

const worker = preloaded
  ? new Worker(URL.createObjectURL(new Blob([WORKER_SOURCE], { type: "text/javascript" })))
  : undefined;

// The page is left, or shown again as it was when it was left.
addEventListener("pagehide", () => page && page.hide());
addEventListener("pageshow", (event) => event.persisted && page && page.show());

init({ module_or_path: new URL("./rweb_wasm_shell_bg.wasm", import.meta.url) })
  .then(() => {
    start = () => {
      start = null;
      page = boot(worker, compile, early, dropped);
      deliver = (node) => page.click(node);
    };
    if (!composing) start();
  })
  .catch((error) => {
    if (worker) worker.terminate();
    console.error("rweb shell:", error);
  });
