// A site: pages on routes, and the answer to each request as the protocol says
// (`docs/PROTOCOL.md`, sections 1 to 4), without HTTP plumbing. `node.ts` connects it to
// Node's `http` module; a test calls `answer` directly.
//
// A page here has no logic: no loader, no guest module, no events. Its render function
// describes the page's view from its route values, and that view is its first frame, its HTML
// and (empty, as a page without a document has) its Markdown. A client that runs pages gets
// the route header and the first frame; nothing on the page answers input.

import type { Desc } from "./build.js";
import { SiteError, ViewError } from "./errors.js";
import { errorStream, pageStream } from "./frames.js";
import { documentHtml, documentMarkdown, pageHtml, type SimpleDocument } from "./html.js";
import { DEFAULT_LIMITS, type Limits } from "./limits.js";
import { Producer } from "./producer.js";
import {
  capabilityMask,
  contentType,
  HEADER_GUESTS,
  HEADER_MODE,
  HEADER_PURPOSE,
  MEDIA_FRAME,
  MEDIA_TEXT,
  negotiate,
  PATH_PREFIX,
  PURPOSE_AHEAD,
  requestMode,
  VARY_PAGE,
  type Capability,
  type Representation,
} from "./protocol.js";
import { compareSpecificity, MAX_PARAM_BYTES, percentDecode, RoutePattern } from "./routes.js";
import type { ZstdMethod } from "./zstd.js";

/** What a page's render function gets: the request's path and its route values. */
export interface PageContext {
  /** The request's path, without its query. */
  readonly path: string;
  /** The route pattern it matched. */
  readonly route: string;
  /**
   * Route value `name` as the path has it, still percent-encoded: what a client's page gets,
   * and what the reference server renders a first frame from, so the same page gives the same
   * frame from either.
   */
  raw(name: string): string;
  /** Route value `name` percent-decoded (every escape was checked before the render). */
  param(name: string): string;
}

/** A page: its route pattern, the capabilities it asks for, and the view it shows. */
export interface Page {
  readonly route: string;
  readonly capabilities?: readonly Capability[];
  /** The page's view. Called once per request; a throw (or a view a reader would refuse) means the page has no first frame, and it is logged once per route. */
  render(ctx: PageContext): Desc;
}

/** How a site answers. */
export interface SiteOptions {
  /** The public origin (`https://example.com`), for the HTML's canonical link. */
  readonly origin?: string;
  /** Whether to answer fetches ahead of a navigation (`X-Rweb-Purpose: ahead`) or decline them with `503`. Served by default. */
  readonly fetchAhead?: "serve" | "decline";
  /** How first frames are compressed: by Node's zstd when it has one (`auto`, the default) or always as raw blocks. */
  readonly zstd?: "auto" | ZstdMethod;
  /** Where a page's failure to render goes (once per route). `console.error` by default. */
  readonly log?: (message: string) => void;
  /** The view format's limits a first frame is kept within. */
  readonly limits?: Limits;
}

/** A request, as the site needs it. */
export interface SiteRequest {
  readonly method: string;
  /** The request target's path, without its query. */
  readonly path: string;
  /** Header values by lowercase name, each repeat its own entry. */
  readonly headers: ReadonlyMap<string, readonly string[]>;
}

/** An answer: status, headers in order, and the body (empty for `HEAD`). */
export interface Answer {
  readonly status: number;
  readonly headers: readonly (readonly [string, string])[];
  readonly body: Uint8Array;
}

const REASONS: Record<number, string> = {
  400: "Bad Request",
  404: "Not Found",
  405: "Method Not Allowed",
  406: "Not Acceptable",
  500: "Internal Server Error",
  503: "Service Unavailable",
};

const encoder = new TextEncoder();

/** A header value is text when every byte is visible ASCII, a space or a tab. */
function isText(v: string): boolean {
  for (let i = 0; i < v.length; i++) {
    const c = v.charCodeAt(i);
    if (c !== 0x09 && (c < 0x20 || c > 0x7e)) return false;
  }
  return true;
}

/** One header's value: `undefined` when absent, `null` when repeated or not text. */
function one(req: SiteRequest, name: string): string | undefined | null {
  const values = req.headers.get(name) ?? [];
  if (values.length === 0) return undefined;
  if (values.length > 1 || !isText(values[0]!)) return null;
  return values[0]!;
}

function plain(status: number, message: string, vary: boolean): Answer {
  const headers: [string, string][] = [["content-type", MEDIA_TEXT]];
  if (vary) headers.push(["vary", VARY_PAGE]);
  return { status, headers, body: encoder.encode(`${message}\n`) };
}

interface BoundPage {
  readonly pattern: RoutePattern;
  readonly capabilities: number;
  readonly render: Page["render"];
}

/** Pages on routes, answering as the protocol says. */
export class Site {
  private readonly pages: BoundPage[];
  private readonly failed = new Set<string>();
  private readonly options: Required<Omit<SiteOptions, "origin">> & { origin: string | undefined };

  /** A site of `pages`. A bad route pattern, or two pages on one pattern, is a `SiteError`. */
  constructor(pages: readonly Page[], options: SiteOptions = {}) {
    const seen = new Set<string>();
    this.pages = pages.map((p) => {
      const pattern = RoutePattern.parse(p.route);
      if (seen.has(pattern.source)) throw new SiteError(`two pages on route \`${pattern.source}\``);
      seen.add(pattern.source);
      if (typeof p.render !== "function") throw new SiteError(`the page on \`${pattern.source}\` has no render function`);
      return { pattern, capabilities: capabilityMask(p.capabilities ?? []), render: p.render };
    });
    this.pages.sort((a, b) => compareSpecificity(a.pattern, b.pattern));
    this.options = {
      origin: options.origin,
      fetchAhead: options.fetchAhead ?? "serve",
      zstd: options.zstd ?? "auto",
      log: options.log ?? ((m) => console.error(m)),
      limits: options.limits ?? DEFAULT_LIMITS,
    };
  }

  /** The answer to `req`. */
  answer(req: SiteRequest): Answer {
    const path = req.path;
    if (path.startsWith(PATH_PREFIX) || path === PATH_PREFIX.slice(0, -1)) return plain(404, "not found", false);
    return this.page(req, path);
  }

  private failure(repr: Representation, path: string, status: number, message: string, head: boolean): Answer {
    let body: Uint8Array;
    if (repr === "frame") body = errorStream(status, message);
    else {
      const reason = REASONS[status] ?? "Error";
      const doc: SimpleDocument = { title: reason, blocks: [{ heading: reason }, { paragraph: message }] };
      body = encoder.encode(repr === "html" ? documentHtml(doc, { path, origin: undefined }) : documentMarkdown(doc));
    }
    return { status, headers: [["content-type", contentType(repr)], ["vary", VARY_PAGE]], body: head ? new Uint8Array() : body };
  }

  private page(req: SiteRequest, path: string): Answer {
    // Several `Accept` headers are one list; one that is not text leaves the request without one.
    const accepts = req.headers.get("accept") ?? [];
    const accept = accepts.length === 0 ? undefined : accepts.every(isText) ? accepts.join(", ") : undefined;
    const repr = negotiate(accept);
    if (repr === undefined) {
      return plain(406, "not acceptable: this page is available as text/html, text/markdown and application/x-rweb-frame", true);
    }
    const head = req.method === "HEAD";
    if (req.method !== "GET" && !head) {
      const a = this.failure(repr, path, 405, "method not allowed", false);
      return { ...a, headers: [...a.headers, ["allow", "GET, HEAD"]] };
    }
    let found: { page: BoundPage; raw: Map<string, string> } | undefined;
    for (const page of this.pages) {
      const raw = page.pattern.match(path);
      if (raw !== undefined) {
        found = { page, raw };
        break;
      }
    }
    if (found === undefined) return this.failure(repr, path, 404, "not found", head);
    const decoded = new Map<string, string>();
    for (const [name, value] of found.raw) {
      const d = percentDecode(value);
      if (!d.ok) {
        const why =
          d.problem === "too_long" ? `is longer than ${MAX_PARAM_BYTES} bytes` : "is not valid percent-encoded UTF-8";
        return this.failure(repr, path, 400, `route parameter \`${name}\` ${why}`, head);
      }
      decoded.set(name, d.value);
    }
    const ctx: PageContext = {
      path,
      route: found.page.pattern.source,
      raw: (name) => {
        const v = found.raw.get(name);
        if (v === undefined) throw new SiteError(`route \`${found.page.pattern.source}\` has no parameter \`${name}\``);
        return v;
      },
      param: (name) => {
        const v = decoded.get(name);
        if (v === undefined) throw new SiteError(`route \`${found.page.pattern.source}\` has no parameter \`${name}\``);
        return v;
      },
    };
    return repr === "frame" ? this.framePage(req, path, found.page, ctx, head) : this.documentPage(repr, path, found.page, ctx, head);
  }

  /** The page's first frame: its snapshot bytes and the tree they build; `undefined` (logged once per route) when it cannot be rendered. */
  private firstFrame(page: BoundPage, ctx: PageContext) {
    try {
      const producer = new Producer(this.options.limits);
      const bytes = producer.render(page.render(ctx)).bytes;
      return { bytes, tree: producer.tree };
    } catch (err) {
      const route = page.pattern.source;
      if (!this.failed.has(route)) {
        this.failed.add(route);
        const why = err instanceof ViewError || err instanceof Error ? err.message : String(err);
        this.options.log(`no first frame for the page at ${route} (logged once per route; the page is served without one): ${why}`);
      }
      return undefined;
    }
  }

  private framePage(req: SiteRequest, path: string, page: BoundPage, ctx: PageContext, head: boolean): Answer {
    const bad = (message: string) => this.failure("frame", path, 400, message, head);
    const modeValue = one(req, HEADER_MODE);
    if (modeValue === null) return bad("X-Rweb-Mode must be one header of text");
    const mode = requestMode(modeValue);
    if (mode === undefined) return bad(`bad X-Rweb-Mode: ${HEADER_MODE} must be \`full\` or \`frame\``);
    const purpose = one(req, HEADER_PURPOSE);
    if (purpose === null) return bad("X-Rweb-Purpose must be one header of text");
    if (purpose !== undefined) {
      if (purpose.trim() !== PURPOSE_AHEAD || mode !== "frame") {
        return bad(`X-Rweb-Purpose must be \`${PURPOSE_AHEAD}\`, on a frame-only request`);
      }
      if (this.options.fetchAhead === "decline") {
        const a = plain(503, "this server does not answer fetches ahead of a navigation", true);
        return { ...a, headers: [a.headers[0]!, ["cache-control", "no-store"], a.headers[1]!] };
      }
    }
    // A page here has no guest module, so the modules a client holds change nothing; the header is still checked.
    if (one(req, HEADER_GUESTS) === null) return bad("X-Rweb-Guests must be one header of text");
    const headers: [string, string][] = [["content-type", MEDIA_FRAME], ["vary", VARY_PAGE]];
    if (head) return { status: 200, headers, body: new Uint8Array() };
    const frame = this.firstFrame(page, ctx);
    const body = pageStream(page.pattern.source, page.capabilities, frame?.bytes, mode === "frame", this.options.zstd);
    return { status: 200, headers, body };
  }

  private documentPage(repr: Representation, path: string, page: BoundPage, ctx: PageContext, head: boolean): Answer {
    // A page without a loader has no document: its Markdown is empty, its HTML holds its first frame.
    const text = repr === "html" ? pageHtml(this.firstFrame(page, ctx)?.tree, { path, origin: this.options.origin }) : documentMarkdown({ blocks: [] });
    const body = encoder.encode(text);
    return { status: 200, headers: [["content-type", contentType(repr)], ["vary", VARY_PAGE]], body: head ? new Uint8Array() : body };
  }
}
