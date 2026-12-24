//! Templates (`docs/VIEW.md`, section 20): a subtree said once, with numbered holes for what
//! differs from use to use, and the uses that fill them. The rows of a long list hold the same
//! boxes, styles and links, and differ in a few words.
//!
//! A page gives its tree a template (`view.Tree.template`) and makes nodes by it
//! (`view.Tree.use`). They are nodes like any others. A host that reads templates is sent the use,
//! and any other the nodes one by one, so a page says nothing of the host it is on:
//!
//! ```zig
//! const order = try page.tree.template(&.{
//!     .{ .depth = 0, .element = .row, .holes = &.{.{ .row_index, 1 }} },
//!     .{ .depth = 1, .element = .link_box, .holes = &.{.{ .href, 2 }} },
//!     .{ .depth = 2, .element = .text, .text = .{ .hole = 3 } },
//! });
//! _ = try page.tree.use(order, .{ .under = .{ .parent = list, .index = 0 } }, &.{
//!     .{ .count = 7 },
//!     .{ .url = "/orders/7" },
//!     .{ .string = "Order 7" },
//! });
//! ```

const std = @import("std");
const vocab = @import("vocab.zig");
const wire = @import("wire.zig");

/// The first vocabulary level that has templates.
pub const level: u32 = 7;

/// A template of a tree, as `view.Tree.template` returned it: its id in the batches.
pub const Id = enum(u32) { _ };

/// The type of a value that fills a hole, as the byte that says it.
pub const Type = enum(u8) {
    bool = 1,
    length = 2,
    color = 3,
    /// A string, or a text.
    string = 4,
    url = 5,
    /// An enumerated value.
    @"enum" = 6,
    count = 7,
};

/// A value that fills a hole, of the type of the property it goes into.
pub const Value = union(Type) {
    bool: bool,
    length: vocab.Length,
    color: vocab.Color,
    string: []const u8,
    url: []const u8,
    /// Its number (`@backingInt(vocab.Align.center)`).
    @"enum": u32,
    count: u32,
};

/// Where a use puts its first node.
pub const Attach = union(enum) {
    /// It is the root.
    root,
    /// Before the child of `parent` at `index`, or at its end when that is how many it has.
    under: struct { parent: u32, index: usize },
};

/// A node of a template.
pub const Node = struct {
    /// How deep it is in the template. The first node is at 0, and is the only one that is; any
    /// other is at most one deeper than the node before it, and its parent is the last node before
    /// it that is one less deep.
    depth: u32,
    element: vocab.Element,
    /// The properties that are the same in every use.
    props: []const vocab.Prop = &.{},
    /// Those a use gives the value of, each with the number of its hole.
    holes: []const Hole = &.{},
    /// Its text, for an element that has one.
    text: Text = .{ .same = "" },
};

/// A property and the number of the hole that fills it. Holes are numbered from 1, and one may be
/// in several places that take values of one type.
pub const Hole = struct { vocab.Property, u32 };

/// The text of a node: the same in every use, or what fills a hole.
pub const Text = union(enum) {
    same: []const u8,
    hole: u32,
};

/// Why the nodes given for a template are none. What a reader finds wrong with a property of a node
/// is found as for a node of the tree (`view.TreeError`).
pub const Error = error{
    /// No nodes, depths that make no subtree, a hole that is in no place or takes values of two
    /// types, or a property in a hole whose type this SDK does not encode.
    BadTemplate,
    /// More templates, nodes in one, or holes in one than a reader takes.
    TooManyTemplates,
    TooManyTemplateNodes,
    TooManyHoles,
    /// A template whose record is longer than `max_template_bytes`.
    TemplateTooLarge,
};

/// Why the values given for a use do not fit its template.
pub const UseError = error{
    /// Not one value for each hole.
    HoleCount,
    /// A value of another type than its hole takes.
    HoleMistyped,
};

/// A property or the text of a template's node as the bytes have it.
pub const Slot = struct {
    /// The property's tag; 0: the text.
    tag: u32,
    /// The number of the hole that fills it; 0 when it has `value`.
    hole: u32 = 0,
    /// The value's bytes, as in a `set`.
    value: []const u8 = "",
};

/// A node of a template as the bytes have it.
pub const WireNode = struct {
    depth: u32,
    /// Its element's tag, and that of its fallback (0: none).
    element: u32,
    fallback: u32,
    /// Ascending by tag.
    slots: []const Slot,
};

/// What fills a hole, as the bytes have it.
pub const Filling = struct {
    type: Type,
    /// The value's bytes, as in a `set`.
    value: []const u8,
};

/// The payload of a `template`, after its id and the number of its holes.
pub fn writeNodes(w: *wire.Writer, nodes: []const WireNode) !void {
    for (nodes) |node| {
        const at: wire.Writer.Open = .{ .start = w.bytes.items.len };
        try w.integer(node.depth);
        try w.integer(node.element);
        try w.integer(node.fallback);
        for (node.slots) |slot| {
            try w.integer(slot.tag);
            try w.integer(slot.hole);
            if (slot.hole == 0) try w.string(slot.value);
        }
        try w.close(at);
    }
}

/// What fills the holes of a use, one after another.
pub fn writeFillings(w: *wire.Writer, fillings: []const Filling) !void {
    for (fillings) |f| {
        try w.raw(&.{@backingInt(f.type)});
        switch (f.type) {
            .string, .url => try w.string(f.value),
            else => try w.raw(f.value),
        }
    }
}

/// The type of the values of `property`; null for one this SDK does not encode.
pub fn typeOf(property: vocab.Property) ?Type {
    switch (property) {
        inline else => |p| return switch (@FieldType(vocab.Prop, @tagName(p))) {
            bool => .bool,
            vocab.Length => .length,
            vocab.Color => .color,
            []const u8 => .string,
            vocab.Url => .url,
            u32 => .count,
            vocab.Raw => null,
            else => .@"enum",
        },
    }
}

/// `value` as `property`; null when it is of another type, or is an enumerated value that the
/// property does not have.
pub fn propOf(property: vocab.Property, value: Value) ?vocab.Prop {
    switch (property) {
        inline else => |p| {
            const name = @tagName(p);
            const T = @FieldType(vocab.Prop, name);
            const v: T = switch (T) {
                bool => if (value == .bool) value.bool else return null,
                vocab.Length => if (value == .length) value.length else return null,
                vocab.Color => if (value == .color) value.color else return null,
                []const u8 => if (value == .string) value.string else return null,
                vocab.Url => if (value == .url) .{ .text = value.url } else return null,
                u32 => if (value == .count) value.count else return null,
                vocab.Raw => return null,
                else => if (value == .@"enum") std.enums.fromInt(T, value.@"enum") orelse return null else return null,
            };
            return @unionInit(vocab.Prop, name, v);
        },
    }
}

/// A template as a tree keeps it.
pub const Kept = struct {
    holes: []const Source,
    nodes: []const WireNode,
    /// Of each node, where it is in the template.
    places: []const Place,

    /// The first of the places a hole fills: which of the nodes, and the property there (0: the
    /// text).
    pub const Source = struct { type: Type, node: u32, tag: u32 };

    /// Which of the nodes a node's parent is, its index there, and how many children it has. The
    /// first node has no parent here.
    pub const Place = struct { parent: u32 = 0, index: u32 = 0, children: u32 = 0 };
};
