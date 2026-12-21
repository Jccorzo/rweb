// The rweb wasm shell's worker: holds one instance of a page's guest module and runs one call
// at a time (docs/WEB.md). The shell ends the worker when a call runs longer than the page may.
//
// {t: "init", module, max}  -> {t: "ready", memory} or {t: "failed", message}
// {t: "call", export, input} -> {t: "done", code, message, over, output, memory}
//
// `message` is null unless the call failed; `over` says it failed for handing over more than
// `max` bytes; `memory` is the guest's memory size after it. Every range the guest gives is
// checked before anything is read or copied.
let exports, memory, max, parts, length, over;
let inCall = false;

const output = (ptr, len) => {
  if (!inCall) throw new Error("`rweb.output` outside a call");
  ptr >>>= 0;
  len >>>= 0;
  if (length + len > max) {
    over = true;
    throw new Error("the output limit");
  }
  if (ptr + len > memory.buffer.byteLength) throw new Error("`rweb.output` past the end of memory");
  parts.push(new Uint8Array(memory.buffer, ptr, len).slice());
  length += len;
};

onmessage = ({ data }) => {
  if (data.t === "init") {
    max = data.max;
    try {
      exports = new WebAssembly.Instance(data.module, { rweb: { output } }).exports;
      memory = exports.memory;
      postMessage({ t: "ready", memory: memory.buffer.byteLength });
    } catch (error) {
      postMessage({ t: "failed", message: String(error) });
    }
    return;
  }
  parts = [];
  length = 0;
  over = false;
  const input = new Uint8Array(data.input);
  let code = 0;
  let message = null;
  try {
    const ptr = exports.rweb_alloc(input.length) >>> 0;
    if (ptr === 0 || ptr + input.length > memory.buffer.byteLength) {
      message = `\`rweb_alloc(${input.length})\` gave ${ptr}, not a buffer of ${input.length} bytes in memory`;
    } else {
      new Uint8Array(memory.buffer, ptr, input.length).set(input);
      inCall = true;
      code = exports[data.export](ptr, input.length) | 0;
    }
  } catch (error) {
    message = String(error);
  }
  inCall = false;
  const bytes = new Uint8Array(length);
  let at = 0;
  for (const part of parts) {
    bytes.set(part, at);
    at += part.length;
  }
  parts = [];
  postMessage(
    { t: "done", code, message, over, output: bytes, memory: memory.buffer.byteLength },
    [bytes.buffer],
  );
};
