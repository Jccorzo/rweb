//! A page's UI in the view format (`docs/VIEW.md`).
//!
//! `Batch` writes operations as records, in their shortest form. `Tree` is the retained tree a
//! page changes in place: each change is checked against the tree as a reader checks it
//! (section 3), applied, and written as an operation into the pending patch, so the patch says
//! exactly what changed (a keyed row that moves is one `insert`, one that goes is one `remove`).
//! The tree also gives its one encoding as a snapshot (section 7), for a page's first frame and
//! whenever the host asks for a whole frame again (`resync`). Nodes made by a template
//! (`template.zig`) go as one use of it, to a host that reads templates.

const std = @import("std");
const templates = @import("template.zig");
const vocab = @import("vocab.zig");
const wire = @import("wire.zig");

/// A node's id: chosen by the producer, never 0, never reused.
pub const NodeId = u32;

/// The view format's limits a reader applies by default (`docs/VIEW.md`, section 4), as far as
/// a producer checks them.
pub const Limits = struct {
    max_depth: u32 = 128,
    max_nodes: u32 = 20_000,
    max_text_bytes: usize = 1 << 20,
    max_value_bytes: usize = 16 << 10,
    /// The text of one text input.
    max_input_bytes: usize = 64 << 10,
    /// The options of one select or radio group.
    max_options: u32 = 1024,
    /// The controls with a name in one form.
    max_form_controls: u32 = 1024,
    /// The runs of text in one paragraph or heading.
    max_runs: u32 = 1024,
    /// One URL.
    max_url_bytes: usize = 8 << 10,
    /// The pixels of an image's width, and of its height.
    max_image_side: u32 = 8192,
    /// The images in the tree.
    max_images: u32 = 256,
    /// The styles of states (`hover_background` and the like) in the tree.
    max_state_styles: u32 = 8192,
    /// The disclosures in the tree.
    max_disclosures: u32 = 1024,
    /// The dialogs, popovers and menus open at once.
    max_open_overlays: u32 = 8,
    /// The keys the tree binds.
    max_shortcuts: u32 = 256,
    /// The rows in one list at once.
    max_list_rows: u32 = 1000,
    /// The rows a list says it has.
    max_total_rows: u32 = 1_000_000,
    /// The pixels a list says each of its rows is high.
    max_row_height: u32 = 8192,
    /// The pixels a list's rows come to, by what it says.
    max_list_height: u32 = 8 << 20,
    /// Lists inside one another.
    max_list_depth: u32 = 2,
    /// Quotes, item lists, tables and figures inside one another.
    max_block_depth: u32 = 32,
    /// The rows of one table.
    max_table_rows: u32 = 4096,
    /// The cells of one table row.
    max_table_columns: u32 = 128,
    /// The templates of the tree.
    max_templates: u32 = 64,
    /// The payload of the record that declares one.
    max_template_bytes: usize = 64 << 10,
    /// The nodes of one.
    max_template_nodes: u32 = 64,
    /// The holes of one.
    max_template_holes: u32 = 64,
    /// One string or URL that fills a hole.
    max_hole_bytes: usize = 64 << 10,
    max_tree_bytes: usize = 16 << 20,
    max_ops: u32 = 131_072,
    max_batch_bytes: usize = 16 << 20,
};

/// Writes a batch's operations as records.
pub const Batch = struct {
    w: wire.Writer,
    /// The records written, a use of a template of the tree's as those it stands for.
    ops: u32 = 0,
    /// How many bytes more than its own the uses in it stand for.
    more: usize = 0,

    pub fn init(gpa: std.mem.Allocator) Batch {
        return .{ .w = .init(gpa) };
    }

    pub fn deinit(b: *Batch) void {
        b.w.deinit();
    }

    pub fn bytes(b: *const Batch) []const u8 {
        return b.w.bytes.items;
    }

    pub fn clear(b: *Batch) void {
        b.w.clear();
        b.ops = 0;
        b.more = 0;
    }

    /// Whether a reader takes a batch of this many records and bytes, the uses written out.
    pub fn within(b: *const Batch, limits: Limits) bool {
        return b.ops <= limits.max_ops and b.bytes().len + b.more <= limits.max_batch_bytes;
    }

    /// How far a batch is written.
    const Mark = struct { len: usize, ops: u32, more: usize };

    fn mark(b: *const Batch) Mark {
        return .{ .len = b.bytes().len, .ops = b.ops, .more = b.more };
    }

    /// Forgets what was written after `m`.
    fn back(b: *Batch, m: Mark) void {
        b.w.bytes.shrinkRetainingCapacity(m.len);
        b.ops = m.ops;
        b.more = m.more;
    }

    fn close(b: *Batch, o: wire.Writer.Open) !void {
        try b.w.close(o);
        b.ops += 1;
    }

    /// `create id element fallback`, the element and fallback as tags (0: no fallback).
    pub fn create(b: *Batch, id: NodeId, element: u32, fallback: u32) !void {
        const o = try b.w.open(@backingInt(vocab.Operation.create));
        try b.w.integer(id);
        try b.w.integer(element);
        try b.w.integer(fallback);
        try b.close(o);
    }

    /// `set id props...`: each property is a record of its tag and its value's bytes, in the
    /// order given (a reader needs strictly ascending tags).
    pub fn set(b: *Batch, id: NodeId, props: []const Encoded) !void {
        const o = try b.w.open(@backingInt(vocab.Operation.set));
        try b.w.integer(id);
        for (props) |p| try b.w.record(p.tag, p.value);
        try b.close(o);
    }

    /// `clear id tags...`.
    pub fn clearProps(b: *Batch, id: NodeId, tags: []const u32) !void {
        const o = try b.w.open(@backingInt(vocab.Operation.clear));
        try b.w.integer(id);
        for (tags) |t| try b.w.integer(t);
        try b.close(o);
    }

    /// `text id "..."`.
    pub fn text(b: *Batch, id: NodeId, s: []const u8) !void {
        const o = try b.w.open(@backingInt(vocab.Operation.text));
        try b.w.integer(id);
        try b.w.raw(s);
        try b.close(o);
    }

    /// `insert parent index child`.
    pub fn insert(b: *Batch, parent: NodeId, index: u32, child: NodeId) !void {
        const o = try b.w.open(@backingInt(vocab.Operation.insert));
        try b.w.integer(parent);
        try b.w.integer(index);
        try b.w.integer(child);
        try b.close(o);
    }

    /// `remove id`.
    pub fn remove(b: *Batch, id: NodeId) !void {
        const o = try b.w.open(@backingInt(vocab.Operation.remove));
        try b.w.integer(id);
        try b.close(o);
    }

    /// `root id`.
    pub fn root(b: *Batch, id: NodeId) !void {
        const o = try b.w.open(@backingInt(vocab.Operation.root));
        try b.w.integer(id);
        try b.close(o);
    }

    /// `template id holes nodes...`: `holes` is how many there are in the nodes.
    pub fn template(b: *Batch, id: u32, holes: u32, nodes: []const templates.WireNode) !void {
        const o = try b.w.open(@backingInt(vocab.Operation.template));
        try b.w.integer(id);
        try b.w.integer(holes);
        try templates.writeNodes(&b.w, nodes);
        try b.close(o);
    }

    /// `use_template template first parent index values...`, or `root` in place of the parent and
    /// index. Counted as one record: the tree counts what its own uses stand for.
    pub fn useTemplate(b: *Batch, id: u32, first: NodeId, attach: templates.Attach, values: []const templates.Filling) !void {
        const o = try b.w.open(@backingInt(vocab.Operation.use_template));
        try b.w.integer(id);
        try b.w.integer(first);
        switch (attach) {
            .root => try b.w.integer(0),
            .under => |at| {
                try b.w.integer(at.parent);
                try b.w.integer(@intCast(at.index));
            },
        }
        try templates.writeFillings(&b.w, values);
        try b.close(o);
    }

    /// A record of any tag (one this vocabulary does not have, say).
    pub fn record(b: *Batch, tag: u32, payload: []const u8) !void {
        try b.w.record(tag, payload);
        b.ops += 1;
    }
};

/// A property as its tag and its value's bytes.
pub const Encoded = struct {
    tag: u32,
    value: []const u8,
};

/// Why a property's value cannot be written.
pub const ValueError = error{
    /// A length that is not finite, is negative or is negative zero.
    BadValue,
    /// A string longer than `max_value_bytes`, or not UTF-8.
    ValueTooLong,
    InvalidUtf8,
    /// A URL that is empty, holds a character that must be percent-encoded, has a scheme that is
    /// not one of the vocabulary's, or starts with `//` (another host, with no scheme said).
    BadUrl,
    /// A URL longer than `max_url_bytes`.
    UrlTooLong,
};

/// Whether `url` is one a page may lead to or load (`docs/VIEW.md`, section 15), exactly as it is.
pub fn checkUrl(url: []const u8) error{BadUrl}!void {
    if (url.len == 0) return error.BadUrl;
    for (url) |c| {
        if (!std.ascii.isAlphanumeric(c) and std.mem.indexOfScalar(u8, vocab.url_characters, c) == null) return error.BadUrl;
    }
    if (std.mem.startsWith(u8, url, "//")) return error.BadUrl;
    const end = std.mem.indexOfAny(u8, url, "/?#") orelse url.len;
    const colon = std.mem.indexOfScalar(u8, url[0..end], ':') orelse return;
    for (vocab.url_schemes) |s| {
        if (std.ascii.eqlIgnoreCase(s, url[0..colon])) return;
    }
    return error.BadUrl;
}

/// The bytes of `prop`'s value (`docs/VIEW.md`, section 2), into `buf` (at least 5 bytes)
/// unless the value is a string, a URL or raw, whose bytes are returned as they are.
pub fn encodeValue(prop: vocab.Prop, buf: *[5]u8, limits: Limits) ValueError![]const u8 {
    switch (prop) {
        inline else => |v| {
            const T = @TypeOf(v);
            if (T == []const u8) {
                if (v.len > limits.max_value_bytes) return error.ValueTooLong;
                if (!std.unicode.utf8ValidateSlice(v)) return error.InvalidUtf8;
                return v;
            } else if (T == vocab.Url) {
                if (v.text.len > limits.max_url_bytes) return error.UrlTooLong;
                try checkUrl(v.text);
                return v.text;
            } else if (T == bool) {
                buf[0] = @intFromBool(v);
                return buf[0..1];
            } else if (T == u32) {
                return wire.encodeInteger(buf, v);
            } else if (T == vocab.Length) {
                if (!std.math.isFinite(v.value) or std.math.signbit(v.value)) return error.BadValue;
                const unit = @backingInt(v.unit);
                if (unit > 0xff) return error.BadValue;
                buf[0] = @intCast(unit);
                std.mem.writeInt(u32, buf[1..5], @bitCast(v.value), .little);
                return buf[0..5];
            } else if (T == vocab.Color) {
                buf[0..4].* = .{ v.r, v.g, v.b, v.a };
                return buf[0..4];
            } else if (T == vocab.Raw) {
                if (v.bytes.len > limits.max_value_bytes) return error.ValueTooLong;
                return v.bytes;
            } else {
                // An enumerated value: its number.
                return wire.encodeInteger(buf, @backingInt(v));
            }
        },
    }
}

/// Why a change to the tree was refused: the reader's error for the same operation
/// (`docs/VIEW.md`, section 5), or a limit. The tree is unchanged.
pub const TreeError = error{
    NoSuchNode,
    NotText,
    NotContainer,
    Cycle,
    RootAsChild,
    HasParent,
    IndexOutOfRange,
    TooDeep,
    TooManyNodes,
    TextTooLong,
    PropertyTwice,
    /// A text input's text longer than `max_input_bytes`.
    InputTooLong,
    /// An edit count over the user's edits this side has heard of: none, since the SDK reads no
    /// event of a control.
    EditsAhead,
    /// A heading's level that is not 1 to 6, an image's width or height that is 0 or over
    /// `max_image_side`, a list's total over `max_total_rows`, or its rows' height that is 0 or
    /// over `max_row_height`, an opacity over 100, or a quiet time over `vocab.max_quiet_time`.
    OutOfRange,
    /// A `shortcut` a page may not bind: no key it may name, or one somebody else does something
    /// with (`vocab.reserved_keys`).
    BadShortcut,
    OutOfMemory,
} || ValueError;

/// What `Tree.check` finds wrong with a whole tree.
pub const TreeCheck = error{
    Unattached,
    TooDeep,
    TreeTooLarge,
    /// An option outside a select or radio group, or something else in one; a form in a form; a
    /// button, disclosure, control or link in a button, disclosure, checkbox or switch; a run of
    /// text outside a paragraph or heading, or something else in one; something the user acts on
    /// in a link; a dialog, popover or menu in any of those; a row or a `list_rest` outside a list, something else in one, or something after
    /// its `list_rest`; an item outside an item list, a table's row outside a table or a cell outside
    /// a row, something else in one of those, something in a rule, a header row that is not its
    /// table's first, or something in an article that is not read.
    Misplaced,
    /// A link without its `href`, a heading without its level, an image without its `src`, width
    /// or height, a list without its total or its rows' height, a row without its index, a
    /// disclosure without its `toggles`.
    MissingProperty,
    TooManyRuns,
    TooManyImages,
    TooManyStateStyles,
    TooManyDisclosures,
    /// A disclosure whose `toggles` is the key of no node, of several, of one without a box of its
    /// own (a text, a run of text, an option), of itself or of a node around it, or of one that
    /// another disclosure toggles.
    BadToggle,
    /// A dialog, popover or menu that cannot be one (`docs/VIEW.md`, section 18): no disclosure
    /// toggles it, its anchor is no node it can be beside, or a menu holds what is no item of one.
    BadOverlay,
    /// More dialogs, popovers and menus open than `max_open_overlays`.
    TooManyOpen,
    TooManyShortcuts,
    TooManyOptions,
    TooManyControls,
    /// Two controls of one form with one name.
    DuplicateName,
    /// A row whose index is not below its list's total.
    RowOutside,
    /// A row whose index is not after the row's before it.
    RowOrder,
    TooManyRows,
    /// A list whose rows, each as high as it says, come to more than `max_list_height`.
    ListTooHigh,
    ListTooDeep,
    /// A list that does not hold all its rows and has no `list_rest` that says so.
    MissingRest,
    /// Quotes, item lists, tables and figures inside more of them than `max_block_depth`.
    BlocksTooDeep,
    TooManyTableRows,
    TooManyColumns,
    OutOfMemory,
};

fn isOne(element: u32, comptime of: []const vocab.Element) bool {
    inline for (of) |e| {
        if (@backingInt(e) == element) return true;
    }
    return false;
}

/// The most properties of one `set`.
const max_set = 64;

/// The elements that hold a value the user changes.
const controls = [_]vocab.Element{ .text_input, .text_area, .checkbox, .@"switch", .radio_group, .select };
/// The controls that hold options.
const lists = [_]vocab.Element{ .radio_group, .select };
/// The elements whose content is their label.
const labels = [_]vocab.Element{ .button, .disclosure, .checkbox, .@"switch" };

/// The elements that hold runs of text, and nothing else.
const texts = [_]vocab.Element{ .paragraph, .heading };
/// The elements that are runs of text and nothing else (a `text` is a run where runs go, and a
/// text of its own anywhere else).
const runs = [_]vocab.Element{ .strong, .emphasis, .code, .link, .struck };
/// The elements that lead somewhere.
const links = [_]vocab.Element{ .link, .link_box };
/// The elements the user acts on, besides a clickable box: none may be in a link.
const acted_on = controls ++ links ++ [_]vocab.Element{ .form, .button, .disclosure };
/// The elements shown over the page while the disclosure that toggles them is on.
const overlays = [_]vocab.Element{ .dialog, .popover, .menu };
/// What no menu holds: a control the arrow keys move in, a list, and what is shown over the page
/// itself.
const no_items = lists ++ overlays ++ [_]vocab.Element{ .text_input, .text_area, .list };
/// The elements without a box of their own, which nothing can show or hide.
const boxless = runs ++ [_]vocab.Element{ .text, .option };

/// The blocks that count as inside one another (`max_block_depth`).
const nested = [_]vocab.Element{ .item_list, .quote, .table, .figure };
/// The elements that load an image.
const pictures = [_]vocab.Element{ .image, .picture };
/// What an article holds besides boxes nobody can click: what is read, and links in its text.
const read = texts ++ runs ++ nested ++ pictures ++ [_]vocab.Element{ .text, .item, .code_block, .table_row, .table_cell, .rule };
/// The elements that are only ever in one other, which holds nothing else.
const parts = [_]struct { vocab.Element, vocab.Element }{
    .{ .item, .item_list },
    .{ .table_row, .table },
    .{ .table_cell, .table_row },
};

/// Whether a node of the element `tag` may be in one of the element `parent` (0: it is the root),
/// as far as the blocks of a text go.
fn goesIn(tag: u32, parent: u32) bool {
    inline for (parts) |p| {
        if ((tag == @backingInt(p[0])) != (parent == @backingInt(p[1]))) return false;
    }
    return parent != @backingInt(vocab.Element.rule);
}

/// The properties a node of the element `tag` must have.
fn required(tag: u32) []const vocab.Property {
    const element = std.enums.fromInt(vocab.Element, tag) orelse return &.{};
    return switch (element) {
        .heading => &.{.heading_level},
        .link, .link_box => &.{.href},
        .image => &.{ .src, .image_width, .image_height },
        .disclosure => &.{.toggles},
        .list => &.{ .total_rows, .row_height },
        .row => &.{.row_index},
        else => &.{},
    };
}

/// Whether the count `p` is within the range its property has, if it has one.
fn inRange(p: vocab.Prop, limits: Limits) bool {
    return switch (p) {
        .heading_level => |n| n >= 1 and n <= 6,
        .image_width, .image_height => |n| n >= 1 and n <= limits.max_image_side,
        .hover_opacity, .pressed_opacity, .focus_opacity, .disabled_opacity => |n| n <= 100,
        .quiet_time => |n| n <= vocab.max_quiet_time,
        .total_rows => |n| n <= limits.max_total_rows,
        .row_height => |n| n >= 1 and n <= limits.max_row_height,
        else => true,
    };
}

/// Whether a page may bind `chord` as a `shortcut`.
fn mayBind(chord: []const u8) bool {
    if (oneOf(chord, &vocab.reserved_keys)) return false;
    const rest = if (std.mem.startsWith(u8, chord, "secondary-")) chord["secondary-".len..] else chord;
    const shifted = std.mem.startsWith(u8, rest, "shift-");
    const key = if (shifted) rest["shift-".len..] else rest;
    return oneOf(key, &vocab.shortcut_keys) or (!shifted and oneOf(key, &vocab.typed_shortcut_keys));
}

fn oneOf(text: []const u8, list: []const []const u8) bool {
    for (list) |one| {
        if (std.mem.eql(u8, text, one)) return true;
    }
    return false;
}

/// Whether the property `tag` sets a style of a node in a state.
fn isStateStyle(tag: u32) bool {
    for (vocab.state_styles) |p| {
        if (@backingInt(p) == tag) return true;
    }
    return false;
}

/// The tag of the fallback the element `tag` declares (0: none).
fn fallbackTag(tag: u32) u32 {
    const element = std.enums.fromInt(vocab.Element, tag) orelse return 0;
    return if (element.fallback()) |f| @backingInt(f) else 0;
}

/// Whether the property `tag` holds a string (a URL is one).
fn isString(tag: u32) bool {
    const info = @typeInfo(vocab.Prop).@"union";
    inline for (info.field_names, info.field_types) |name, T| {
        if ((T == []const u8 or T == vocab.Url) and @backingInt(@field(vocab.Property, name)) == tag) return true;
    }
    return false;
}

const Node = struct {
    element: u32,
    content: vocab.Content,
    parent: NodeId = 0,
    /// Ascending by tag.
    props: std.ArrayList(Encoded) = .empty,
    children: std.ArrayList(NodeId) = .empty,
    text: std.ArrayList(u8) = .empty,
    /// The id of the template it is the first node of a use of; 0: none.
    template: u32 = 0,

    fn deinit(n: *Node, gpa: std.mem.Allocator) void {
        for (n.props.items) |p| gpa.free(p.value);
        n.props.deinit(gpa);
        n.children.deinit(gpa);
        n.text.deinit(gpa);
    }

    fn find(n: *const Node, tag: u32) ?usize {
        for (n.props.items, 0..) |p, i| {
            if (p.tag == tag) return i;
        }
        return null;
    }

    /// The bytes of the property `p`, if it has one.
    fn value(n: *const Node, p: vocab.Property) ?[]const u8 {
        return if (n.find(@backingInt(p))) |at| n.props.items[at].value else null;
    }

    /// Whether its bool `property` is there and true.
    fn flag(n: *const Node, property: vocab.Property) bool {
        const bytes = n.value(property) orelse return false;
        return bytes[0] == 1;
    }

    /// Whether it is a box that can be clicked.
    fn clickableBox(n: *const Node) bool {
        return isOne(n.element, &.{.box}) and n.flag(.clickable);
    }

    /// The count its property `property` holds, 0 when it has none.
    fn number(n: *const Node, property: vocab.Property) u32 {
        const at = n.find(@backingInt(property)) orelse return 0;
        var r = wire.Reader.init(n.props.items[at].value);
        return r.integer() catch 0;
    }
};

/// The page's retained tree and the patch its changes make.
pub const Tree = struct {
    gpa: std.mem.Allocator,
    limits: Limits,
    nodes: std.AutoHashMapUnmanaged(NodeId, Node) = .empty,
    root: NodeId = 0,
    next_id: NodeId = 1,
    /// The changes since the last batch was taken.
    patch: Batch,
    /// The vocabulary level the host reads, 0 when it does not say: below `template.level` it is
    /// sent no template. The guest's start sets it.
    level: u32 = 0,
    /// The page's templates, the first with the id 1, and what they hold.
    templates: std.ArrayList(templates.Kept) = .empty,
    arena: std.heap.ArenaAllocator,
    /// Which of them the host has, once it took the pending patch.
    known: std.ArrayList(bool) = .empty,

    pub fn init(gpa: std.mem.Allocator, limits: Limits) Tree {
        return .{ .gpa = gpa, .limits = limits, .patch = .init(gpa), .arena = .init(gpa) };
    }

    pub fn deinit(t: *Tree) void {
        var it = t.nodes.valueIterator();
        while (it.next()) |n| n.deinit(t.gpa);
        t.nodes.deinit(t.gpa);
        t.patch.deinit();
        t.templates.deinit(t.gpa);
        t.known.deinit(t.gpa);
        t.arena.deinit();
    }

    /// The number of nodes, attached or not.
    pub fn count(t: *const Tree) usize {
        return t.nodes.count();
    }

    /// Whether `id` is a node of the tree.
    pub fn contains(t: *const Tree, id: NodeId) bool {
        return t.nodes.contains(id);
    }

    /// A new node of `element`, not attached anywhere: it must be inserted (or made the root)
    /// before the batch is taken.
    pub fn create(t: *Tree, element: vocab.Element) TreeError!NodeId {
        if (t.nodes.count() >= t.limits.max_nodes) return error.TooManyNodes;
        if (t.next_id == 0) return error.TooManyNodes; // every id was used
        const id = t.next_id;
        try t.nodes.ensureUnusedCapacity(t.gpa, 1);
        try t.patch.create(id, @backingInt(element), fallbackTag(@backingInt(element)));
        t.nodes.putAssumeCapacityNoClobber(id, .{
            .element = @backingInt(element),
            .content = element.content(),
        });
        t.next_id +%= 1;
        return id;
    }

    /// Sets `props` on `id` (at most one value per property). Properties whose value is
    /// already that value are left out of the patch.
    pub fn set(t: *Tree, id: NodeId, props: []const vocab.Prop) TreeError!void {
        const node = t.nodes.getPtr(id) orelse return error.NoSuchNode;
        var bufs: [max_set][5]u8 = undefined;
        var encoded: [max_set]Encoded = undefined;
        if (props.len > encoded.len) return error.PropertyTwice;
        var n: usize = 0;
        for (props, 0..) |p, i| {
            const tag = @backingInt(std.meta.activeTag(p));
            const value = try t.encode(p, &bufs[i]);
            for (props[0..i]) |q| {
                if (@backingInt(std.meta.activeTag(q)) == tag) return error.PropertyTwice;
            }
            if (node.find(tag)) |at| {
                if (std.mem.eql(u8, node.props.items[at].value, value)) continue;
            }
            // In its place by tag: there are few, and the standard library's sort is long.
            var at = n;
            while (at > 0 and encoded[at - 1].tag > tag) : (at -= 1) encoded[at] = encoded[at - 1];
            encoded[at] = .{ .tag = tag, .value = value };
            n += 1;
        }
        try t.change(id, node, encoded[0..n]);
    }

    /// The bytes of a property a page sets, as `encodeValue` gives them, when it may set that.
    fn encode(t: *const Tree, p: vocab.Prop, buf: *[5]u8) TreeError![]const u8 {
        if (p == .edits and p.edits != 0) return error.EditsAhead;
        if (!inRange(p, t.limits)) return error.OutOfRange;
        if (p == .shortcut and !mayBind(p.shortcut)) return error.BadShortcut;
        return encodeValue(p, buf, t.limits);
    }

    /// Sets `changed`, at most `max_set` properties that ascend by tag, on `node`, whose id is `id`.
    fn change(t: *Tree, id: NodeId, node: *Node, changed: []const Encoded) TreeError!void {
        const n = changed.len;
        if (n == 0) return;
        // Copy the values first, so a failure leaves the node as it was.
        var copies: [max_set][]u8 = undefined;
        for (changed, 0..) |e, i| {
            copies[i] = t.gpa.dupe(u8, e.value) catch {
                for (copies[0..i]) |c| t.gpa.free(c);
                return error.OutOfMemory;
            };
        }
        errdefer for (copies[0..n]) |c| t.gpa.free(c);
        try node.props.ensureUnusedCapacity(t.gpa, n);
        try t.patch.set(id, changed);
        for (changed, 0..) |e, i| {
            if (node.find(e.tag)) |at| {
                t.gpa.free(node.props.items[at].value);
                node.props.items[at].value = copies[i];
            } else {
                var at: usize = 0;
                while (at < node.props.items.len and node.props.items[at].tag < e.tag) at += 1;
                node.props.insertAssumeCapacity(at, .{ .tag = e.tag, .value = copies[i] });
            }
        }
    }

    /// Clears `props` from `id`. Properties it does not have are left out of the patch.
    pub fn clear(t: *Tree, id: NodeId, props: []const vocab.Property) TreeError!void {
        const node = t.nodes.getPtr(id) orelse return error.NoSuchNode;
        var tags: [64]u32 = undefined;
        var n: usize = 0;
        for (props) |p| {
            const tag = @backingInt(p);
            if (node.find(tag) == null) continue;
            if (std.mem.indexOfScalar(u32, tags[0..n], tag) != null) continue;
            if (n == tags.len) return error.PropertyTwice;
            tags[n] = tag;
            n += 1;
        }
        if (n == 0) return;
        std.mem.sort(u32, tags[0..n], {}, std.sort.asc(u32));
        try t.patch.clearProps(id, tags[0..n]);
        for (tags[0..n]) |tag| {
            const at = node.find(tag).?;
            t.gpa.free(node.props.items[at].value);
            _ = node.props.orderedRemove(at);
        }
    }

    /// Sets the text of the text node `id`; the same text is left out of the patch.
    pub fn setText(t: *Tree, id: NodeId, s: []const u8) TreeError!void {
        const node = t.nodes.getPtr(id) orelse return error.NoSuchNode;
        if (node.content != .text) return error.NotText;
        try t.checkText(node.element, s);
        if (std.mem.eql(u8, node.text.items, s)) return;
        try node.text.ensureTotalCapacity(t.gpa, s.len);
        try t.patch.text(id, s);
        node.text.clearRetainingCapacity();
        node.text.appendSliceAssumeCapacity(s);
    }

    /// Whether `s` may be the text of a node of `element`, which has one.
    fn checkText(t: *const Tree, element: u32, s: []const u8) TreeError!void {
        if (s.len > t.limits.max_text_bytes) return error.TextTooLong;
        if (isOne(element, &.{ .text_input, .text_area }) and s.len > t.limits.max_input_bytes) return error.InputTooLong;
        if (!std.unicode.utf8ValidateSlice(s)) return error.InvalidUtf8;
    }

    /// Inserts `child` under `parent` before the child at `index` (at the end when `index` is
    /// the number of children), taking it out of its current parent first, as a reader does.
    pub fn insert(t: *Tree, parent: NodeId, index: usize, child: NodeId) TreeError!void {
        const p = t.nodes.getPtr(parent) orelse return error.NoSuchNode;
        if (p.content != .children) return error.NotContainer;
        const c = t.nodes.getPtr(child) orelse return error.NoSuchNode;
        if (child == t.root) return error.RootAsChild;
        // Neither the parent nor one of its ancestors, which also counts its depth.
        var ancestors: u32 = 0;
        var up = parent;
        while (up != 0) {
            if (up == child) return error.Cycle;
            up = t.nodes.getPtr(up).?.parent;
            if (up != 0) ancestors += 1;
        }
        if (ancestors >= t.limits.max_depth) return error.TooDeep;
        const old = c.parent;
        const same = old == parent;
        const count_after = p.children.items.len - @intFromBool(same);
        if (index > count_after) return error.IndexOutOfRange;
        if (!same) try p.children.ensureUnusedCapacity(t.gpa, 1);
        try t.patch.insert(parent, @intCast(index), child);
        if (old != 0) {
            const o = t.nodes.getPtr(old).?;
            const at = std.mem.indexOfScalar(NodeId, o.children.items, child).?;
            _ = o.children.orderedRemove(at);
        }
        p.children.insertAssumeCapacity(index, child);
        c.parent = parent;
    }

    /// Inserts `child` as the last child of `parent`.
    pub fn append(t: *Tree, parent: NodeId, child: NodeId) TreeError!void {
        const p = t.nodes.getPtr(parent) orelse return error.NoSuchNode;
        const c = t.nodes.getPtr(child) orelse return error.NoSuchNode;
        const end = p.children.items.len - @intFromBool(c.parent == parent);
        return t.insert(parent, end, child);
    }

    /// Removes `id` and its whole subtree. Their ids are never used again.
    pub fn remove(t: *Tree, id: NodeId) TreeError!void {
        const node = t.nodes.getPtr(id) orelse return error.NoSuchNode;
        try t.patch.remove(id);
        if (node.parent != 0) {
            const o = t.nodes.getPtr(node.parent).?;
            const at = std.mem.indexOfScalar(NodeId, o.children.items, id).?;
            _ = o.children.orderedRemove(at);
        }
        if (t.root == id) t.root = 0;
        // Leaves first, last child first, walking the parent links: no stack to allocate.
        var cur = id;
        while (true) {
            const n = t.nodes.getPtr(cur).?;
            if (n.children.items.len > 0) {
                cur = n.children.items[n.children.items.len - 1];
                continue;
            }
            const parent = n.parent;
            n.deinit(t.gpa);
            _ = t.nodes.remove(cur);
            if (cur == id) return;
            _ = t.nodes.getPtr(parent).?.children.pop();
            cur = parent;
        }
    }

    /// Makes `id`, which has no parent, the root. The old root, if another node, is left
    /// without a parent: it must be attached or removed before the batch is taken.
    pub fn setRoot(t: *Tree, id: NodeId) TreeError!void {
        const node = t.nodes.getPtr(id) orelse return error.NoSuchNode;
        if (node.parent != 0) return error.HasParent;
        try t.patch.root(id);
        t.root = id;
    }

    /// Keeps a copy of `nodes`, in document order, as a template of the page: nodes it makes many
    /// times over (`use`), the rows of a list say, with what differs in holes. It draws nothing by
    /// itself, and lasts as long as the tree.
    pub fn template(t: *Tree, nodes: []const templates.Node) (TreeError || templates.Error)!templates.Id {
        if (t.templates.items.len >= t.limits.max_templates) return error.TooManyTemplates;
        if (nodes.len == 0) return error.BadTemplate;
        if (nodes.len > t.limits.max_template_nodes) return error.TooManyTemplateNodes;
        const arena = t.arena.allocator();
        const wired = try arena.alloc(templates.WireNode, nodes.len);
        const places = try arena.alloc(templates.Kept.Place, nodes.len);
        var holes: Holes = .{ .arena = arena, .most = t.limits.max_template_holes };
        for (nodes, places, wired, 0..) |node, *place, *out, i| {
            if ((node.depth == 0) != (i == 0)) return error.BadTemplate;
            place.* = .{};
            if (i > 0) {
                if (node.depth > nodes[i - 1].depth + 1) return error.BadTemplate;
                var above = i - 1;
                while (nodes[above].depth >= node.depth) above -= 1;
                if (nodes[above].element.content() != .children) return error.NotContainer;
                place.* = .{ .parent = @intCast(above), .index = places[above].children };
                places[above].children += 1;
            }
            const element = @backingInt(node.element);
            out.* = .{
                .depth = node.depth,
                .element = element,
                .fallback = fallbackTag(element),
                .slots = try t.slotsOf(node, @intCast(i), &holes),
            };
        }
        const sources = try arena.alloc(templates.Kept.Source, holes.found.items.len);
        for (holes.found.items, sources) |found, *source| source.* = found orelse return error.BadTemplate;
        const id: u32 = @intCast(t.templates.items.len + 1);
        var record = Batch.init(t.gpa);
        defer record.deinit();
        try record.template(id, @intCast(sources.len), wired);
        var r = wire.Reader.init(record.bytes());
        if ((r.record() catch unreachable).payload.len > t.limits.max_template_bytes) return error.TemplateTooLarge;
        try t.known.ensureUnusedCapacity(t.gpa, 1);
        try t.templates.append(t.gpa, .{ .holes = sources, .nodes = wired, .places = places });
        t.known.appendAssumeCapacity(false);
        return @fromBackingInt(id);
    }

    /// The holes of a template that is being read, each with the first place it was found in.
    const Holes = struct {
        arena: std.mem.Allocator,
        most: u32,
        found: std.ArrayList(?templates.Kept.Source) = .empty,

        fn add(h: *Holes, number: u32, source: templates.Kept.Source) !void {
            if (number == 0) return error.BadTemplate;
            if (number > h.most) return error.TooManyHoles;
            while (h.found.items.len < number) try h.found.append(h.arena, null);
            const found = &h.found.items[number - 1];
            if (found.*) |first| {
                if (first.type != source.type) return error.BadTemplate;
            } else found.* = source;
        }
    };

    /// The text and the properties of `node`, the template's at `at`, as the bytes have them.
    fn slotsOf(t: *Tree, node: templates.Node, at: u32, holes: *Holes) (TreeError || templates.Error)![]const templates.Slot {
        const arena = holes.arena;
        if (node.props.len + node.holes.len > max_set) return error.PropertyTwice;
        var slots: std.ArrayList(templates.Slot) = .empty;
        const says = node.text != .same or node.text.same.len > 0;
        if (says and node.element.content() != .text) return error.NotText;
        switch (node.text) {
            .same => |s| if (says) {
                try t.checkText(@backingInt(node.element), s);
                try addSlot(arena, &slots, .{ .tag = 0, .value = s });
            },
            .hole => |number| {
                try holes.add(number, .{ .type = .string, .node = at, .tag = 0 });
                try addSlot(arena, &slots, .{ .tag = 0, .hole = number });
            },
        }
        for (node.props) |p| {
            var buf: [5]u8 = undefined;
            try addSlot(arena, &slots, .{ .tag = @backingInt(std.meta.activeTag(p)), .value = try t.encode(p, &buf) });
        }
        for (node.holes) |hole| {
            const property, const number = hole;
            const tag = @backingInt(property);
            try holes.add(number, .{ .type = templates.typeOf(property) orelse return error.BadTemplate, .node = at, .tag = tag });
            try addSlot(arena, &slots, .{ .tag = tag, .hole = number });
        }
        return slots.items;
    }

    /// Adds a copy of `slot` to those of a node, which ascend by tag.
    fn addSlot(arena: std.mem.Allocator, slots: *std.ArrayList(templates.Slot), slot: templates.Slot) !void {
        var at = slots.items.len;
        while (at > 0 and slots.items[at - 1].tag > slot.tag) at -= 1;
        if (at > 0 and slots.items[at - 1].tag == slot.tag) return error.PropertyTwice;
        try slots.insert(arena, at, .{ .tag = slot.tag, .hole = slot.hole, .value = try arena.dupe(u8, slot.value) });
    }

    /// Makes the nodes of a template, with `values` in its holes in their order, and puts them where
    /// `attach` says. Returns the id of the first; the others have those after it, in the order of
    /// the template. Each is a node like any other, to change, move and remove.
    pub fn use(t: *Tree, id: templates.Id, attach: templates.Attach, values: []const templates.Value) (TreeError || templates.UseError)!NodeId {
        const kept = t.templates.items[@backingInt(id) - 1];
        if (values.len != kept.holes.len) return error.HoleCount;
        for (values, kept.holes) |value, hole| {
            if (value != hole.type) return error.HoleMistyped;
        }
        const first = t.next_id;
        const root = t.root;
        const from = t.patch.mark();
        errdefer {
            t.unmake(first, root);
            t.patch.back(from);
        }
        for (kept.nodes, kept.places, 0..) |node, place, i| {
            const made = try t.create(@fromBackingInt(node.element));
            try t.fill(made, node.slots, values);
            if (i > 0) {
                try t.insert(first + place.parent, place.index, made);
            } else switch (attach) {
                .root => try t.setRoot(made),
                .under => |at| try t.insert(at.parent, at.index, made),
            }
        }
        t.nodes.getPtr(first).?.template = @backingInt(id);
        if (t.level >= templates.level) {
            if (try t.fillings(first)) |f| {
                defer t.gpa.free(f);
                try t.shorten(&t.patch, from, first, attach, f, t.known.items);
            }
        }
        return first;
    }

    /// Gives the new node `id` what `slots` say, with `values` in the holes.
    fn fill(t: *Tree, id: NodeId, slots: []const templates.Slot, values: []const templates.Value) TreeError!void {
        var bufs: [max_set][5]u8 = undefined;
        var props: [max_set]Encoded = undefined;
        var n: usize = 0;
        for (slots) |slot| {
            if (slot.tag == 0) continue;
            const value = if (slot.hole == 0) slot.value else filled: {
                const property: vocab.Property = @fromBackingInt(slot.tag);
                const p = templates.propOf(property, values[slot.hole - 1]) orelse return error.BadValue;
                break :filled try t.encode(p, &bufs[n]);
            };
            props[n] = .{ .tag = slot.tag, .value = value };
            n += 1;
        }
        try t.change(id, t.nodes.getPtr(id).?, props[0..n]);
        if (slots.len > 0 and slots[0].tag == 0) {
            try t.setText(id, if (slots[0].hole == 0) slots[0].value else values[slots[0].hole - 1].string);
        }
    }

    /// Takes back every node from `first` on, as if none had been made since the root was `root`.
    fn unmake(t: *Tree, first: NodeId, root: NodeId) void {
        if (t.nodes.getPtr(first)) |node| if (t.nodes.getPtr(node.parent)) |parent| {
            _ = parent.children.orderedRemove(std.mem.indexOfScalar(NodeId, parent.children.items, first).?);
        };
        t.root = root;
        while (t.next_id != first) {
            t.next_id -%= 1;
            if (t.nodes.getPtr(t.next_id)) |node| node.deinit(t.gpa);
            _ = t.nodes.remove(t.next_id);
        }
    }

    /// What fills each hole of its template for the nodes from `first` on, the first of a use, to be
    /// one still; null when they are none, or one is past what a reader takes. The caller frees it.
    fn fillings(t: *const Tree, first: NodeId) error{OutOfMemory}!?[]templates.Filling {
        const kept = t.templates.items[t.nodes.getPtr(first).?.template - 1];
        const found = try t.gpa.alloc(templates.Filling, kept.holes.len);
        if (t.isUse(kept, first, found)) return found;
        t.gpa.free(found);
        return null;
    }

    fn isUse(t: *const Tree, kept: templates.Kept, first: NodeId, found: []templates.Filling) bool {
        for (kept.holes, found) |hole, *f| {
            const node = t.nodes.getPtr(first + hole.node) orelse return false;
            const value = if (hole.tag == 0) node.text.items else node.props.items[node.find(hole.tag) orelse return false].value;
            if ((hole.type == .string or hole.type == .url) and value.len > t.limits.max_hole_bytes) return false;
            f.* = .{ .type = hole.type, .value = value };
        }
        for (kept.nodes, kept.places, first..) |is, place, id| {
            const node = t.nodes.getPtr(@intCast(id)) orelse return false;
            if (node.children.items.len != place.children) return false;
            // Its parent came before it, with as many children as it has in the template.
            if (id != first and t.nodes.getPtr(first + place.parent).?.children.items[place.index] != id) return false;
            const text: []const templates.Slot = if (is.slots.len > 0 and is.slots[0].tag == 0) is.slots[0..1] else &.{};
            const same = if (text.len == 0) "" else valueIn(text[0], found);
            if (!std.mem.eql(u8, node.text.items, same)) return false;
            const props = is.slots[text.len..];
            if (node.props.items.len != props.len) return false;
            for (node.props.items, props) |p, slot| {
                if (p.tag != slot.tag or !std.mem.eql(u8, p.value, valueIn(slot, found))) return false;
            }
        }
        return true;
    }

    fn valueIn(slot: templates.Slot, found: []const templates.Filling) []const u8 {
        return if (slot.hole == 0) slot.value else found[slot.hole - 1].value;
    }

    /// Has a use of its template make the nodes from `first` on, in place of the operations that do,
    /// which are all that was written to `out` after `from`. The template goes before it when it is
    /// not in `known`.
    fn shorten(t: *const Tree, out: *Batch, from: Batch.Mark, first: NodeId, attach: templates.Attach, values: []const templates.Filling, known: []bool) !void {
        const id = t.nodes.getPtr(first).?.template;
        const plain = out.mark();
        out.back(from);
        if (!known[id - 1]) {
            const kept = t.templates.items[id - 1];
            try out.template(id, @intCast(kept.holes.len), kept.nodes);
        }
        const start = out.mark();
        try out.useTemplate(id, first, attach, values);
        // A reader counts what it writes out.
        out.ops = start.ops + (plain.ops - from.ops);
        out.more += (plain.len - from.len) - (out.bytes().len - start.len);
        known[id - 1] = true;
    }

    /// The children of `id`, in order.
    pub fn children(t: *const Tree, id: NodeId) []const NodeId {
        const node = t.nodes.getPtr(id) orelse return &.{};
        return node.children.items;
    }

    /// What a reader checks of the whole tree after a batch (`docs/VIEW.md`, section 3): every
    /// node is reachable from the root (or the tree is empty), none is deeper than
    /// `max_depth` levels, its text and string values fit `max_tree_bytes`, forms, controls and
    /// options are where they may be, each form's names different, and so are runs of text, links
    /// and images, each with the properties it must have; each long list holds rows it has, in order,
    /// and says so when they are not all; and the blocks of a text hold what they may.
    pub fn check(t: *const Tree) TreeCheck!void {
        if (t.root == 0) return if (t.nodes.count() == 0) {} else error.Unattached;
        const Item = struct {
            id: NodeId,
            level: u32,
            in_form: bool = false,
            in_label: bool = false,
            in_list: bool = false,
            in_text: bool = false,
            in_link: bool = false,
            /// Its parent is a long list.
            in_rows: bool = false,
            /// The long lists it is in.
            lists: u32 = 0,
            /// The element it is in.
            parent: u32 = 0,
            /// The blocks that nest it is in.
            blocks: u32 = 0,
            in_article: bool = false,
        };
        var stack: std.ArrayList(Item) = .empty;
        defer stack.deinit(t.gpa);
        try stack.append(t.gpa, .{ .id = t.root, .level = 1 });
        // The names of the form being walked: forms do not nest, and the walk ends one before
        // it meets the next.
        var names: std.StringHashMapUnmanaged(void) = .empty;
        defer names.deinit(t.gpa);
        var reached: usize = 0;
        var strings: usize = 0;
        var images: u32 = 0;
        var state_styles: u32 = 0;
        var disclosures: u32 = 0;
        var shortcuts: u32 = 0;
        while (stack.pop()) |item| {
            if (item.level > t.limits.max_depth) return error.TooDeep;
            const node = t.nodes.getPtr(item.id).?;
            reached += 1;
            strings += node.text.items.len;
            for (node.props.items) |p| {
                if (isString(p.tag)) strings += p.value.len;
                state_styles += @intFromBool(isStateStyle(p.tag));
                shortcuts += @intFromBool(p.tag == @backingInt(vocab.Property.shortcut));
            }
            if (shortcuts > t.limits.max_shortcuts) return error.TooManyShortcuts;
            if (state_styles > t.limits.max_state_styles) return error.TooManyStateStyles;
            if (strings > t.limits.max_tree_bytes) return error.TreeTooLarge;
            const form = isOne(node.element, &.{.form});
            const control = isOne(node.element, &controls);
            const list = isOne(node.element, &lists);
            if (item.in_list != isOne(node.element, &.{.option})) return error.Misplaced;
            if (form and item.in_form) return error.Misplaced;
            if (item.in_label and (control or isOne(node.element, &.{ .button, .disclosure }))) return error.Misplaced;
            if (list and node.children.items.len > t.limits.max_options) return error.TooManyOptions;
            const text = isOne(node.element, &texts);
            const run = isOne(node.element, &runs);
            if (if (item.in_text) !run and !isOne(node.element, &.{.text}) else run) return error.Misplaced;
            if (item.in_label and isOne(node.element, &links)) return error.Misplaced;
            if ((item.in_label or item.in_link) and isOne(node.element, &overlays)) return error.Misplaced;
            if (item.in_link) {
                if (isOne(node.element, &acted_on)) return error.Misplaced;
                if (node.clickableBox()) return error.Misplaced;
            }
            if (!goesIn(node.element, item.parent)) return error.Misplaced;
            if (item.in_article and !isOne(node.element, &read) and (!isOne(node.element, &.{.box}) or node.clickableBox())) return error.Misplaced;
            const blocks = item.blocks + @intFromBool(isOne(node.element, &nested));
            if (blocks > t.limits.max_block_depth) return error.BlocksTooDeep;
            if (isOne(node.element, &.{.table})) try t.checkTable(node);
            if (isOne(node.element, &.{.table_row}) and node.children.items.len > t.limits.max_table_columns) return error.TooManyColumns;
            for (required(node.element)) |p| {
                if (node.find(@backingInt(p)) == null) return error.MissingProperty;
            }
            if (text and node.children.items.len > t.limits.max_runs) return error.TooManyRuns;
            if (isOne(node.element, &pictures)) {
                images += 1;
                if (images > t.limits.max_images) return error.TooManyImages;
            }
            if (isOne(node.element, &.{.disclosure})) {
                disclosures += 1;
                if (disclosures > t.limits.max_disclosures) return error.TooManyDisclosures;
            }
            const long = isOne(node.element, &.{.list});
            if (item.in_rows != isOne(node.element, &.{ .row, .list_rest })) return error.Misplaced;
            if (long) {
                if (item.lists >= t.limits.max_list_depth) return error.ListTooDeep;
                try t.checkList(node);
            }
            if (form) names.clearRetainingCapacity();
            if (control and item.in_form) if (node.find(@backingInt(vocab.Property.name))) |at| {
                if ((try names.getOrPut(t.gpa, node.props.items[at].value)).found_existing) return error.DuplicateName;
                if (names.count() > t.limits.max_form_controls) return error.TooManyControls;
            };
            for (node.children.items) |c| try stack.append(t.gpa, .{
                .id = c,
                .level = item.level + 1,
                .in_form = item.in_form or form,
                .in_label = item.in_label or isOne(node.element, &labels),
                .in_list = list,
                .in_text = text,
                .in_link = item.in_link or isOne(node.element, &.{.link_box}),
                .in_rows = long,
                .lists = item.lists + @intFromBool(long),
                .parent = node.element,
                .blocks = blocks,
                .in_article = item.in_article or isOne(node.element, &.{.article}),
            });
        }
        if (reached != t.nodes.count()) return error.Unattached;
        try t.checkNamed();
    }

    /// What a table holds: at most `max_table_rows` rows, of which only the first may head it.
    fn checkTable(t: *const Tree, table: *const Node) TreeCheck!void {
        if (table.children.items.len > t.limits.max_table_rows) return error.TooManyTableRows;
        for (table.children.items, 0..) |id, i| {
            const header = t.nodes.getPtr(id).?.value(.header_row) orelse continue;
            if (i > 0 and header[0] == 1) return error.Misplaced;
        }
    }

    /// The node a key is of.
    const Keyed = struct { id: NodeId, several: bool = false };
    /// The disclosure that toggles each node one does.
    const Openers = std.AutoHashMapUnmanaged(NodeId, NodeId);

    /// Each disclosure names one node it can show and hide, and each dialog, popover and menu is
    /// what `checkOverlay` says. Every node is in the tree.
    fn checkNamed(t: *const Tree) TreeCheck!void {
        var keyed: std.StringHashMapUnmanaged(Keyed) = .empty;
        defer keyed.deinit(t.gpa);
        var all = t.nodes.iterator();
        while (all.next()) |entry| {
            const key = entry.value_ptr.value(.key) orelse continue;
            const found = try keyed.getOrPut(t.gpa, key);
            if (found.found_existing) found.value_ptr.several = true else found.value_ptr.* = .{ .id = entry.key_ptr.* };
        }
        var openers: Openers = .empty;
        defer openers.deinit(t.gpa);
        all = t.nodes.iterator();
        while (all.next()) |entry| {
            if (!isOne(entry.value_ptr.element, &.{.disclosure})) continue;
            const target = keyed.get(entry.value_ptr.value(.toggles) orelse "") orelse return error.BadToggle;
            if (target.several) return error.BadToggle;
            const opener = try openers.getOrPut(t.gpa, target.id);
            if (opener.found_existing) return error.BadToggle;
            opener.value_ptr.* = entry.key_ptr.*;
            if (isOne(t.nodes.getPtr(target.id).?.element, &boxless)) return error.BadToggle;
            var up = entry.key_ptr.*;
            while (up != 0) : (up = t.nodes.getPtr(up).?.parent) {
                if (up == target.id) return error.BadToggle;
            }
        }
        var open: u32 = 0;
        all = t.nodes.iterator();
        while (all.next()) |entry| {
            if (!isOne(entry.value_ptr.element, &overlays)) continue;
            const opener = openers.get(entry.key_ptr.*) orelse return error.BadOverlay;
            const on = t.nodes.getPtr(opener).?.value(.checked) orelse "";
            open += @intFromBool(on.len == 1 and on[0] == 1);
            try t.checkOverlay(entry.key_ptr.*, opener, &keyed, &openers);
        }
        if (open > t.limits.max_open_overlays) return error.TooManyOpen;
    }

    /// The nearest node around `id` that is one of `elements`, not counting itself; 0 for none.
    fn around(t: *const Tree, id: NodeId, comptime elements: []const vocab.Element) NodeId {
        var up = t.nodes.getPtr(id).?.parent;
        while (up != 0) : (up = t.nodes.getPtr(up).?.parent) {
            if (isOne(t.nodes.getPtr(up).?.element, elements)) return up;
        }
        return 0;
    }

    /// The menu `id` is in, when no dialog or popover is nearer; 0 for none.
    fn menuAround(t: *const Tree, id: NodeId) NodeId {
        const up = t.around(id, &overlays);
        return if (up != 0 and isOne(t.nodes.getPtr(up).?.element, &.{.menu})) up else 0;
    }

    /// The dialog, popover or menu `id`, which `opener` toggles: the anchor of a popover or menu is
    /// one node with a box, not in it; such a one is in the same dialog as what toggles it; and a
    /// menu holds only items, and is opened from no menu that is opened from another.
    fn checkOverlay(
        t: *const Tree,
        id: NodeId,
        opener: NodeId,
        keyed: *const std.StringHashMapUnmanaged(Keyed),
        openers: *const Openers,
    ) TreeCheck!void {
        const node = t.nodes.getPtr(id).?;
        if (isOne(node.element, &.{.dialog})) return;
        if (node.value(.anchor)) |key| {
            const anchor = keyed.get(key) orelse return error.BadOverlay;
            if (anchor.several or isOne(t.nodes.getPtr(anchor.id).?.element, &boxless)) return error.BadOverlay;
            var up = anchor.id;
            while (up != 0) : (up = t.nodes.getPtr(up).?.parent) {
                if (up == id) return error.BadOverlay;
            }
        }
        if (t.around(id, &.{.dialog}) != t.around(opener, &.{.dialog})) return error.BadOverlay;
        if (!isOne(node.element, &.{.menu})) return;
        if (openers.get(t.menuAround(opener))) |above| {
            if (t.menuAround(above) != 0) return error.BadOverlay;
        }
        // What its disclosures open, from what each overlay is opened by.
        var menus: std.AutoHashMapUnmanaged(NodeId, void) = .empty;
        defer menus.deinit(t.gpa);
        var all = openers.iterator();
        while (all.next()) |entry| {
            if (isOne(t.nodes.getPtr(entry.key_ptr.*).?.element, &.{ .dialog, .menu })) try menus.put(t.gpa, entry.value_ptr.*, {});
        }
        var stack: std.ArrayList(NodeId) = .empty;
        defer stack.deinit(t.gpa);
        try stack.appendSlice(t.gpa, node.children.items);
        while (stack.pop()) |inside| {
            const item = t.nodes.getPtr(inside).?;
            if (isOne(item.element, &no_items)) return error.BadOverlay;
            if (isOne(item.element, &.{.disclosure}) and !menus.contains(inside)) return error.BadOverlay;
            try stack.appendSlice(t.gpa, item.children.items);
        }
    }

    /// What the long list `list` holds: rows, each once and in the order of their indices, all
    /// below its total, then at most one `list_rest`, which it must have when it does not hold all
    /// its rows.
    fn checkList(t: *const Tree, list: *const Node) TreeCheck!void {
        const total = list.number(.total_rows);
        if (@as(u64, total) * list.number(.row_height) > t.limits.max_list_height) return error.ListTooHigh;
        var next: u32 = 0;
        var held: u32 = 0;
        var rest = false;
        for (list.children.items) |id| {
            if (rest) return error.Misplaced;
            const node = t.nodes.getPtr(id).?;
            if (isOne(node.element, &.{.list_rest})) {
                rest = true;
                continue;
            }
            if (!isOne(node.element, &.{.row})) return error.Misplaced;
            held += 1;
            if (held > t.limits.max_list_rows) return error.TooManyRows;
            const index = node.number(.row_index);
            if (index >= total) return error.RowOutside;
            if (index < next) return error.RowOrder;
            next = index + 1;
        }
        if (held < total and !rest) return error.MissingRest;
    }

    /// The pending patch's bytes; `takePatch` forgets them.
    pub fn pendingPatch(t: *const Tree) []const u8 {
        return t.patch.bytes();
    }

    /// Forgets the pending patch (after it was handed over, or when a snapshot replaces it: for a
    /// host that reads templates, one of `takeSnapshot`, which says anew which it has).
    pub fn takePatch(t: *Tree) void {
        t.patch.clear();
    }

    /// The whole tree for the page's host, which has nothing yet or no longer follows, appended to
    /// `out`: its one encoding, but for the nodes of a template that are still a use of it, which
    /// go as one from `template.level` on. Forgets the pending patch.
    pub fn takeSnapshot(t: *Tree, out: *Batch) !void {
        @memset(t.known.items, false);
        try t.write(out, if (t.level >= templates.level) t.known.items else &.{});
        t.takePatch();
    }

    /// The tree's one encoding (`docs/VIEW.md`, section 7), appended to `out`: for each node in
    /// document order, `create`, `set` with all its properties, `text` when it is a text node
    /// with text, then `root` or `insert` under its parent at its index.
    pub fn snapshot(t: *const Tree, out: *Batch) !void {
        return t.write(out, &.{});
    }

    /// The tree as `takeSnapshot` says, or without uses when `known` is empty. Else it says of each
    /// template whether `out` declares it.
    fn write(t: *const Tree, out: *Batch, known: []bool) !void {
        if (t.root == 0) return;
        const Item = struct { id: NodeId, attach: templates.Attach };
        var stack: std.ArrayList(Item) = .empty;
        defer stack.deinit(t.gpa);
        try stack.append(t.gpa, .{ .id = t.root, .attach = .root });
        while (stack.pop()) |item| {
            const node = t.nodes.getPtr(item.id).?;
            if (known.len > 0 and node.template != 0) {
                if (try t.writeUse(out, item.id, item.attach, known)) continue;
            }
            try t.writeNode(out, item.id, item.attach);
            // Children in reverse, so the first is visited next.
            var i = node.children.items.len;
            while (i > 0) {
                i -= 1;
                try stack.append(t.gpa, .{ .id = node.children.items[i], .attach = .{ .under = .{ .parent = item.id, .index = i } } });
            }
        }
    }

    /// The nodes from `first` on as a use of their template, for `write`, if they are one still.
    fn writeUse(t: *const Tree, out: *Batch, first: NodeId, attach: templates.Attach, known: []bool) error{OutOfMemory}!bool {
        const f = try t.fillings(first) orelse return false;
        defer t.gpa.free(f);
        const from = out.mark();
        for (t.templates.items[t.nodes.getPtr(first).?.template - 1].places, first..) |place, id| {
            try t.writeNode(out, @intCast(id), if (id == first) attach else .{
                .under = .{ .parent = first + place.parent, .index = place.index },
            });
        }
        try t.shorten(out, from, first, attach, f, known);
        return true;
    }

    /// The operations that make the node `id` as it is, without its children, and put it where
    /// `attach` says.
    fn writeNode(t: *const Tree, out: *Batch, id: NodeId, attach: templates.Attach) !void {
        const node = t.nodes.getPtr(id).?;
        try out.create(id, node.element, fallbackTag(node.element));
        if (node.props.items.len > 0) try out.set(id, node.props.items);
        if (node.content == .text and node.text.items.len > 0) try out.text(id, node.text.items);
        switch (attach) {
            .root => try out.root(id),
            .under => |at| try out.insert(at.parent, @intCast(at.index), id),
        }
    }

    /// The tree's one encoding, into a new buffer the caller owns.
    pub fn snapshotBytes(t: *const Tree, gpa: std.mem.Allocator) ![]u8 {
        var b = Batch.init(gpa);
        errdefer b.deinit();
        try t.snapshot(&b);
        return b.w.bytes.toOwnedSlice(gpa);
    }

    /// Creates a node with a chosen `id` that no node has: for replaying a batch someone else
    /// wrote, such as a conformance vector. Pages use `create`, which goes on past every id.
    pub fn createWithId(t: *Tree, id: NodeId, element: vocab.Element) TreeError!void {
        if (id == 0 or t.contains(id)) return error.NoSuchNode;
        const next = t.next_id;
        defer if (t.next_id != 0) {
            t.next_id = @max(t.next_id, next);
        };
        t.next_id = id;
        _ = try t.create(element);
    }

    /// The node `id`'s element, properties and text, for tests and readers of the tree.
    pub fn get(t: *const Tree, id: NodeId) ?NodeView {
        const n = t.nodes.getPtr(id) orelse return null;
        return .{ .element = n.element, .parent = n.parent, .text = n.text.items, .props = n.props.items };
    }

    /// Whether the user can click node `id`: a box or a button that is `clickable`, the button
    /// neither disabled nor pending. It is what the page takes of a `click` event, which may be
    /// about the node as it was.
    pub fn takesClick(t: *const Tree, id: NodeId) bool {
        const node = t.nodes.getPtr(id) orelse return false;
        if (!isOne(node.element, &.{ .box, .button }) or !node.flag(.clickable)) return false;
        return !isOne(node.element, &.{.button}) or !(node.flag(.disabled) or node.flag(.pending));
    }

    /// Whether node `id` is a list that has the rows from `first` to `last`, no more than a list
    /// holds at once: what the page takes of a `viewport` event, which may be about the list as
    /// it was.
    pub fn hasRows(t: *const Tree, id: NodeId, first: u32, last: u32) bool {
        const list = t.nodes.getPtr(id) orelse return false;
        return isOne(list.element, &.{.list}) and first <= last and
            last < list.number(.total_rows) and last - first < t.limits.max_list_rows;
    }

    pub const NodeView = struct {
        element: u32,
        parent: NodeId,
        text: []const u8,
        props: []const Encoded,
    };
};

const testing = std.testing;

test "a change the reader would refuse leaves the tree and the patch as they were" {
    var t = Tree.init(testing.allocator, .{});
    defer t.deinit();
    const root = try t.create(.box);
    try t.setRoot(root);
    const text = try t.create(.text);
    try t.append(root, text);
    const before = t.pendingPatch().len;
    try testing.expectError(error.NotContainer, t.insert(text, 0, root));
    try testing.expectError(error.RootAsChild, t.insert(root, 0, root));
    try testing.expectError(error.NotText, t.setText(root, "x"));
    try testing.expectError(error.IndexOutOfRange, t.insert(root, 2, text));
    try testing.expectError(error.HasParent, t.setRoot(text));
    try testing.expectError(error.NoSuchNode, t.remove(99));
    try testing.expectError(error.BadValue, t.set(root, &.{.{ .gap = .{ .unit = .px, .value = -0.0 } }}));
    try testing.expectError(error.PropertyTwice, t.set(root, &.{ .{ .bold = true }, .{ .bold = false } }));
    try testing.expectEqual(before, t.pendingPatch().len);
    try t.check();
}

test "a node under its own descendant is a cycle" {
    var t = Tree.init(testing.allocator, .{});
    defer t.deinit();
    const a = try t.create(.box);
    try t.setRoot(a);
    const b = try t.create(.box);
    try t.append(a, b);
    const c = try t.create(.box);
    try t.append(b, c);
    try testing.expectError(error.Cycle, t.insert(c, 0, b));
}

test "unchanged values and text make an empty patch" {
    var t = Tree.init(testing.allocator, .{});
    defer t.deinit();
    const root = try t.create(.box);
    try t.setRoot(root);
    try t.set(root, &.{ .{ .flow = .column }, .{ .key = "app" } });
    const text = try t.create(.text);
    try t.append(root, text);
    try t.setText(text, "hi");
    t.takePatch();
    try t.set(root, &.{ .{ .key = "app" }, .{ .flow = .column } });
    try t.setText(text, "hi");
    try t.clear(root, &.{.gap});
    try testing.expectEqual(@as(usize, 0), t.pendingPatch().len);
}

test "a set goes in the order of the properties, whatever order they are given in" {
    const gpa = testing.allocator;
    var trees = [_]Tree{ .init(gpa, .{}), .init(gpa, .{}) };
    defer for (&trees) |*t| t.deinit();
    const px: vocab.Length = .{ .unit = .px, .value = 1 };
    const given = [_][]const vocab.Prop{
        &.{ .{ .key = "k" }, .{ .gap = px }, .{ .bold = true }, .{ .label = "l" } },
        &.{ .{ .label = "l" }, .{ .bold = true }, .{ .key = "k" }, .{ .gap = px } },
    };
    for (&trees, given) |*t, props| {
        const a = try t.create(.box);
        try t.set(a, props);
        try t.setRoot(a);
    }
    var r = wire.Reader.init(trees[1].pendingPatch());
    _ = try r.record();
    var set = wire.Reader.init((try r.record()).payload);
    _ = try set.integer();
    var last: u32 = 0;
    while (!set.atEnd()) {
        const tag = (try set.record()).tag;
        try testing.expect(tag > last);
        last = tag;
    }
    try testing.expectEqualSlices(u8, trees[0].pendingPatch(), trees[1].pendingPatch());
}

test "removing a subtree frees it and its ids stay used" {
    var t = Tree.init(testing.allocator, .{});
    defer t.deinit();
    const root = try t.create(.box);
    try t.setRoot(root);
    const row = try t.create(.box);
    try t.append(root, row);
    const label = try t.create(.text);
    try t.append(row, label);
    try t.remove(row);
    try testing.expectEqual(@as(usize, 1), t.count());
    try testing.expect(!t.contains(label));
    try testing.expect((try t.create(.text)) > label);
}

test "a node limit is a refusal, not a batch the reader refuses" {
    var t = Tree.init(testing.allocator, .{ .max_nodes = 2 });
    defer t.deinit();
    _ = try t.create(.box);
    _ = try t.create(.box);
    try testing.expectError(error.TooManyNodes, t.create(.box));
}

test "a whole tree is checked as a reader checks it" {
    var t = Tree.init(testing.allocator, .{ .max_depth = 3, .max_tree_bytes = 8 });
    defer t.deinit();
    try t.check();
    const root = try t.create(.box);
    try testing.expectError(error.Unattached, t.check());
    try t.setRoot(root);
    const a = try t.create(.box);
    try testing.expectError(error.Unattached, t.check());
    try t.append(root, a);
    const label = try t.create(.text);
    try t.append(a, label);
    // Three levels, eight bytes: exactly the bounds (an enumerated value is no string).
    try t.set(a, &.{ .{ .key = "row" }, .{ .flow = .row } });
    try t.setText(label, "hello");
    try t.check();
    try t.setText(label, "hello!");
    try testing.expectError(error.TreeTooLarge, t.check());
    try t.setText(label, "");
    const b = try t.create(.box);
    try t.append(root, b);
    try t.check();
    try t.append(b, a);
    try testing.expectError(error.TooDeep, t.check());
}

test "forms and options are checked as a reader checks them" {
    var t = Tree.init(testing.allocator, .{ .max_input_bytes = 4, .max_options = 1, .max_form_controls = 2 });
    defer t.deinit();
    const root = try t.create(.box);
    try t.setRoot(root);
    // Two forms may use one name; one form may not.
    const form = try t.create(.form);
    try t.append(root, form);
    const other = try t.create(.form);
    try t.append(root, other);
    const a = try t.create(.text_input);
    try t.append(form, a);
    try t.set(a, &.{.{ .name = "a" }});
    const b = try t.create(.checkbox);
    try t.append(other, b);
    try t.set(b, &.{.{ .name = "a" }});
    try t.check();
    try t.append(form, b);
    try testing.expectError(error.DuplicateName, t.check());
    try t.set(b, &.{.{ .name = "b" }});
    try t.check();
    // The bounds: text, named controls, options.
    try t.setText(a, "four");
    try testing.expectError(error.InputTooLong, t.setText(a, "fives"));
    const c = try t.create(.select);
    try t.append(form, c);
    try t.check();
    try t.set(c, &.{.{ .name = "c" }});
    try testing.expectError(error.TooManyControls, t.check());
    try t.clear(c, &.{.name});
    const one = try t.create(.option);
    try t.append(c, one);
    try t.check();
    const two = try t.create(.option);
    try t.append(c, two);
    try testing.expectError(error.TooManyOptions, t.check());
    // An option belongs in a list, and nothing else does.
    try t.append(root, two);
    try testing.expectError(error.Misplaced, t.check());
    try t.remove(two);
    try t.remove(one);
    try t.append(c, b);
    try testing.expectError(error.Misplaced, t.check());
    // No form in a form, no control in a label.
    try t.append(form, b);
    try t.append(form, other);
    try testing.expectError(error.Misplaced, t.check());
    try t.append(root, other);
    try t.check();
    try t.append(b, a);
    try testing.expectError(error.Misplaced, t.check());
}

test "a URL is relative or of a listed scheme, exactly as it is written" {
    for ([_][]const u8{ "/orders/1", "orders/1?q=1#top", "#top", "/a:b", "https://shop.test/a%20b", "HTTPS://shop.test", "mailto:a@b.c" }) |good| {
        try checkUrl(good);
    }
    for ([_][]const u8{ "", "javascript:alert(1)", "data:text/html,x", "file:///etc/passwd", ":x", "//evil.test/x", "java\tscript:x", " /a", "/\\evil.test", "/a\"b", "/\u{e9}" }) |bad| {
        try testing.expectError(error.BadUrl, checkUrl(bad));
    }
}

test "text, links and images are checked as a reader checks them" {
    var t = Tree.init(testing.allocator, .{ .max_runs = 2, .max_images = 1, .max_url_bytes = 8, .max_image_side = 100 });
    defer t.deinit();
    const root = try t.create(.box);
    try t.setRoot(root);
    // A text is a run where runs go; the others are nowhere else.
    const words = try t.create(.paragraph);
    try t.append(root, words);
    const plain = try t.create(.text);
    try t.append(words, plain);
    const link = try t.create(.link);
    try t.append(words, link);
    try testing.expectError(error.MissingProperty, t.check());
    try testing.expectError(error.BadUrl, t.set(link, &.{.{ .href = .{ .text = "//a.test" } }}));
    try testing.expectError(error.UrlTooLong, t.set(link, &.{.{ .href = .{ .text = "/12345678" } }}));
    try t.set(link, &.{.{ .href = .{ .text = "/1234567" } }});
    try t.check();
    const strong = try t.create(.strong);
    try t.append(words, strong);
    try testing.expectError(error.TooManyRuns, t.check());
    try t.append(root, strong);
    try testing.expectError(error.Misplaced, t.check());
    try t.remove(strong);
    const box = try t.create(.box);
    try t.remove(plain);
    try t.append(words, box);
    try testing.expectError(error.Misplaced, t.check());
    // A heading has a level of 1 to 6.
    const heading = try t.create(.heading);
    try t.append(root, heading);
    try t.append(root, box);
    try testing.expectError(error.MissingProperty, t.check());
    for ([_]u32{ 0, 7 }) |n| try testing.expectError(error.OutOfRange, t.set(heading, &.{.{ .heading_level = n }}));
    try t.set(heading, &.{.{ .heading_level = 6 }});
    try t.check();
    // An image says where it is and how large, within the bounds.
    const image = try t.create(.image);
    try t.append(root, image);
    try t.set(image, &.{ .{ .src = .{ .text = "/a.png" } }, .{ .image_width = 100 } });
    try testing.expectError(error.MissingProperty, t.check());
    for ([_]u32{ 0, 101 }) |n| try testing.expectError(error.OutOfRange, t.set(image, &.{.{ .image_height = n }}));
    try t.set(image, &.{.{ .image_height = 1 }});
    try t.check();
    const second = try t.create(.image);
    try t.append(root, second);
    try t.set(second, &.{ .{ .src = .{ .text = "/a.png" } }, .{ .image_width = 1 }, .{ .image_height = 1 } });
    try testing.expectError(error.TooManyImages, t.check());
    try t.remove(second);
    // Nothing the user acts on is in a link, and no link is in a label.
    const card = try t.create(.link_box);
    try t.append(root, card);
    try t.set(card, &.{.{ .href = .{ .text = "/" } }});
    try t.append(card, box);
    try t.check();
    try t.set(box, &.{.{ .clickable = true }});
    try testing.expectError(error.Misplaced, t.check());
    try t.set(box, &.{.{ .clickable = false }});
    try t.append(box, words);
    try testing.expectError(error.Misplaced, t.check());
    try t.append(root, words);
    const button = try t.create(.button);
    try t.append(box, button);
    try testing.expectError(error.Misplaced, t.check());
    try t.append(root, button);
    try t.append(button, words);
    try testing.expectError(error.Misplaced, t.check());
}

test "what a page declares of a look in a state is bounded as a reader bounds it" {
    var t = Tree.init(testing.allocator, .{ .max_state_styles = 2 });
    defer t.deinit();
    const root = try t.create(.box);
    try t.setRoot(root);
    try testing.expectError(error.OutOfRange, t.set(root, &.{.{ .hover_opacity = 101 }}));
    try t.set(root, &.{ .{ .hover_opacity = 100 }, .{ .pressed_background = vocab.Color.rgb(0xcccccc) } });
    try t.check();
    try testing.expectError(error.OutOfRange, t.set(root, &.{.{ .quiet_time = vocab.max_quiet_time + 1 }}));
    try t.set(root, &.{.{ .disabled_opacity = 0 }});
    try testing.expectError(error.TooManyStateStyles, t.check());
    try t.clear(root, &.{.hover_opacity});
    try t.check();
}

test "a disclosure names one node it can hide, as a reader checks it" {
    var t = Tree.init(testing.allocator, .{ .max_disclosures = 2 });
    defer t.deinit();
    const root = try t.create(.box);
    try t.setRoot(root);
    const more = try t.create(.disclosure);
    try t.append(root, more);
    try testing.expectError(error.MissingProperty, t.check());
    try t.set(more, &.{.{ .toggles = "panel" }});
    try testing.expectError(error.BadToggle, t.check());
    const panel = try t.create(.box);
    try t.append(root, panel);
    try t.set(panel, &.{.{ .key = "panel" }});
    try t.check();
    // Two nodes with the key, and two disclosures of one node.
    try t.set(root, &.{.{ .key = "panel" }});
    try testing.expectError(error.BadToggle, t.check());
    try t.clear(root, &.{.key});
    const less = try t.create(.disclosure);
    try t.append(root, less);
    try t.set(less, &.{.{ .toggles = "panel" }});
    try testing.expectError(error.BadToggle, t.check());
    // Around it, itself, and what has no box.
    try t.set(less, &.{ .{ .toggles = "less" }, .{ .key = "less" } });
    try testing.expectError(error.BadToggle, t.check());
    try t.remove(less);
    try t.append(panel, more);
    try testing.expectError(error.BadToggle, t.check());
    try t.append(root, more);
    const words = try t.create(.text);
    try t.append(panel, words);
    try t.clear(panel, &.{.key});
    try t.set(words, &.{.{ .key = "panel" }});
    try testing.expectError(error.BadToggle, t.check());
    try t.clear(words, &.{.key});
    try t.set(panel, &.{.{ .key = "panel" }});
    try t.check();
    // It is a button: none is in one.
    const button = try t.create(.button);
    try t.append(root, button);
    try t.append(button, more);
    try testing.expectError(error.Misplaced, t.check());
    try t.append(root, more);
    // One past the bound.
    for ([_][]const u8{ "a", "b" }) |key| {
        const box = try t.create(.box);
        try t.append(root, box);
        try t.set(box, &.{.{ .key = key }});
        const one = try t.create(.disclosure);
        try t.append(root, one);
        try t.set(one, &.{.{ .toggles = key }});
    }
    try testing.expectError(error.TooManyDisclosures, t.check());
}

/// Adds to `parent` a disclosure and the `element` it toggles, by `key`.
fn opened(t: *Tree, parent: NodeId, element: vocab.Element, key: []const u8) ![2]NodeId {
    const opener = try t.create(.disclosure);
    try t.append(parent, opener);
    try t.set(opener, &.{.{ .toggles = key }});
    const over = try t.create(element);
    try t.append(parent, over);
    try t.set(over, &.{.{ .key = key }});
    return .{ opener, over };
}

test "a dialog, popover or menu is toggled and has an anchor, as a reader checks it" {
    var t = Tree.init(testing.allocator, .{ .max_open_overlays = 1 });
    defer t.deinit();
    const root = try t.create(.box);
    try t.setRoot(root);
    const alone = try t.create(.dialog);
    try t.append(root, alone);
    try testing.expectError(error.BadOverlay, t.check());
    try t.remove(alone);
    const ask, const dialog = try opened(&t, root, .dialog, "ask");
    const tip, const popover = try opened(&t, root, .popover, "tip");
    try t.check();
    // Its anchor: missing, in it, without a box, then one it can be beside.
    try t.set(popover, &.{.{ .anchor = "code" }});
    try testing.expectError(error.BadOverlay, t.check());
    const code = try t.create(.box);
    try t.append(popover, code);
    try t.set(code, &.{.{ .key = "code" }});
    try testing.expectError(error.BadOverlay, t.check());
    try t.remove(code);
    const words = try t.create(.text);
    try t.append(root, words);
    try t.set(words, &.{.{ .key = "code" }});
    try testing.expectError(error.BadOverlay, t.check());
    try t.set(words, &.{.{ .key = "word" }});
    try t.set(popover, &.{.{ .anchor = "ask" }});
    try testing.expectError(error.BadToggle, blk: {
        try t.set(root, &.{.{ .key = "ask" }});
        break :blk t.check();
    });
    try t.clear(root, &.{.key});
    try t.check();
    // In the dialog, with what opens it outside.
    try t.append(dialog, popover);
    try testing.expectError(error.BadOverlay, t.check());
    try t.append(dialog, tip);
    try t.clear(popover, &.{.anchor});
    try t.check();
    // Two open, where one may be.
    try t.set(ask, &.{.{ .checked = true }});
    try t.check();
    try t.set(tip, &.{.{ .checked = true }});
    try testing.expectError(error.TooManyOpen, t.check());
    try t.set(tip, &.{.{ .checked = false }});
    // None is in a button.
    const button = try t.create(.button);
    try t.append(root, button);
    try t.append(button, dialog);
    try testing.expectError(error.Misplaced, t.check());
}

test "a menu holds items, and opens one more, as a reader checks it" {
    var t = Tree.init(testing.allocator, .{});
    defer t.deinit();
    const root = try t.create(.box);
    try t.setRoot(root);
    _, const menu = try opened(&t, root, .menu, "a");
    for ([_]vocab.Element{ .button, .checkbox }) |element| try t.append(menu, try t.create(element));
    try t.check();
    for ([_]vocab.Element{ .text_input, .radio_group, .select }) |element| {
        const control = try t.create(element);
        try t.append(menu, control);
        try testing.expectError(error.BadOverlay, t.check());
        try t.remove(control);
    }
    // An item may open a dialog, but hide no part of the page.
    const item, const other = try opened(&t, root, .dialog, "b");
    try t.append(menu, item);
    try t.check();
    try t.remove(other);
    const part = try t.create(.box);
    try t.append(root, part);
    try t.set(part, &.{.{ .key = "b" }});
    try testing.expectError(error.BadOverlay, t.check());
    try t.remove(part);
    // A menu from its item, and one from an item of that.
    const second = try t.create(.menu);
    try t.append(root, second);
    try t.set(second, &.{.{ .key = "b" }});
    try t.check();
    const last, _ = try opened(&t, root, .menu, "c");
    try t.append(second, last);
    try testing.expectError(error.BadOverlay, t.check());
}

test "a disclosure of a list or in a row comes and goes with it, as a reader checks it" {
    var t = Tree.init(testing.allocator, .{});
    defer t.deinit();
    const root = try t.create(.box);
    try t.setRoot(root);
    const outside = try t.create(.disclosure);
    try t.append(root, outside);
    try t.set(outside, &.{.{ .toggles = "rows" }});
    const list = try t.create(.list);
    try t.append(root, list);
    try t.set(list, &.{ .{ .key = "rows" }, .{ .total_rows = 2 }, .{ .row_height = 20 } });
    const row = try t.create(.row);
    try t.append(list, row);
    try t.set(row, &.{ .{ .key = "row" }, .{ .row_index = 0 } });
    const inside = try t.create(.disclosure);
    try t.append(row, inside);
    try t.set(inside, &.{.{ .toggles = "more" }});
    const more = try t.create(.box);
    try t.append(row, more);
    try t.set(more, &.{.{ .key = "more" }});
    try t.append(list, try t.create(.list_rest));
    try t.check();
    // One outside the list may toggle its row, and is left with nothing when the row goes.
    try t.set(outside, &.{.{ .toggles = "row" }});
    try t.check();
    try t.remove(row);
    try testing.expectError(error.BadToggle, t.check());
    try t.set(outside, &.{.{ .toggles = "rows" }});
    try t.check();
}

test "a page binds no key it may not, as a reader checks it" {
    var t = Tree.init(testing.allocator, .{ .max_shortcuts = 1 });
    defer t.deinit();
    const root = try t.create(.box);
    try t.setRoot(root);
    for (vocab.reserved_keys) |chord| {
        try testing.expectError(error.BadShortcut, t.set(root, &.{.{ .shortcut = chord }}));
    }
    for ([_][]const u8{ "", "K", "kk", "f1", "alt-k", "shift-secondary-k", "shift-1", "secondary-" }) |chord| {
        try testing.expectError(error.BadShortcut, t.set(root, &.{.{ .shortcut = chord }}));
    }
    for ([_][]const u8{ "k", "shift-k", "secondary-shift-k", "secondary-enter", "?", "secondary-/" }) |chord| {
        try t.set(root, &.{.{ .shortcut = chord }});
    }
    try t.check();
    const button = try t.create(.button);
    try t.append(root, button);
    try t.set(button, &.{.{ .shortcut = "k" }});
    try testing.expectError(error.TooManyShortcuts, t.check());
    try t.clear(root, &.{.shortcut});
    try t.check();
}

test "a page that hears no edit cannot write over one" {
    var t = Tree.init(testing.allocator, .{});
    defer t.deinit();
    const input = try t.create(.text_input);
    try t.setRoot(input);
    try t.set(input, &.{.{ .edits = 0 }});
    const before = t.pendingPatch().len;
    try testing.expectError(error.EditsAhead, t.set(input, &.{.{ .edits = 1 }}));
    try testing.expectEqual(before, t.pendingPatch().len);
}

test "a long list is checked as a reader checks it" {
    var t = Tree.init(testing.allocator, .{ .max_list_rows = 3, .max_total_rows = 50, .max_row_height = 40, .max_list_height = 1000 });
    defer t.deinit();
    const root = try t.create(.box);
    try t.setRoot(root);
    const list = try t.create(.list);
    try t.append(root, list);
    try testing.expectError(error.MissingProperty, t.check());
    try testing.expectError(error.OutOfRange, t.set(list, &.{.{ .total_rows = 51 }}));
    for ([_]u32{ 0, 41 }) |n| try testing.expectError(error.OutOfRange, t.set(list, &.{.{ .row_height = n }}));
    try t.set(list, &.{ .{ .total_rows = 0 }, .{ .row_height = 40 } });
    try t.check();
    // It holds no row and has some: it must say so, with nothing after it.
    try t.set(list, &.{.{ .total_rows = 25 }});
    try testing.expectError(error.MissingRest, t.check());
    const rest = try t.create(.list_rest);
    try t.append(list, rest);
    try t.check();
    try t.set(list, &.{.{ .total_rows = 26 }});
    try testing.expectError(error.ListTooHigh, t.check());
    try t.set(list, &.{.{ .total_rows = 5 }});
    const first = try t.create(.row);
    try t.insert(list, 0, first);
    try testing.expectError(error.MissingProperty, t.check());
    try t.set(first, &.{.{ .row_index = 2 }});
    try t.check();
    try t.append(list, first);
    try testing.expectError(error.Misplaced, t.check());
    try t.insert(list, 0, first);
    // Rows are in order, each once, and below the total.
    const second = try t.create(.row);
    try t.insert(list, 1, second);
    for ([_]u32{ 0, 1, 2 }) |n| {
        try t.set(second, &.{.{ .row_index = n }});
        try testing.expectError(error.RowOrder, t.check());
    }
    try t.set(second, &.{.{ .row_index = 5 }});
    try testing.expectError(error.RowOutside, t.check());
    try t.set(second, &.{.{ .row_index = 4 }});
    try t.check();
    for ([_]u32{ 0, 1 }) |n| {
        const more = try t.create(.row);
        try t.insert(list, n, more);
        try t.set(more, &.{.{ .row_index = n }});
        try if (n == 0) t.check() else testing.expectError(error.TooManyRows, t.check());
        if (n == 1) try t.remove(more);
    }
    // Only rows and what is said of the others are in a list, and those nowhere else.
    try t.append(root, second);
    try testing.expectError(error.Misplaced, t.check());
    try t.remove(second);
    const box = try t.create(.box);
    try t.insert(list, 0, box);
    try testing.expectError(error.Misplaced, t.check());
    try t.append(root, rest);
    try t.append(root, box);
    try testing.expectError(error.Misplaced, t.check());
    try t.append(list, rest);
    // A list in a row of a list, and no deeper.
    var row = first;
    for (0..2) |depth| {
        const inner = try t.create(.list);
        try t.set(inner, &.{ .{ .total_rows = 1 }, .{ .row_height = 1 } });
        const only = try t.create(.row);
        try t.set(only, &.{.{ .row_index = 0 }});
        try t.append(inner, only);
        try t.append(row, inner);
        try if (depth == 0) t.check() else testing.expectError(error.ListTooDeep, t.check());
        row = only;
    }
}
