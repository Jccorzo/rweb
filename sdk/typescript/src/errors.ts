// The package's errors. Each is a typed value: a code that says what went wrong, and where it
// is known, the node it is about. Nothing here is a guess or a partial result.

/**
 * Why the view format refused something: the codes of `docs/VIEW.md` section 5 (what a reader
 * refuses), and what only a producer can get wrong.
 */
export type ViewErrorCode =
  // A reader's codes (`docs/VIEW.md`, section 5).
  | "unexpected_end"
  | "overlong_integer"
  | "length_past_end"
  | "trailing_bytes"
  | "zero_id"
  | "zero_element"
  | "integer_too_large"
  | "invalid_utf8"
  | "bad_value"
  | "text_too_long"
  | "value_too_long"
  | "unknown_record"
  | "unknown_property"
  | "properties_out_of_order"
  | "batch_too_large"
  | "too_many_ops"
  | "id_in_use"
  | "id_reused"
  | "no_such_node"
  | "not_text"
  | "not_container"
  | "cycle"
  | "root_as_child"
  | "has_parent"
  | "index_out_of_range"
  | "too_deep"
  | "unattached"
  | "too_many_nodes"
  | "tree_too_large"
  /** A text input's text over the limit. */
  | "input_too_long"
  /** An option outside a select or radio group, anything else in one, a form in a form, a button, control or link in a button, checkbox or switch, a run of text outside a paragraph or heading, anything else in one, or something the user acts on in a link. */
  | "misplaced"
  | "too_many_options"
  | "too_many_controls"
  /** Two controls of one form with the same name. */
  | "duplicate_name"
  /** A URL a page may not lead to or load. */
  | "bad_url"
  | "url_too_long"
  /** A heading's level, or an image's width or height, outside its range. */
  | "out_of_range"
  /** A link without its `href`, a heading without its level, an image without its `src`, width or height. */
  | "missing_property"
  | "too_many_runs"
  | "too_many_images"
  // A producer's own.
  /** A property or element name the vocabulary does not have. */
  | "unknown_name"
  /** A node's content is not what its element holds (children for a text element, text for a box). */
  | "content_mismatch"
  /** Every node id was used. */
  | "ids_exhausted";

/** What a refusal is about, besides its code. */
export interface ViewErrorDetail {
  /** The byte offset in the batch, when there is a batch. */
  offset?: number;
  /** The node's id, when it has one. */
  node?: number;
  /** Where the node is in the description a producer was given: `/` for the root, `/0/2` for its first child's third child, with the node's key when it has one. */
  where?: string;
}

/** A refusal of the view format, with its code and what it is about. */
export class ViewError extends Error {
  override readonly name = "ViewError";
  readonly code: ViewErrorCode;
  /** What went wrong, without the code and the place. */
  readonly text: string;
  readonly offset: number | undefined;
  readonly node: number | undefined;
  readonly where: string | undefined;

  constructor(code: ViewErrorCode, text: string, detail: ViewErrorDetail = {}) {
    const at: string[] = [];
    if (detail.where !== undefined) at.push(`the node at ${detail.where}`);
    else if (detail.node !== undefined) at.push(`node ${detail.node}`);
    if (detail.offset !== undefined) at.push(`byte ${detail.offset}`);
    super(at.length > 0 ? `${code}: ${text} (${at.join(", ")})` : `${code}: ${text}`);
    this.code = code;
    this.text = text;
    this.offset = detail.offset;
    this.node = detail.node;
    this.where = detail.where;
  }

  /** The same refusal, said about the node at `where` in a description. */
  at(where: string): ViewError {
    const detail: ViewErrorDetail = { where };
    if (this.offset !== undefined) detail.offset = this.offset;
    if (this.node !== undefined) detail.node = this.node;
    return new ViewError(this.code, this.text, detail);
  }
}

/** Why a frame stream could not be written (`docs/PROTOCOL.md`, section 4). */
export type FrameErrorCode =
  /** A payload over the protocol's 16 MiB a frame. */
  | "frame_too_large"
  /** A route header's target over the reader's 4 KiB. */
  | "target_too_long"
  /** Capability bits that no capability has. */
  | "unknown_capability"
  /** A frame the stream's phase does not allow (`docs/PROTOCOL.md`, section 4.3). */
  | "out_of_order"
  /** A status that is not an HTTP status. */
  | "bad_status"
  /** Text that is not well-formed Unicode. */
  | "invalid_utf8";

/** A frame a reader would refuse, refused before it is written. */
export class FrameError extends Error {
  override readonly name = "FrameError";
  readonly code: FrameErrorCode;

  constructor(code: FrameErrorCode, message: string) {
    super(`${code}: ${message}`);
    this.code = code;
  }
}

/** Why a site cannot be served as given: a route pattern, two pages on one route, a bad option. */
export class SiteError extends Error {
  override readonly name = "SiteError";
}
