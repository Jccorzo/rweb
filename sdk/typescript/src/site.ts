// A site: pages on routes, and the answer to each request as the protocol says
// (`docs/PROTOCOL.md`, sections 1 to 4 and 11), without HTTP plumbing. `node.ts` connects it to
// Node's `http` module; a test calls `answer` directly.
//
// A page is one of four. A `Page` has no logic: its render function describes its view from its
// route values, and nothing on it answers input. A `LivePage` has a state, made for each
// request, and handlers that run here while someone has it open. Either way the view is the
// page's first frame, its HTML and (empty, as a page without a document has) its Markdown. A
// `ContentPage` is read: its article goes a screen at a time, and is its Markdown too. A
// `ScenePage` is a 3D scene for a browser that reads one, and for everybody else a page that is
// read, whose article says what the scene shows.

import { Article, articleParts, FIRST_FLIGHT_BYTES, PART_BYTES, type ArticlePart, type ContentPage } from "./article.js";
import { articleMarkdown } from "./articletext.js";
import type { Desc } from "./build.js";
import type { Clock } from "./clock.js";
import { LoadError, Refusal, SiteError, ViewError } from "./errors.js";
import { answerEvents } from "./exchange.js";
import { codingFor, type Coding } from "./coding.js";
import { errorStream, failedPageStream, FrameWriter, livePageStream, pageStream, scenePageStream, type FrameForm } from "./frames.js";
import { articleHtml, documentHtml, documentMarkdown, pageHtml, type SimpleDocument } from "./html.js";
import { Instances } from "./instances.js";
import { DEFAULT_LIMITS, DEFAULT_PAGE_LIMITS, type Limits, type PageLimits } from "./limits.js";
import { PageRun, type LivePage } from "./live.js";
import { Producer } from "./producer.js";
import {
  askedLevel,
  askedScene,
  capabilityMask,
  contentType,
  HEADER_GUESTS,
  HEADER_MODE,
  HEADER_PURPOSE,
  MEDIA_FRAME,
  negotiate,
  PAGE_PATH,
  PATH_PREFIX,
  plainFrames,
  PURPOSE_AHEAD,
  requestMode,
  SHELL_PREFIX,
  VARY_PAGE,
  type Capability,
  type Representation,
} from "./protocol.js";
import { isText, one, pageRequest, plain, type Answer, type BodyStream, type SiteRequest } from "./request.js";
import { compareSpecificity, MAX_PARAM_BYTES, percentDecode, RoutePattern } from "./routes.js";
import { encodeScene, SCENE_VERSION, type ScenePage } from "./scene.js";
import { ShellFiles, type ShellAssets } from "./shell.js";
import { ELEMENTS } from "./vocab.js";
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

/** A page without logic: its route pattern, the capabilities it asks for, and the view it shows. */
export interface Page {
  readonly route: string;
  /** What makes a page a `LivePage`. */
  readonly start?: undefined;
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
  /** The wasm shell's files (`ShellAssets.fromDir`): the HTML of a page with logic then loads them, and an ordinary browser runs the page. Without them (the default) no page has a script. */
  readonly shell?: ShellAssets | undefined;
  /** How first frames are compressed: by Node's zstd when it has one (`auto`, the default) or always as raw blocks. For a client that asked for plain frames, whether the answer as a whole may be; and whether the shell's files are. */
  readonly zstd?: "auto" | ZstdMethod;
  /** Where a page's failure to render goes (once per route). `console.error` by default. */
  readonly log?: (message: string) => void;
  /** The view format's limits what a page shows is kept within. */
  readonly limits?: Limits;
  /** The bounds of the live pages people have open; what is left out has its default. */
  readonly pageLimits?: Partial<PageLimits>;
  /** What the live pages' expiry and time bounds are read from. The system's clock by default. */
  readonly clock?: Clock;
}

const REASONS: Record<number, string> = {
  400: "Bad Request",
  401: "Unauthorized",
  403: "Forbidden",
  404: "Not Found",
  405: "Method Not Allowed",
  406: "Not Acceptable",
  409: "Conflict",
  410: "Gone",
  500: "Internal Server Error",
  503: "Service Unavailable",
};

const encoder = new TextEncoder();

interface BoundPage {
  readonly pattern: RoutePattern;
  readonly capabilities: number;
  readonly page: Page | LivePage<unknown> | ContentPage | ScenePage;
}

function isLive(page: BoundPage["page"]): page is LivePage<unknown> {
  return page.start !== undefined;
}

/** Whether it draws a view. A page that does is no page of another kind, whatever else it holds: a `scene` or a `content` in it is its own. */
function draws(page: BoundPage["page"]): boolean {
  return page.start !== undefined || page.render !== undefined;
}

function isScene(page: BoundPage["page"]): page is ScenePage {
  return !draws(page) && "scene" in page && typeof page.scene === "function";
}

function isContent(page: BoundPage["page"]): page is ContentPage {
  return !draws(page) && !isScene(page) && "content" in page;
}

/** A page that shows a scene as the page that is read which it is for whoever reads no scene. */
function inWords(page: ScenePage): ContentPage {
  return { route: page.route, content: (ctx) => page.describe(ctx) };
}

/** A body of `parts`, each made when it is asked for. */
function inParts(parts: Iterator<Uint8Array, void>): BodyStream {
  return {
    next: async () => parts.next().value ?? undefined,
    // Nobody but its client gives it up.
    dropped: new AbortController().signal,
  };
}

/** A page's state for one request, or the status and message of why there is none. */
type Started = { readonly ok: true; readonly state: unknown } | { readonly ok: false; readonly status: number; readonly message: string };

/** How a request's client takes a frame stream: with plain frames or compressed ones, the level of the vocabulary it reads and the version of the written form of a scene (each 0 when it says none). */
interface Asked {
  readonly plainForm: boolean;
  readonly level: number;
  readonly scene: number;
}

/** A frame stream's answer: how its first frame goes, and what every stream sent as it is wrapped in. */
interface Carried {
  readonly form: FrameForm;
  answer(stream: Uint8Array): Answer;
}

/** A live page as a site takes it: the type of its state is between the page's own functions. */
export type AnyLivePage = LivePage<any>;

/** Pages on routes, answering as the protocol says. */
export class Site {
  private readonly pages: BoundPage[];
  /** What was logged once already. */
  private readonly said = new Set<string>();
  private readonly options: Required<Omit<SiteOptions, "origin" | "pageLimits" | "clock" | "shell">> & { origin: string | undefined; pageLimits: PageLimits };
  private readonly open: Instances;
  private readonly shell: ShellFiles | undefined;

  /** A site of `pages`. A bad route pattern, or two pages on one pattern, is a `SiteError`. */
  constructor(pages: readonly (Page | AnyLivePage | ContentPage | ScenePage)[], options: SiteOptions = {}) {
    const seen = new Set<string>();
    this.pages = pages.map((page) => {
      const pattern = RoutePattern.parse(page.route);
      if (seen.has(pattern.source)) throw new SiteError(`two pages on route \`${pattern.source}\``);
      seen.add(pattern.source);
      const shows = isScene(page) ? page.scene : isContent(page) ? page.content : page.render;
      if (typeof shows !== "function") throw new SiteError(`the page on \`${pattern.source}\` has no render function`);
      if (isScene(page) && typeof page.describe !== "function") throw new SiteError(`the page on \`${pattern.source}\` has a scene and no \`describe\` function, for whoever gets no scene`);
      return { pattern, capabilities: capabilityMask(page.capabilities ?? []), page };
    });
    this.pages.sort((a, b) => compareSpecificity(a.pattern, b.pattern));
    this.options = {
      origin: options.origin,
      fetchAhead: options.fetchAhead ?? "serve",
      zstd: options.zstd ?? "auto",
      log: options.log ?? ((m) => console.error(m)),
      limits: options.limits ?? DEFAULT_LIMITS,
      pageLimits: { ...DEFAULT_PAGE_LIMITS, ...options.pageLimits },
    };
    this.shell = options.shell === undefined ? undefined : new ShellFiles(options.shell, this.options.zstd);
    this.open = new Instances({ limits: this.options.limits, pageLimits: this.options.pageLimits, clock: options.clock });
  }

  /** How many live pages are open. */
  get openPages(): number {
    return this.open.size;
  }

  /** Ends every live page that is open: its browser loads it again when it next asks. */
  close(): void {
    this.open.close();
  }

  /** The answer to `req`. */
  async answer(req: SiteRequest): Promise<Answer> {
    const path = req.path;
    if (path === PAGE_PATH) return answerEvents(req, this.open, this.options.pageLimits);
    if (this.shell !== undefined && path.startsWith(SHELL_PREFIX)) return this.shell.answer(req);
    if (path.startsWith(PATH_PREFIX) || path === PATH_PREFIX.slice(0, -1)) return plain(404, "not found", false);
    return this.page(req, path);
  }

  private once(about: string, message: string): void {
    if (this.said.has(about)) return;
    this.said.add(about);
    this.options.log(message);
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

  private async page(req: SiteRequest, path: string): Promise<Answer> {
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
    return repr === "frame" ? this.framePage(req, path, found.page, ctx, { plainForm: plainFrames(accept), level: askedLevel(accept) ?? 0, scene: askedScene(accept) ?? 0 }, head) : this.documentPage(req, repr, path, found.page, ctx, head);
  }

  /** Runs `render`: its snapshot's bytes, for a client of vocabulary level `level`, and the tree they build; `undefined` (logged once per route) when there is no view. */
  private firstFrame(page: BoundPage, render: () => Desc, level: number) {
    try {
      const producer = new Producer(this.options.limits, level);
      const bytes = producer.render(render()).bytes;
      return { bytes, tree: producer.tree };
    } catch (err) {
      const route = page.pattern.source;
      const why = err instanceof ViewError || err instanceof Error ? err.message : String(err);
      this.once(`render ${route}`, `no first frame for the page at ${route} (logged once per route; the page is served without one): ${why}`);
      return undefined;
    }
  }

  /** The state of a live page for `req`, which is asked for once per request, whatever the representation. */
  private async start(req: SiteRequest, page: LivePage<unknown>, ctx: PageContext): Promise<Started> {
    try {
      return { ok: true, state: await page.start({ ...ctx, request: pageRequest(req) }) };
    } catch (err) {
      return this.notStarted(ctx, err, "its start failed");
    }
  }

  /** What a page that could not be loaded is answered with. Only what the page's code said for the user is told; the rest is for the log. */
  private notStarted(ctx: PageContext, err: unknown, what: string): Started & { ok: false } {
    if (err instanceof Refusal) return { ok: false, status: 403, message: err.message.toWellFormed() };
    if (err instanceof LoadError) return { ok: false, status: err.status, message: err.message.toWellFormed() };
    this.options.log(`cannot load ${ctx.path} (${ctx.route}): ${what}: ${err instanceof Error ? (err.stack ?? err.message) : String(err)}`);
    return { ok: false, status: 500, message: "the page failed on its server" };
  }

  /** The article of a page that is read, for `req`, or why there is none. */
  private async article(req: SiteRequest, page: ContentPage, ctx: PageContext): Promise<{ readonly ok: true; readonly article: Article } | (Started & { ok: false })> {
    try {
      return { ok: true, article: new Article(await page.content({ ...ctx, request: pageRequest(req) })) };
    } catch (err) {
      return this.notStarted(ctx, err, "its content failed");
    }
  }

  /** The bytes of a page's scene, for `req`, or why there are none. */
  private async scene(req: SiteRequest, page: ScenePage, ctx: PageContext): Promise<{ readonly ok: true; readonly bytes: Uint8Array } | (Started & { ok: false })> {
    try {
      return { ok: true, bytes: encodeScene(await page.scene({ ...ctx, request: pageRequest(req) })) };
    } catch (err) {
      return this.notStarted(ctx, err, "its scene failed");
    }
  }

  /** The frames of a page that is read: its first screen, then the rest as the client takes it. */
  private async contentFrames(req: SiteRequest, page: ContentPage, ctx: PageContext, { plainForm, level }: Asked, frameOnly: boolean, headers: [string, string][], head: boolean): Promise<Answer> {
    // A coding that can end with each part, so that the client can read what it has.
    const coding = plainForm ? codingFor(req.headers.get("accept-encoding") ?? [], this.options.zstd) : undefined;
    const coded = coding?.name === "zstd" ? coding : undefined;
    if (coded !== undefined) headers.push(["content-encoding", coded.name]);
    const answer = (stream: Uint8Array): Answer => ({ status: 200, headers, body: coded === undefined ? stream : coded.code(stream) });
    if (head) return { status: 200, headers, body: new Uint8Array() };
    const reads = level >= ELEMENTS.article.level;
    const failed = (status: number, message: string) => answer(failedPageStream(ctx.route, 0, status, message, frameOnly, reads));
    const made = await this.article(req, page, ctx);
    if (!made.ok) return failed(made.status, made.message);
    const { article } = made;
    const form = plainForm ? "plain" : this.options.zstd;
    if (!reads) {
      // A client that does not know these elements draws what each says to draw in its place, as a page without logic.
      if (article.tree.size > this.options.limits.maxNodes) return failed(500, "this page is too long for this version of the browser");
      return answer(pageStream(ctx.route, 0, article.snapshot, frameOnly, form));
    }
    const w = new FrameWriter(frameOnly, true).routeHeader(ctx.route, 0);
    const parts = articleParts(article, this.options.zstd);
    const write = ({ batches, zstd, last }: ArticlePart) => {
      w.content(batches, form, zstd);
      if (last) w.contentEnd();
      return w.take();
    };
    const first = parts.next().value!;
    const start = write(first);
    if (first.last || frameOnly) return answer(start);
    const all = function* () {
      yield start;
      for (const part of parts) yield write(part);
    };
    const code = function* () {
      for (const part of all()) yield coded === undefined ? part : coded.code(part);
    };
    return { status: 200, headers, body: new Uint8Array(), stream: inParts(code()) };
  }

  private async framePage(req: SiteRequest, path: string, page: BoundPage, ctx: PageContext, asked: Asked, head: boolean): Promise<Answer> {
    const { plainForm } = asked;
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
    const frameOnly = mode === "frame";
    const { page: p } = page;
    const headers: [string, string][] = [["content-type", MEDIA_FRAME], ["vary", plainForm ? `${VARY_PAGE}, Accept-Encoding` : VARY_PAGE]];
    if (isContent(p)) return this.contentFrames(req, p, ctx, asked, frameOnly, headers, head);
    // What other clients read of a scene is one SDK's own encoding: they get the page in words.
    if (isScene(p) && asked.scene < SCENE_VERSION) return this.contentFrames(req, inWords(p), ctx, asked, frameOnly, headers, head);
    const live = isLive(p);
    // It names a page that is one browser's.
    if (live && !frameOnly) headers.push(["cache-control", "no-store"]);
    // Plain frames are compressed, if at all, all together: the answer is.
    const coding: Coding | undefined = plainForm ? codingFor(req.headers.get("accept-encoding") ?? [], this.options.zstd) : undefined;
    if (coding !== undefined) headers.push(["content-encoding", coding.name]);
    if (head) return { status: 200, headers, body: new Uint8Array() };
    const carried: Carried = {
      form: plainForm ? "plain" : this.options.zstd,
      answer: (stream) => ({ status: 200, headers, body: coding === undefined ? stream : coding.code(stream) }),
    };
    if (isScene(p)) {
      const made = await this.scene(req, p, ctx);
      return carried.answer(made.ok ? scenePageStream(ctx.route, made.bytes, frameOnly, carried.form) : failedPageStream(ctx.route, 0, made.status, made.message, frameOnly, true));
    }
    if (live && !frameOnly) return this.openPage(req, page, p, ctx, asked.level, carried);
    let render = () => p.render(ctx as never);
    if (live) {
      const started = await this.start(req, p, ctx);
      if (!started.ok) return carried.answer(failedPageStream(ctx.route, page.capabilities, started.status, started.message, true));
      render = () => p.render(started.state);
    }
    const frame = this.firstFrame(page, render, asked.level);
    return carried.answer(pageStream(ctx.route, page.capabilities, frame?.bytes, frameOnly, carried.form));
  }

  /** The full stream of a live page: a new instance's first frame and its token, or, in their place, why there is none. The instance is for a client of vocabulary level `level` as long as it is there: no later request says one. */
  private async openPage(req: SiteRequest, bound: BoundPage, page: LivePage<unknown>, ctx: PageContext, level: number, carried: Carried): Promise<Answer> {
    const failed = (status: number, message: string) => carried.answer(failedPageStream(ctx.route, bound.capabilities, status, message, false));
    const started = await this.start(req, page, ctx);
    if (!started.ok) return failed(started.status, started.message);
    const { limits, pageLimits, log } = this.options;
    const run = new PageRun(page, ctx, started.state, { limits, level, pageLimits, log, note: (about, message) => this.once(`${about} ${ctx.route}`, message) });
    let frame: Uint8Array;
    try {
      frame = run.first();
    } catch (err) {
      const e = this.notStarted(ctx, err, "its first render failed");
      return failed(e.status, e.message);
    }
    const token = this.open.add(run, one(req, "host") ?? "");
    if (token === undefined) {
      this.once("full", `${pageLimits.maxInstances} live pages are open and none of them is idle, which is as many as may be: more are refused (logged once)`);
      return failed(503, "the server holds as many pages as it may");
    }
    try {
      run.opened(pageRequest(req));
      const body = livePageStream(ctx.route, bound.capabilities, frame, token, run.working || run.pending || run.watching || run.end !== undefined, carried.form);
      return { ...carried.answer(body), undelivered: () => this.open.forget(token) };
    } catch (err) {
      this.open.forget(token);
      throw err;
    }
  }

  private async documentPage(req: SiteRequest, repr: Representation, path: string, page: BoundPage, ctx: PageContext, head: boolean): Promise<Answer> {
    // A scene is for a browser that draws it: a document is the page in words.
    const p = isScene(page.page) ? inWords(page.page) : page.page;
    const headers: [string, string][] = [["content-type", contentType(repr)], ["vary", VARY_PAGE]];
    if (isContent(p)) {
      const made = await this.article(req, p, ctx);
      if (!made.ok) return this.failure(repr, path, made.status, made.message, head);
      if (head) return { status: 200, headers, body: new Uint8Array() };
      if (repr === "markdown") return { status: 200, headers, body: encoder.encode(articleMarkdown(made.article.tree)) };
      const parts = articleHtml(made.article, { path, origin: this.options.origin }, FIRST_FLIGHT_BYTES, PART_BYTES);
      const first = parts.next().value!;
      if (first.last) return { status: 200, headers, body: encoder.encode(first.html) };
      const all = function* () {
        yield encoder.encode(first.html);
        for (const { html } of parts) yield encoder.encode(html);
      };
      return { status: 200, headers, body: new Uint8Array(), stream: inParts(all()) };
    }
    let render = () => p.render(ctx as never);
    if (isLive(p)) {
      const started = await this.start(req, p, ctx);
      if (!started.ok) return this.failure(repr, path, started.status, started.message, head);
      render = () => p.render(started.state);
    }
    // A page here has no document: its Markdown is empty, its HTML holds its first frame.
    let text: string;
    if (repr === "html") {
      // A shell reads the frame that is in it, and nothing said which vocabulary that one knows.
      const frame = this.firstFrame(page, render, 0);
      // Something runs the page when it has logic. It is not started here: HTML is read by programs that never run it.
      const shell = this.shell === undefined || !isLive(p) ? undefined : { assets: this.shell.assets, route: ctx.route, capabilities: page.capabilities, frame: frame?.bytes };
      text = pageHtml(frame?.tree, { path, origin: this.options.origin, shell });
    } else text = documentMarkdown({ blocks: [] });
    return { status: 200, headers, body: head ? new Uint8Array() : encoder.encode(text) };
  }
}
