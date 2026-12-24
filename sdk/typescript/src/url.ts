// The URLs a page or document may lead to or load (`docs/VIEW.md`, section 15): relative, or of a
// scheme of the vocabulary's list. One definition, for the `url` properties of a tree and for
// the links of a page's HTML. And the addresses a page's models load from (`docs/SCENE.md`,
// section 4), which are on its own origin.

import { DEFAULT_LIMITS } from "./limits.js";
import { URL_CHARACTERS, URL_SCHEMES } from "./vocab.js";
import { utf8, utf8Length } from "./wire.js";

function urlChar(c: string): boolean {
  return /^[A-Za-z0-9]$/.test(c) || URL_CHARACTERS.includes(c);
}

/** Whether `text` is relative or has a scheme of the list. */
function schemeAllowed(text: string): boolean {
  const end = text.search(/[/?#]/);
  const head = end < 0 ? text : text.slice(0, end);
  const colon = head.indexOf(":");
  return colon < 0 || URL_SCHEMES.includes(head.slice(0, colon).toLowerCase());
}

/** Why `text` is not a URL a tree may hold, exactly as it is; `undefined` when it is one. It may not be empty, nor hold a character that must be percent-encoded, nor have another scheme, nor start with `//` (another host, with no scheme said). */
export function urlProblem(text: string): string | undefined {
  if (text.length === 0) return "it is empty";
  for (const c of text) if (!urlChar(c)) return `it holds ${JSON.stringify(c)}, which must be percent-encoded`;
  if (!schemeAllowed(text)) return `it is not relative and its scheme is none of ${URL_SCHEMES.join(", ")}`;
  if (text.startsWith("//")) return "it names another host without a scheme";
  return undefined;
}

/** A URL that is safe to follow from a page (relative, or of a scheme of the list), with control characters and white space removed and every other character a URL cannot hold percent-encoded; `undefined` for any other scheme. */
export function safeUrl(url: string): string | undefined {
  const cleaned = [...url].filter((c) => !/^[\p{Cc}\p{White_Space}]$/u.test(c)).join("");
  if (!schemeAllowed(cleaned)) return undefined;
  let out = "";
  for (const c of cleaned) {
    if (urlChar(c)) out += c;
    else for (const b of utf8(c)) out += `%${b.toString(16).toUpperCase().padStart(2, "0")}`;
  }
  return out;
}

/** Whether `text` is a path on the origin of the page that names it (`/models/a.glb`): it starts with one `/` (`//` names another host), is no longer than a URL may be, and holds no white space, control character or backslash. */
export function isOriginPath(text: string): boolean {
  return /^\/(?!\/)/.test(text) && !/[\\\p{Cc}\p{White_Space}]/u.test(text) && utf8Length(text) <= DEFAULT_LIMITS.maxUrlBytes;
}
