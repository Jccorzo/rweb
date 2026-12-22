// The keys a page may bind (`docs/VIEW.md`, section 17): how a `shortcut` is written, and what
// `aria-keyshortcuts` says of one. The keys it may name and the ones it may not take are the
// vocabulary's lists.

import { RESERVED_KEYS, SHORTCUT_KEYS, TYPED_SHORTCUT_KEYS } from "./vocab.js";

const OWNERS = {
  browser: "it is a shortcut of the browser's",
  page: "the browser does something with it in every page",
  web: "web browsers do something with it",
} as const;

interface Shortcut {
  readonly secondary: boolean;
  readonly shift: boolean;
  readonly key: string;
}

/** The key `chord` names, or why a page may not bind it. */
function parse(chord: string): Shortcut | string {
  const owner = RESERVED_KEYS.get(chord);
  if (owner !== undefined) return OWNERS[owner];
  const [, secondary, shift, key] = /^(secondary-)?(shift-)?(.*)$/s.exec(chord)!;
  const named = SHORTCUT_KEYS.includes(key!) || (shift === undefined && TYPED_SHORTCUT_KEYS.includes(key!));
  if (!named) return "it is no key a shortcut may name";
  return { secondary: secondary !== undefined, shift: shift !== undefined, key: key! };
}

/** Why a page may not bind `chord` as a `shortcut`; `undefined` when it may. */
export function shortcutProblem(chord: string): string | undefined {
  const s = parse(chord);
  return typeof s === "string" ? s : undefined;
}

/** What `aria-keyshortcuts` says of the `shortcut` `chord`: with `secondary-`, both the keys it is, since which one depends on where the page is read. `undefined` for one a page may not bind. */
export function ariaShortcut(chord: string): string | undefined {
  const s = parse(chord);
  if (typeof s === "string") return undefined;
  const key = `${s.shift ? "Shift+" : ""}${s.key[0]!.toUpperCase()}${s.key.slice(1)}`;
  return s.secondary ? `Control+${key} Meta+${key}` : key;
}
