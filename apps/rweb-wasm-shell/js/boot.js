// The rweb wasm shell's loader. The server loads it as a module script on an interactive page;
// the page's content is already in the HTML, so if anything here fails the page stays as it is.
//
// The server serves it next to the shell's other files under one path named by the hash of
// them all, so the relative URLs below always name files of the same build.
//
// Before the shell's module is in, it keeps the first clicks on the page's buttons and starts what
// runs the page: when the head preloads a guest module, it starts compiling it and starts the
// guest's worker; a page that runs on its server has neither, and is asked for there. Then it
// hands all of that to the shell, and every later click and what the user does with the page's
// controls. Everything else it loads the head already asked for: the worker's source is written
// into this file when the shell is built, so starting the worker costs no request.
import init, { boot } from "./rweb_wasm_shell.js";

performance.mark("rweb-loader");

// `worker.js`, as a string: `tools/rweb-shell-build` puts it in place of this placeholder.
const WORKER_SOURCE = "@rweb-worker-source@";

const MAX_EARLY_CLICKS = 64;
const main = document.querySelector("main");
const early = [];
let dropped = 0;
let deliver = (node) => (early.length < MAX_EARLY_CLICKS ? early.push(node) : dropped++);

// The element of the page's an event happened in, matching `selector`. What is over the page is in
// none of the elements around it: a menu declared in a button is no part of the button.
const within = (event, selector) => {
  const target = event.target instanceof Element ? event.target : null;
  const found = target && target.closest(selector);
  const over = target && target.closest("[data-rweb-over], dialog[data-rweb-node]");
  return found && main.contains(found) && (!over || over.contains(found)) ? found : null;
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
      return;
    }
    // The browser follows a link; one in a menu closes it.
    const link = page && within(event, "a[data-rweb-node]");
    if (link) page.follow(link.getAttribute("data-rweb-node"));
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

// What the page shows over itself (docs/VIEW.md, section 18) closes when the pointer is pressed
// outside it, wherever that is.
document.addEventListener(
  "pointerdown",
  (event) => {
    if (page) page.press(main && main.contains(event.target) ? (node(event) ?? undefined) : undefined);
  },
  true,
);
// The shell alone closes a dialog, so the browser is not to: it asks first (`cancel`), and where it
// closed one all the same, the shell is told.
main?.addEventListener(
  "cancel",
  (event) => {
    if (!(event.target instanceof HTMLDialogElement)) return;
    event.preventDefault();
    if (page) page.over("Escape");
  },
  true,
);
main?.addEventListener(
  "close",
  (event) => {
    const closed = event.target instanceof HTMLDialogElement && !event.target.matches(":modal");
    if (page && closed) page.closed(event.target.getAttribute("data-rweb-node"));
  },
  true,
);

// A press beside a dialog, on what dims the page, does nothing. The browser would take the focus from
// what has it in the dialog.
main?.addEventListener("mousedown", (event) => {
  if (!(event.target instanceof HTMLDialogElement)) return;
  const { left, right, top, bottom } = event.target.getBoundingClientRect();
  const { clientX: x, clientY: y } = event;
  if (x < left || x >= right || y < top || y >= bottom) event.preventDefault();
});

// The page's own keys (docs/VIEW.md, section 17): one listener for them all, first to see a key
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
    // What a key does in what is open comes first.
    if (!event.metaKey && !event.ctrlKey && !event.altKey && page.over(event.key)) {
      event.preventDefault();
      event.stopPropagation();
      return;
    }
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

// What shows of a long list may have moved: the shell looks at it once before the browser draws
// next, however much moved (`look` is also what the shell asks for a look with).
let looking = false;
const look = () => {
  if (looking) return;
  looking = true;
  requestAnimationFrame(() => {
    looking = false;
    if (page) page.look();
  });
};
// The browser scrolls until it says that it is done (a key glides, a finger's momentum runs out)
// or, when it does not say so, until it told of no scrolling for a while. The shell looks once more
// then, since until then it scrolls nothing itself. It tells of scrolling before it draws: a page
// that was busy for longer than the while has not heard of any yet, and waits for the next drawing.
const DONE_AFTER_MS = 150;
let scrolls;
const scrolling = () => scrolls !== undefined;
const scrolled = () => {
  clearTimeout(scrolls);
  const silence = setTimeout(() => {
    requestAnimationFrame(() => {
      if (scrolls === silence) done();
    });
  }, DONE_AFTER_MS);
  scrolls = silence;
  look();
};
const done = () => {
  clearTimeout(scrolls);
  scrolls = undefined;
  look();
};
addEventListener("scroll", scrolled, { capture: true, passive: true });
addEventListener("scrollend", done, { capture: true, passive: true });
addEventListener("load", look, true);
addEventListener("resize", look);
// The user did something in this document: it stays where it is then, wherever the one it was loaded
// in place of was scrolled to.
let touched = false;
const touch = () => {
  touched = true;
};
for (const type of ["keydown", "pointerdown", "touchstart", "wheel"]) {
  addEventListener(type, touch, { capture: true, passive: true, once: true });
}
// What the shell knows of the window (`View` in web.rs).
const view = { look, scrolling, touched: () => touched };

// A page that runs on its server is asked for here, while the shell's module is on its way: the
// request for its frame stream, which makes the page's instance there and names it
// (docs/PROTOCOL.md, sections 4.10 and 4.11). There is one per page view, and one holder at a
// time answers for its instance: this loader, until the shell takes it (`takeStream`). A holder
// with no use for it gives it up: the server is told that the instance is left, now or as soon
// as its name is in.
const SERVER_PAGE = 0x46;
// More than a stream may hold before it names its instance.
const MAX_STREAM = 17 << 20;

// What is in of the stream in `response`, up to the frame that names the instance or its end,
// and the name. The shell reads the same bytes, and is the judge of them.
const readStream = async (response) => {
  const type = response.headers.get("content-type");
  const reader = response.body.getReader();
  let bytes = new Uint8Array(0);
  let name = null;
  // The first frame starts after the stream's header.
  let at = 6;
  while (name === null) {
    const { done, value } = await reader.read();
    if (done) break;
    const more = new Uint8Array(bytes.length + value.length);
    more.set(bytes);
    more.set(value, bytes.length);
    bytes = more;
    if (bytes.length > MAX_STREAM) {
      reader.cancel();
      throw new Error("the page's stream is too long");
    }
    // A frame: its kind, its length in memory and here, and its payload. The one that names the
    // instance starts with the name's length.
    const view = new DataView(bytes.buffer);
    while (at + 9 <= bytes.length) {
      const end = at + 9 + view.getUint32(at + 5, true);
      if (bytes[at] === SERVER_PAGE) {
        if (end > bytes.length) break;
        const named = bytes.subarray(at + 13, at + 13 + view.getUint32(at + 9, true));
        name = new TextDecoder().decode(named);
        reader.cancel();
        break;
      }
      at = end;
    }
  }
  return { answer: { status: response.status, type, bytes }, name };
};

const askForStream = () => {
  const aborting = new AbortController();
  let name = null;
  let wanted = true;
  const leave = async () => {
    if (wanted || name === null) return;
    const headers = { "x-rweb-page": name, "x-rweb-leave": "1" };
    name = null;
    const init = { method: "POST", headers, mode: "same-origin", keepalive: true };
    try {
      await fetch(new Request("/_rweb/page", init));
    } catch {
      // The server ends an instance nobody asks about, too.
    }
  };
  const request = new Request(location.pathname + location.search, {
    headers: { accept: "application/x-rweb-frame;frames=plain;level=7", "x-rweb-mode": "full" },
    mode: "same-origin",
    cache: "no-store",
    redirect: "error",
    signal: aborting.signal,
  });
  const answer = fetch(request)
    .then(readStream)
    .then((read) => {
      name = read.name;
      leave();
      return read.answer;
    });
  answer.catch(() => {});
  return {
    answer,
    giveUp: () => {
      wanted = false;
      leave();
    },
    // Nothing is read once the page is gone: an answer still on its way is not waited for, and
    // the server ends what it could not send.
    abort: () => aborting.abort(),
  };
};

// Whether the boot data says that the page runs on its server.
const driven = () => {
  try {
    return JSON.parse(document.getElementById("rweb-boot").textContent).runs === "server";
  } catch {
    return false;
  }
};
const stream = !preloaded && driven() ? askForStream() : undefined;
let held = stream;
const takeStream = () => {
  const taken = held;
  held = undefined;
  return taken;
};
const giveUpStream = () => takeStream()?.giveUp();

// The user may see the page, or not: a tab behind another asks its server for nothing, and is not
// called by its timers.
const visible = () => {
  if (page) page.visible(document.visibilityState !== "hidden");
};
document.addEventListener("visibilitychange", visible);

// The page is left, or shown again as it was when it was left.
addEventListener("pagehide", () => {
  if (page) page.hide();
  giveUpStream();
  stream?.abort();
});
addEventListener("pageshow", (event) => event.persisted && page && page.show());

// No shell runs the page: it stays as the server wrote it. What the page before left for a shell
// (`WebPlatform::keep`) is taken away, as one that starts takes it.
const failed = (error) => {
  giveUpStream();
  if (worker) worker.terminate();
  if (history.state?.["rweb-kept"] !== undefined) history.replaceState(null, "");
  console.error("rweb shell:", error);
};
init({ module_or_path: new URL("./rweb_wasm_shell_bg.wasm", import.meta.url) })
  .then(() => {
    start = () => {
      start = null;
      try {
        page = boot(worker, compile, early, dropped, takeStream(), view);
      } catch (error) {
        failed(error);
        return;
      }
      visible();
      deliver = (node) => page.click(node);
    };
    if (!composing) start();
  })
  .catch(failed);
