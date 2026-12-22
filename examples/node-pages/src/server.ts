// Serves the example's page with Node's own http module: the frame stream to clients that ask
// for it, HTML to an ordinary browser, Markdown to an agent, as the protocol negotiates.
//
//   PORT=8080 npm start        (PORT 0, the default, takes any free port)
//
// It prints the address it listens on, then serves until it is stopped.

import { serve, Site } from "../../../sdk/typescript/dist/src/index.js";
import { pages } from "./page.js";

const port = Number(process.env.PORT ?? "0");
const host = process.env.HOST ?? "127.0.0.1";
if (!Number.isInteger(port) || port < 0 || port > 65535) {
  console.error(`PORT must be a port number, not ${JSON.stringify(process.env.PORT)}`);
  process.exit(2);
}

const { server, address } = await serve(new Site(pages), port, host);
const shown = address.family === "IPv6" ? `[${address.address}]` : address.address;
console.log(`listening on http://${shown}:${address.port}`);

for (const signal of ["SIGINT", "SIGTERM"] as const) {
  process.once(signal, () => {
    server.close();
    server.closeAllConnections();
  });
}
