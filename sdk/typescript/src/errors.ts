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
  /** A control's state in an event that is none of those the format has. */
  | "bad_state"
  /** A submit event over the limit. */
  | "submit_too_large"
  /** An option outside a select or radio group, anything else in one, a form in a form, a button, disclosure, control or link in a button, disclosure, checkbox or switch, a run of text outside a paragraph or heading, anything else in one, something the user acts on in a link, a dialog, popover or menu in any of those, or a row or `list_rest` outside a list, anything else in one, or anything after its `list_rest`. */
  | "misplaced"
  | "too_many_options"
  | "too_many_controls"
  /** Two controls of one form with the same name. */
  | "duplicate_name"
  /** A URL a page may not lead to or load. */
  | "bad_url"
  | "url_too_long"
  /** A heading's level, an image's width or height, or a list's total or its rows' height, outside its range. */
  | "out_of_range"
  /** A link without its `href`, a heading without its level, an image without its `src`, width or height, a list without its total or its rows' height, a row without its index, a disclosure without its `toggles`. */
  | "missing_property"
  | "too_many_runs"
  | "too_many_images"
  | "too_many_state_styles"
  | "too_many_disclosures"
  /** A disclosure that names no node of the page it can show and hide. */
  | "bad_toggle"
  /** A dialog, popover or menu that cannot be one: nothing toggles it, its anchor is no node it can be beside, or a menu holds what is no item of one. */
  | "bad_overlay"
  /** More dialogs, popovers and menus open at once than the limit. */
  | "too_many_open"
  /** A `shortcut` a page may not bind: no key it may name, or one somebody else does something with. */
  | "bad_shortcut"
  | "too_many_shortcuts"
  /** A row whose index is not below its list's total. */
  | "row_outside"
  /** A row whose index is not after the row's before it in its list. */
  | "row_order"
  /** More rows in a list at once than the limit. */
  | "too_many_rows"
  /** A list whose rows, each as high as it says, come to more than the limit. */
  | "list_too_high"
  /** A list inside more lists than the limit. */
  | "list_too_deep"
  /** A list that does not hold all its rows and does not say so. */
  | "missing_rest"
  | "blocks_too_deep"
  | "too_many_table_rows"
  | "too_many_columns"
  /** Nodes that make no template: none, one where it cannot be, a hole in places of different types or in none. */
  | "bad_template"
  /** A hole's number past those its template has. */
  | "hole_out_of_range"
  /** A template with the id of another. */
  | "template_exists"
  /** A use of a template that its reader does not have. */
  | "no_such_template"
  /** A use with more values than its template has holes, or fewer. */
  | "hole_count"
  /** A value of another type than its hole takes. */
  | "hole_mistyped"
  /** A value that is none of the type it says. */
  | "bad_hole_value"
  | "too_many_templates"
  | "template_too_large"
  | "too_many_template_nodes"
  | "too_many_holes"
  | "hole_too_long"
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

/**
 * Why the input of a page could not be read: a refusal of the format, or what an events request
 * may not hold (`docs/PROTOCOL.md`, section 11.2).
 */
export type InputErrorCode =
  | ViewErrorCode
  /** A `start` record: only what starts a page writes one. */
  | "start_record";

/** Input records the server refuses, and where in the request's body. */
export class InputError extends Error {
  override readonly name = "InputError";

  constructor(
    readonly code: InputErrorCode,
    message: string,
    /** The byte offset in the body. */
    readonly offset: number,
  ) {
    super(`${code}: ${message} (byte ${offset})`);
  }
}

/** Why the bytes are no scene, or a scene has none: the codes of `docs/SCENE.md`, section 6. */
export type SceneErrorCode =
  | "unexpected_end"
  | "overlong_integer"
  | "integer_too_large"
  | "length_past_end"
  | "scene_too_large"
  | "unsupported_version"
  | "unknown_record"
  | "records_out_of_order"
  /** A second camera, background or shader canvas. */
  | "duplicate_record"
  | "too_many_lights"
  | "too_many_models"
  | "missing_camera"
  /** A field that its record does not have, or a member that an object of a scene does not. */
  | "unknown_field"
  | "fields_out_of_order"
  | "missing_field"
  /** A field that this kind of light, or this camera, does not have. */
  | "misplaced_field"
  /** A camera at the point it looks at. */
  | "eye_on_target"
  /** A value that does not have its field's shape, or is of another type than its member's. */
  | "bad_value"
  | "too_long"
  | "invalid_utf8"
  /** An infinity or a NaN, as a binary32. */
  | "not_finite"
  | "negative_zero"
  | "out_of_range"
  /** An `up`, a `direction` or a `rotation` of zeros. */
  | "zero_vector"
  | "unknown_light"
  /** A model's address that is not a path on the page's own origin. */
  | "bad_address";

/** A refusal of a scene, by its reader or by its writer: its code, the part it is about and where that is. */
export class SceneError extends Error {
  override readonly name = "SceneError";

  constructor(
    readonly code: SceneErrorCode,
    /** The part of the scene: `the camera`, `lights[0]`, `models[3]`, or `the scene` for what is no part of its own. */
    readonly part: string,
    /** What went wrong, without the code and the place. */
    readonly text: string,
    /** The byte offset in the scene, or in what a scene that is not written would have had; `undefined` for what has no bytes: a text that is not Unicode, a value of another type, a member or a kind of light that there is not. */
    readonly offset?: number,
  ) {
    super(`${code}: ${part}: ${text}${offset === undefined ? "" : ` (byte ${offset})`}`);
  }
}

/** Why a frame stream could not be written (`docs/PROTOCOL.md`, section 4). */
export type FrameErrorCode =
  /** A payload over the protocol's 16 MiB a frame, or a scene over the 1 MiB of its form. */
  | "frame_too_large"
  /** A route header's target over the reader's 4 KiB. */
  | "target_too_long"
  /** Capability bits that no capability has. */
  | "unknown_capability"
  /** A frame the stream's phase does not allow (`docs/PROTOCOL.md`, section 4.3). */
  | "out_of_order"
  /** A status that is not an HTTP status. */
  | "bad_status"
  /** A page token of another form than the protocol's. */
  | "bad_token"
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

/**
 * Thrown by a page's code to refuse who is asking: a load is answered `403`, and a page that
 * runs ends, saying the message to the user (`docs/PROTOCOL.md`, section 11.2).
 */
export class Refusal extends Error {
  override readonly name = "Refusal";
}

/** Thrown by a page's `start` to answer with a client error of its own (`404`, say): the message is shown. */
export class LoadError extends Error {
  override readonly name = "LoadError";

  constructor(
    /** The answer's status: from 400 to 499. */
    readonly status: number,
    message: string,
  ) {
    super(message);
    if (!Number.isInteger(status) || status < 400 || status > 499) throw new RangeError(`a load fails with a status from 400 to 499, not ${status}`);
  }
}

/** How something a page asked of the browser ended, when not as asked. */
export type RequestFailure =
  /** The browser's outcomes (`docs/GUEST.md`, section 4). One this package does not know is `error`. */
  | "error"
  | "refused"
  | "unsupported"
  | "stale"
  | "status"
  /** Never sent: the page does not list the capability, or the request is not one the browser takes. */
  | "not_sent"
  /** Never sent: as many requests as may wait for the browser do, or they hold as many bytes as they may. */
  | "too_many"
  /** The page ended before the browser answered. */
  | "page_ended";

/** What a request of a page to the browser rejects with. */
export class RequestError extends Error {
  override readonly name = "RequestError";

  constructor(
    readonly failure: RequestFailure,
    message: string,
    /** The status, when the failure is `status`. */
    readonly status?: number,
  ) {
    super(message);
  }
}

/** Why a site cannot be served as given: a route pattern, two pages on one route, a bad option. */
export class SiteError extends Error {
  override readonly name = "SiteError";
}
