// The rweb wasm shell's loader. Every page's HTML loads it as a module script when the server
// serves the shell; the page's content is already in the HTML, so if anything here fails the
// page stays as it is.
//
// The server serves this file next to the generated glue and module under one path named by
// the hash of all three, so the relative URLs below always name files of the same build.
import init from "./rweb_wasm_shell.js";

init({ module_or_path: new URL("./rweb_wasm_shell_bg.wasm", import.meta.url) }).catch(
  (error) => console.error("rweb shell:", error),
);
