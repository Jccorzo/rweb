// The loader's side of a page that runs on its server (`boot.js`): it asks for the page's stream
// once, before the shell's module is in, and every instance that names is either the shell's or
// left; of a page that scrolls: the shell looks once per frame, and is told whether the browser
// scrolls still; of the keys a page declares: the one listener, and what it leaves to the
// browser; and of what the page shows over itself: which keys, presses and closings the shell is
// asked about first; and of whether anybody sees the page. Run with Node 20 or later, which it needs nothing beside:
//
//     node --test apps/rweb-wasm-shell/js/boot.test.mjs
//
// The loader runs as it is, but for its one import, among the few browser objects its loading
// path uses. The test holds the shell's module and every answer until it lets them in.
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { test } from "node:test";
import { setImmediate as settled } from "node:timers/promises";

const file = (path) => readFileSync(new URL(path, import.meta.url), "utf8");

const IMPORT = 'import init, { boot } from "./rweb_wasm_shell.js";';
const source = file("./boot.js");
assert.equal(source.split(IMPORT).length, 2, "the loader imports the shell's glue, once");
const PARTS = [
  "init",
  "boot",
  "document",
  "location",
  "addEventListener",
  "fetch",
  "Request",
  "Worker",
  "performance",
  "console",
  "navigator",
  "requestAnimationFrame",
  "setTimeout",
  "clearTimeout",
  "history",
  "Element",
  "HTMLDialogElement",
];
const load = new Function(
  ...PARTS,
  source.replace(IMPORT, "").replaceAll("import.meta.url", '"http://app.test/shell/boot.js"'),
);

// A page's stream that names its instance `tok_en-1`, and one that names none (the protocol's
// vectors).
const vectors = JSON.parse(file("../../../crates/rweb-protocol/vectors/frames.json"));
const stream = (name) => {
  const row = vectors.streams.find((s) => s.name === name);
  return Uint8Array.from(Buffer.from(row.bytes, "hex"));
};
const NAMED = stream("a page its server drives, for a client that asked for plain frames");
const UNNAMED = stream("a page without logic, plain");
const TOKEN = "tok_en-1";
const DRIVEN = { v: 1, runs: "server" };

// Lets what was started go on until `done`.
const until = async (done) => {
  for (let i = 0; i < 1000 && !done(); i++) await settled();
  assert.ok(done(), `never: ${done}`);
};

// An element of the page: a node of its view, `inside` another.
class Element {
  constructor(node, inside = null, over = false) {
    Object.assign(this, { node, inside, over });
  }
  matches(selector) {
    if (selector === ":modal") return this.modal === true;
    if (selector === "[data-rweb-node]") return this.node !== null;
    if (selector.startsWith("[data-rweb-over]")) return this.over;
    return selector.split(", ").some((s) => s === `${this.localName}[data-rweb-node]`);
  }
  closest(selector) {
    return this.matches(selector) ? this : (this.inside?.closest(selector) ?? null);
  }
  contains(element) {
    for (let e = element; e; e = e.inside) if (e === this) return true;
    return false;
  }
  getAttribute() {
    return this.node;
  }
}
class HTMLDialogElement extends Element {}

const later = () => {
  let settle;
  const promise = new Promise((resolve, reject) => {
    settle = { resolve, reject };
  });
  return { promise, ...settle };
};

// The loader on a page with this boot data; `guest`: the head preloads a guest module; `main`: the
// page's element, if it has one; `platform`: the machine, as the browser names it.
const page = ({ data = DRIVEN, guest = false, main = null, platform = "Linux x86_64" } = {}) => {
  const listeners = {};
  const p = {
    requests: [],
    answer: later(),
    module: later(),
    booted: [],
    hidden: 0,
    looks: 0,
    // The state of the tab's history entry the page is at, as the page before left it.
    state: null,
    // Whether the page shows, as the browser has it, and as the shell was told.
    visibility: "visible",
    visible: [],
    // What waits for the browser to draw next, and the timers that run, by name.
    frames: [],
    timers: new Map(),
    boot(...args) {
      p.booted.push(args);
      const say = (what) => (...args) => void p.told.push([what, ...args]);
      return {
        hide: () => p.hidden++,
        show() {},
        click() {},
        look: () => p.looks++,
        key: (...key) => p.key(...key),
        over: (key) => p.told.push(["over", key]) > 0 && p.takes.includes(key),
        press: say("press"),
        follow: say("follow"),
        closed: say("closed"),
        visible: (shown) => p.visible.push(shown),
      };
    },
    // What the shell was told of what is over the page, and the keys that do something there.
    told: [],
    takes: [],
    // The node a key activates, as the shell says it: none.
    key: () => undefined,
    body: {},
    // The loader's events: what it does about one is done when this returns.
    fire: (name, event = {}) => listeners[name](event),
    // The browser draws: how often the shell looked before it did.
    draws: () => {
      const before = p.looks;
      for (const frame of p.frames.splice(0)) frame();
      return p.looks - before;
    },
    // The time of the timers that run is over.
    passes: () => {
      const timers = [...p.timers.values()];
      p.timers.clear();
      for (const timer of timers) timer();
    },
    // The requests that say an instance is left, by its name.
    left: () => p.requests.filter((r) => r.headers["x-rweb-leave"]).map((r) => r.headers["x-rweb-page"]),
    // The request for the page's stream.
    asked: () => p.requests.filter((r) => r.url === "/orders/1/actions?x=1"),
    // The answer comes in, in these chunks.
    answers: (...chunks) => {
      const body = new ReadableStream({
        start(c) {
          for (const chunk of chunks) c.enqueue(chunk);
          c.close();
        },
      });
      p.answer.resolve(
        new Response(body, { headers: { "content-type": "application/x-rweb-frame" } }),
      );
    },
  };
  const request = (url, init = {}) => ({ url, ...init });
  const text = typeof data === "string" ? data : JSON.stringify(data);
  const preload = { getAttribute: () => "/_rweb/guest/abc.wasm" };
  load(
    () => p.module.promise,
    (...args) => p.boot(...args),
    {
      querySelector: (selector) => {
        if (selector === "main") return main;
        return guest && selector.startsWith("link") ? preload : null;
      },
      getElementById: () => (data === null ? null : { textContent: text }),
      addEventListener: (name, listener) => (listeners[`document ${name}`] = listener),
      body: p.body,
      get visibilityState() {
        return p.visibility;
      },
    },
    { pathname: "/orders/1/actions", search: "?x=1" },
    (name, listener) => (listeners[name] = listener),
    (what, init) => {
      const r = typeof what === "string" ? request(what, init) : what;
      p.requests.push(r);
      if (r.method === "POST") return Promise.resolve(new Response());
      r.signal?.addEventListener("abort", () => p.answer.reject(new Error("aborted")));
      return p.answer.promise;
    },
    function Request(url, init) {
      return request(url, init);
    },
    class Worker {
      terminate() {}
    },
    { mark() {} },
    { error() {} },
    { platform },
    (frame) => p.frames.push(frame),
    (timer) => {
      const name = {};
      p.timers.set(name, timer);
      return name;
    },
    (name) => p.timers.delete(name),
    {
      get state() {
        return p.state;
      },
      replaceState: (state) => (p.state = state),
    },
    Element,
    HTMLDialogElement,
  );
  return p;
};

test("a page its server runs is asked for once, before the shell's module is in", async () => {
  const p = page();
  assert.equal(p.requests.length, 1);
  const [asked] = p.asked();
  assert.deepEqual(asked.headers, {
    accept: "application/x-rweb-frame;frames=plain;level=7",
    "x-rweb-mode": "full",
  });
  assert.deepEqual([asked.cache, asked.redirect, asked.mode], ["no-store", "error", "same-origin"]);
  p.module.resolve();
  await settled();
  const [, , , , handed] = p.booted[0];
  p.answers(NAMED);
  assert.deepEqual(await handed.answer, {
    status: 200,
    type: "application/x-rweb-frame",
    bytes: NAMED,
  });
  // The shell's now: leaving it is the shell's to say.
  p.fire("pagehide");
  await settled();
  assert.deepEqual([p.hidden, p.requests.length, p.left()], [1, 1, []]);
});

test("nothing is asked for a page that a guest runs, or that nothing runs", () => {
  const guest = { data: { v: 1, guest: {} }, guest: true };
  for (const p of [page(guest), page({ data: null }), page({ data: "{" }), page({ data: "null" })]) {
    assert.deepEqual(p.asked(), []);
  }
});

test("a shell that cannot start leaves the instance, named before or after", async () => {
  for (const namedFirst of [true, false]) {
    const p = page();
    if (namedFirst) p.answers(NAMED);
    await settled();
    assert.deepEqual(p.left(), [], "it may still be used");
    p.module.reject(new Error("no module"));
    await settled();
    if (!namedFirst) {
      assert.deepEqual(p.left(), []);
      p.answers(NAMED);
    }
    await until(() => p.left().length > 0);
    assert.deepEqual(p.left(), [TOKEN]);
    p.fire("pagehide");
    await settled();
    assert.deepEqual(p.left(), [TOKEN], "once");
  }
});

test("what the page before left is taken away when no shell starts", async () => {
  const left = { "rweb-kept": "again\n/orders/1/actions?x=1\nAAAA" };
  const fails = () => {
    throw new Error("no page here");
  };
  // The module does not load; it does, and does not start; so too once a text is composed.
  for (const [boot, composes] of [[undefined, false], [fails, false], [fails, true]]) {
    const heard = {};
    const main = { addEventListener: (name, listener) => (heard[name] = listener) };
    const p = page({ main });
    p.state = left;
    if (boot) p.boot = boot;
    if (composes) heard.compositionstart({});
    if (boot) p.module.resolve();
    else p.module.reject(new Error("no module"));
    await settled();
    if (composes) {
      assert.equal(p.state, left, "the shell may still start");
      heard.compositionend({});
    }
    assert.equal(p.state, null);
  }
  // Nothing else that is there is touched, and a shell that starts takes its own.
  const other = page();
  const theirs = { theirs: 1 };
  other.state = theirs;
  other.module.reject(new Error("no module"));
  await settled();
  assert.equal(other.state, theirs);
  const starts = page();
  starts.state = left;
  starts.module.resolve();
  await settled();
  assert.equal(starts.state, left);
});

test("a page left before the shell is in leaves its instance, or stops asking", async () => {
  const named = page();
  named.answers(NAMED);
  await settled();
  named.fire("pagehide");
  assert.deepEqual(named.left(), [TOKEN], "said while the page still can");
  assert.equal(named.requests[1].keepalive, true);
  const early = page();
  early.fire("pagehide");
  assert.equal(early.asked()[0].signal.aborted, true);
  // Shown again from memory, the shell comes in and is given nothing: it asks for itself.
  for (const p of [named, early]) {
    p.module.resolve();
    await settled();
    assert.equal(p.booted[0][4], undefined);
  }
});

test("a stream the shell gives up is left as soon as it is named", async () => {
  const p = page();
  p.module.resolve();
  await settled();
  p.booted[0][4].giveUp();
  assert.deepEqual(p.left(), []);
  p.answers(NAMED);
  await until(() => p.left().length > 0);
  assert.deepEqual(p.left(), [TOKEN]);
});

test("the name is found however the stream is cut, and a stream without one names none", async () => {
  const cut = page();
  cut.answers(...Array.from(NAMED, (byte) => Uint8Array.of(byte)));
  cut.module.reject(new Error("no module"));
  await until(() => cut.left().length > 0);
  assert.deepEqual(cut.left(), [TOKEN]);
  const none = page();
  none.module.resolve();
  none.answers(UNNAMED);
  await settled();
  assert.deepEqual((await none.booted[0][4].answer).bytes, UNNAMED);
  none.booted[0][4].giveUp();
  assert.deepEqual(none.left(), []);
});

test("a stream that never names its instance is read no further than its bound", async () => {
  const p = page();
  const chunk = new Uint8Array(1 << 20);
  let pulled = 0;
  const body = new ReadableStream({
    pull(c) {
      pulled++;
      c.enqueue(chunk);
    },
  });
  p.answer.resolve(new Response(body));
  p.module.resolve();
  await settled();
  await assert.rejects(p.booted[0][4].answer, /too long/);
  assert.ok(pulled < 20, `${pulled} chunks`);
});

// A page with one node, 7, and what was done to it; `presses` a key on `target`, and says whether
// the page took it from the browser.
const keyed = (options) => {
  const inside = {};
  const clicks = [];
  const main = {
    addEventListener() {},
    contains: (element) => element === inside,
    querySelector: (selector) => ({ click: () => clicks.push(selector) }),
  };
  const p = page({ ...options, main });
  const asked = [];
  p.key = (...key) => {
    asked.push(key);
    return key[0] === "b" ? 7 : undefined;
  };
  const presses = (key, more = {}) => {
    const did = [];
    p.fire("document keydown", {
      key,
      target: p.body,
      metaKey: false,
      ctrlKey: false,
      shiftKey: false,
      altKey: false,
      preventDefault: () => did.push("prevented"),
      stopPropagation: () => did.push("stopped"),
      ...more,
    });
    return did.length > 0;
  };
  return { p, inside, clicks, asked, presses };
};
const NODE_7 = '[data-rweb-node="7"]';

test("a key the page bound clicks its node, once however long it is held", async () => {
  const { p, inside, clicks, presses } = keyed();
  assert.equal(presses("b"), false, "nobody knows the page's keys before the shell is in");
  p.module.resolve();
  await settled();
  assert.equal(presses("b"), true);
  assert.deepEqual(clicks, [NODE_7]);
  assert.equal(presses("b", { repeat: true }), true);
  assert.deepEqual(clicks, [NODE_7]);
  assert.equal(presses("b", { target: inside }), true);
  assert.deepEqual(clicks, [NODE_7, NODE_7]);
});

test("a key no node is bound to, and one pressed elsewhere or composing, are the browser's", async () => {
  const { p, clicks, presses } = keyed();
  p.module.resolve();
  await settled();
  assert.equal(presses("c"), false);
  assert.equal(presses("b", { isComposing: true }), false);
  assert.equal(presses("b", { target: {} }), false, "in a field the site put beside the page");
  assert.deepEqual(clicks, []);
});

test("the platform's modifier is command on Apple's machines and control on others", async () => {
  for (const [platform, metaKey, ctrlKey, secondary] of [
    ["MacIntel", true, false, true],
    ["MacIntel", false, true, false],
    ["iPhone", true, false, true],
    ["Linux x86_64", false, true, true],
    ["Win32", true, false, false],
  ]) {
    const { p, asked, presses } = keyed({ platform });
    p.module.resolve();
    await settled();
    presses("b", { metaKey, ctrlKey, shiftKey: true });
    // The other one of the two is a modifier no key of a page has.
    assert.deepEqual(asked, [["b", secondary, true, !secondary]], platform);
  }
});

test("the shell looks once before the browser draws, and once more when it is done scrolling", async () => {
  const p = page();
  p.fire("scroll");
  assert.equal(p.draws(), 0, "it is not in yet");
  p.fire("scrollend");
  p.draws();
  p.module.resolve();
  await settled();
  const { look, scrolling } = p.booted[0][5];
  look();
  p.fire("load");
  p.fire("resize");
  assert.deepEqual([p.draws(), p.draws(), scrolling()], [1, 0, false]);
  // The browser says that it is done, or does not know how to: then no scrolling for a while does.
  const silent = () => {
    p.passes();
    assert.deepEqual([scrolling(), p.draws()], [true, 0], "it may tell of more before it draws");
  };
  for (const ends of [() => p.fire("scrollend"), silent]) {
    for (let i = 0; i < 3; i++) {
      p.fire("scroll");
      p.fire("scroll");
      assert.deepEqual([scrolling(), p.draws(), p.draws(), p.timers.size], [true, 1, 0, 1]);
    }
    ends();
    assert.deepEqual([scrolling(), p.draws(), p.draws(), p.timers.size], [false, 1, 0, 0]);
  }
});

test("a page too busy to hear of the scrolling does not take the browser for done", async () => {
  const p = page();
  p.module.resolve();
  await settled();
  const { scrolling } = p.booted[0][5];
  p.draws();
  for (let i = 0; i < 3; i++) {
    p.fire("scroll");
    p.draws();
    // The page worked for longer than the while: it hears of the scrolling before the next frame.
    p.passes();
    assert.equal(scrolling(), true);
  }
  p.fire("scroll");
  assert.deepEqual([p.draws(), scrolling()], [1, true]);
  // Nor does it when the browser said so meanwhile, and scrolls something again.
  p.passes();
  p.fire("scrollend");
  p.fire("scroll");
  assert.deepEqual([p.draws(), scrolling(), p.timers.size], [1, true, 1]);
});

test("the shell is told whether the user did anything in the page before it started", async () => {
  for (const [event, touched] of [
    ["scroll", false],
    ["resize", false],
    ["wheel", true],
    ["touchstart", true],
    ["pointerdown", true],
    ["keydown", true],
  ]) {
    const p = page();
    p.fire(event);
    p.module.resolve();
    await settled();
    assert.equal(p.booted[0][5].touched(), touched, event);
  }
});

// A page of a button (2) that holds a menu (3) with a link (4), a dialog (5) with a text (6), and
// nothing else; `fires` an event on one of its elements, or beside the page.
const covered = async () => {
  const listeners = {};
  const main = new Element(null);
  main.addEventListener = (name, listener) => (listeners[name] ??= []).push(listener);
  const button = Object.assign(new Element("2", main), { localName: "button" });
  const menu = Object.assign(new Element("3", button, true), { localName: "div" });
  const link = Object.assign(new Element("4", menu), { localName: "a" });
  const dialog = Object.assign(new HTMLDialogElement("5", main, true), { localName: "dialog" });
  const text = Object.assign(new Element("6", dialog), { localName: "span" });
  const p = page({ main });
  const fires = (name, target, at = {}) => {
    let prevented = false;
    const event = { ...at, target, preventDefault: () => (prevented = true) };
    for (const listener of listeners[name] ?? []) listener(event);
    return prevented;
  };
  return { p, fires, button, menu, link, dialog, text };
};

test("a key does what it does in what is open before it is a key of the page's own", async () => {
  const { p, clicks, asked, presses } = keyed();
  p.takes = ["b", "Escape"];
  assert.equal(presses("Escape"), false, "nothing opens before the shell is in");
  p.module.resolve();
  await settled();
  assert.equal(presses("Escape"), true);
  assert.equal(presses("b"), true);
  assert.deepEqual([p.told, asked, clicks], [[["over", "Escape"], ["over", "b"]], [], []]);
  // A key held with another is no letter and no Escape.
  p.told = [];
  assert.equal(presses("b", { ctrlKey: true }), true);
  assert.deepEqual([p.told, asked.length], [[], 1]);
});

test("the shell hears of every press, on what of the page or on nothing of it", async () => {
  const { p, menu, text } = await covered();
  const presses = (target) => p.fire("document pointerdown", { target });
  presses(menu);
  p.module.resolve();
  await settled();
  for (const target of [menu, text, new Element("9"), {}]) presses(target);
  assert.deepEqual(p.told, [["press", "3"], ["press", "6"], ["press", undefined], ["press", undefined]]);
});

test("a menu's link closes it, and is no click on the button around it", async () => {
  const { p, fires, button, menu, link } = await covered();
  p.module.resolve();
  await settled();
  assert.equal(fires("click", link), false, "the browser follows it");
  assert.equal(fires("click", menu), false);
  assert.deepEqual(p.told, [["follow", "4"]]);
  assert.equal(fires("click", button), true);
});

test("only the shell closes a dialog: the browser asks, or the shell is told", async () => {
  const { p, fires, dialog, text } = await covered();
  p.module.resolve();
  await settled();
  assert.equal(fires("cancel", dialog), true);
  assert.equal(fires("cancel", text), false, "a file input's, say");
  fires("close", dialog);
  // One the shell showed again meanwhile.
  dialog.modal = true;
  fires("close", dialog);
  assert.deepEqual(p.told, [["over", "Escape"], ["closed", "5"]]);
});

test("a press beside a dialog leaves the focus where it is, and one in it does what it does", async () => {
  const { fires, menu, dialog, text } = await covered();
  dialog.getBoundingClientRect = () => ({ left: 100, right: 300, top: 50, bottom: 150 });
  const at = (clientX, clientY) => ({ clientX, clientY });
  for (const beside of [at(99, 100), at(300, 100), at(200, 49), at(200, 150)])
    assert.equal(fires("mousedown", dialog, beside), true);
  assert.equal(fires("mousedown", dialog, at(100, 50)), false);
  assert.equal(fires("mousedown", text, at(120, 60)), false);
  assert.equal(fires("mousedown", menu, at(0, 0)), false);
});

test("the shell knows whether its page shows, from its start on", async () => {
  for (const [at, first] of [
    ["visible", true],
    ["hidden", false],
  ]) {
    const p = page();
    p.visibility = at;
    // Before the shell is in there is nobody to tell.
    p.fire("document visibilitychange");
    assert.deepEqual(p.visible, []);
    p.module.resolve();
    await settled();
    assert.deepEqual(p.visible, [first]);
    for (const now of ["hidden", "visible"]) {
      p.visibility = now;
      p.fire("document visibilitychange");
    }
    assert.deepEqual(p.visible, [first, false, true]);
  }
});
