// Serves the example's pages with Node's own http module: the frame stream to clients that ask
// for it, HTML to an ordinary browser, Markdown to an agent, as the protocol negotiates, and the
// events of the pages whose logic runs here. The models of the 3D page are files next to the site.
//
//   PORT=8080 npm start        (PORT 0, the default, takes any free port)
//
// It prints the address it listens on and how it compresses first frames, then serves until
// it is stopped. `RWEB_ZSTD=raw` writes them as raw zstd blocks even where Node has zstd.
// `RWEB_MAX_PAGES` and `RWEB_IDLE_MS` bound the live pages it keeps: how many are open at once,
// and how long one may be idle. With `RWEB_IDLE_MS=0` a page is gone at its first click.
// `RWEB_SHELL_DIR` is the folder with the wasm shell's files, which the HTML of the pages with
// logic then loads, so that an ordinary browser runs them. The parcels somebody looks at move on
// every 4 seconds, or as many milliseconds as `RWEB_PARCELS_MS` says (0: only when a button on
// the page is pressed).

import { once } from "node:events";
import * as http from "node:http";
import type { AddressInfo } from "node:net";

import { listener, nativeZstdAvailable, ShellAssets, Site } from "../../../sdk/typescript/dist/src/index.js";
import { answerModel } from "./models.js";
import { pages } from "./page.js";
import { moveWatchedParcels } from "./parcel.js";

const port = Number(process.env.PORT ?? "0");
const host = process.env.HOST ?? "127.0.0.1";
if (!Number.isInteger(port) || port < 0 || port > 65535) {
  console.error(`PORT must be a port number, not ${JSON.stringify(process.env.PORT)}`);
  process.exit(2);
}

/** The whole number in environment variable `name`, when it is set. */
function count(name: string): number | undefined {
  const value = process.env[name];
  if (value === undefined) return undefined;
  if (!/^[0-9]{1,9}$/.test(value)) {
    console.error(`${name} must be a whole number, not ${JSON.stringify(value)}`);
    process.exit(2);
  }
  return Number(value);
}

const pageLimits: { maxInstances?: number; idleExpiry?: number } = {};
const maxPages = count("RWEB_MAX_PAGES");
const idle = count("RWEB_IDLE_MS");
if (maxPages !== undefined) pageLimits.maxInstances = maxPages;
if (idle !== undefined) pageLimits.idleExpiry = idle;
const parcelsMoveEvery = count("RWEB_PARCELS_MS") ?? 4000;

const zstd = process.env.RWEB_ZSTD === "raw" ? "raw" : "auto";
const shellDir = process.env.RWEB_SHELL_DIR;
const shell = shellDir === undefined ? undefined : ShellAssets.fromDir(shellDir);
const site = new Site(pages, { zstd, pageLimits, shell });
const answer = listener(site);
const server = http.createServer((req, res) => {
  if (!answerModel(req, res)) answer(req, res);
});
// Longer than an answer to a page's events stays open.
server.timeout = 120_000;
server.listen(port, host);
await once(server, "listening");
const address = server.address() as AddressInfo;
const shown = address.family === "IPv6" ? `[${address.address}]` : address.address;
const method = zstd === "auto" && nativeZstdAvailable() ? "native" : "raw";
console.log(`listening on http://${shown}:${address.port} (zstd: ${method})`);
// (The timer keeps no process alive that has nothing else to do.)
if (parcelsMoveEvery > 0) setInterval(moveWatchedParcels, parcelsMoveEvery).unref();

for (const signal of ["SIGINT", "SIGTERM"] as const) {
  process.once(signal, () => {
    site.close();
    server.close();
    server.closeAllConnections();
  });
}
