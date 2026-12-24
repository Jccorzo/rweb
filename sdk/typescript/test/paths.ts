// Where the tests find the files the repository shares between implementations.

import { fileURLToPath } from "node:url";
import * as path from "node:path";

/** The package's folder (tests run from `dist/test`). */
export const PACKAGE_ROOT = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "..", "..");

/** The repository's root. */
export const REPO_ROOT = path.resolve(PACKAGE_ROOT, "..", "..");

/** The view format's conformance vectors, read where they are. */
export const VECTORS = path.join(REPO_ROOT, "crates", "rweb-view", "vectors");

/** The rows of `Accept` headers and frame streams, read where they are. */
export const FRAME_ROWS = path.join(REPO_ROOT, "crates", "rweb-protocol", "vectors", "frames.json");

/** The scenes and their bytes, read where they are. */
export const SCENE_ROWS = path.join(REPO_ROOT, "crates", "rweb-protocol", "vectors", "scene.json");

/** The rows of the wasm shell's files and of a page that loads them, read where they are. */
export const SHELL_ROWS = path.join(REPO_ROOT, "crates", "rweb-server", "vectors", "shell.json");
