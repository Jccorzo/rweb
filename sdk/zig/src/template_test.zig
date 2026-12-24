//! Templates on a page's side: what a use makes, how it goes to a host that reads templates and
//! to one that does not, and that both draw the same.

const std = @import("std");
const testing = std.testing;
const guest = @import("guest.zig");
const template = @import("template.zig");
const view = @import("view.zig");
const vocab = @import("vocab.zig");
const wire = @import("wire.zig");

/// Writes out the uses in a batch, as `docs/VIEW.md` says a reader does, with the templates it has
/// from the batches before.
const Reader = struct {
    arena: std.mem.Allocator,
    has: std.AutoHashMapUnmanaged(u32, Template) = .empty,

    const Slot = struct { node: usize, tag: u32, hole: u32, value: []const u8 };
    const Node = struct { depth: u32, element: u32, fallback: u32 };
    const Template = struct { holes: u32, nodes: []const Node, slots: []const Slot };

    fn writeOut(r: *Reader, batch: []const u8) !view.Batch {
        var out = view.Batch.init(r.arena);
        // What a template says outlives the batch.
        var records = wire.Reader.init(try r.arena.dupe(u8, batch));
        while (!records.atEnd()) {
            const record = try records.record();
            var p = wire.Reader.init(record.payload);
            switch (record.tag) {
                @backingInt(vocab.Operation.template) => {
                    const id = try p.integer();
                    if (r.has.contains(id)) return error.TemplateExists;
                    try r.has.put(r.arena, id, try r.read(&p));
                },
                @backingInt(vocab.Operation.use_template) => try r.use(&p, &out),
                else => try out.record(record.tag, record.payload),
            }
        }
        return out;
    }

    fn read(r: *Reader, p: *wire.Reader) !Template {
        const holes = try p.integer();
        var nodes: std.ArrayList(Node) = .empty;
        var slots: std.ArrayList(Slot) = .empty;
        while (!p.atEnd()) {
            var n = wire.Reader.init(try p.take(try p.integer()));
            const node: Node = .{ .depth = try n.integer(), .element = try n.integer(), .fallback = try n.integer() };
            while (!n.atEnd()) {
                const tag = try n.integer();
                const hole = try n.integer();
                try slots.append(r.arena, .{ .node = nodes.items.len, .tag = tag, .hole = hole, .value = if (hole == 0) try n.take(try n.integer()) else "" });
            }
            try nodes.append(r.arena, node);
        }
        return .{ .holes = holes, .nodes = nodes.items, .slots = slots.items };
    }

    fn use(r: *Reader, p: *wire.Reader, out: *view.Batch) !void {
        const t = r.has.get(try p.integer()) orelse return error.NoSuchTemplate;
        const first = try p.integer();
        const under = try p.integer();
        const index = if (under == 0) 0 else try p.integer();
        var values: std.ArrayList([]const u8) = .empty;
        while (!p.atEnd()) {
            const value = switch (@as(template.Type, @fromBackingInt(@intCast(try p.integer())))) {
                .bool => try p.take(1),
                .length => try p.take(5),
                .color => try p.take(4),
                .string, .url => try p.take(try p.integer()),
                .@"enum", .count => value: {
                    const from = p.pos;
                    _ = try p.integer();
                    break :value p.bytes[from..p.pos];
                },
            };
            try values.append(r.arena, value);
        }
        try testing.expectEqual(t.holes, values.items.len);
        for (t.nodes, 0..) |node, i| {
            const id = first + @as(u32, @intCast(i));
            try out.create(id, node.element, node.fallback);
            var props: std.ArrayList(view.Encoded) = .empty;
            var text: []const u8 = "";
            for (t.slots) |slot| {
                if (slot.node != i) continue;
                const value = if (slot.hole == 0) slot.value else values.items[slot.hole - 1];
                if (slot.tag == 0) text = value else try props.append(r.arena, .{ .tag = slot.tag, .value = value });
            }
            if (props.items.len > 0) try out.set(id, props.items);
            if (text.len > 0) try out.text(id, text);
            if (i > 0) {
                var above = i - 1;
                while (t.nodes[above].depth >= node.depth) above -= 1;
                var before: u32 = 0;
                for (t.nodes[above + 1 .. i]) |n| before += @intFromBool(n.depth == node.depth);
                try out.insert(first + @as(u32, @intCast(above)), before, id);
            } else if (under == 0) try out.root(id) else try out.insert(under, index, id);
        }
    }
};

/// A page's tree on a host that reads templates, and the same on one that does not.
const Pair = struct {
    arena: *std.heap.ArenaAllocator,
    known: view.Tree,
    plain: view.Tree,
    reader: Reader,

    fn init(limits: view.Limits) !Pair {
        const arena = try testing.allocator.create(std.heap.ArenaAllocator);
        arena.* = .init(testing.allocator);
        var p: Pair = .{
            .arena = arena,
            .known = .init(testing.allocator, limits),
            .plain = .init(testing.allocator, limits),
            .reader = .{ .arena = arena.allocator() },
        };
        p.known.level = template.level;
        p.plain.level = template.level - 1;
        return p;
    }

    fn deinit(p: *Pair) void {
        p.known.deinit();
        p.plain.deinit();
        p.arena.deinit();
        testing.allocator.destroy(p.arena);
    }

    fn both(p: *Pair) [2]*view.Tree {
        return .{ &p.known, &p.plain };
    }

    fn keep(p: *Pair, nodes: []const template.Node) !template.Id {
        const id = try p.plain.template(nodes);
        try testing.expectEqual(id, try p.known.template(nodes));
        return id;
    }

    fn use(p: *Pair, id: template.Id, parent: view.NodeId, index: usize, values: []const template.Value) !view.NodeId {
        const at: template.Attach = .{ .under = .{ .parent = parent, .index = index } };
        const first = try p.plain.use(id, at, values);
        try testing.expectEqual(first, try p.known.use(id, at, values));
        return first;
    }

    /// Takes the pending patches: written out, the one is the other. Returns how many templates it
    /// declares and how many uses it has.
    fn patch(p: *Pair) ![2]u32 {
        const sent = p.known.pendingPatch();
        const counted = try counts(sent);
        const out = try p.reader.writeOut(sent);
        try testing.expectEqualSlices(u8, p.plain.pendingPatch(), out.bytes());
        // What counts for a reader's bound is what it writes out, and the templates themselves.
        try testing.expectEqual(p.plain.patch.ops + counted[0], p.known.patch.ops);
        try testing.expect(p.known.patch.bytes().len + p.known.patch.more >= p.plain.patch.bytes().len);
        for (p.both()) |t| t.takePatch();
        try p.same();
        return counted;
    }

    /// Takes the whole tree of each, as `patch` the patches.
    fn whole(p: *Pair) ![2]u32 {
        var batches = [_]view.Batch{ .init(p.arena.allocator()), .init(p.arena.allocator()) };
        for (p.both(), &batches) |t, *batch| try t.takeSnapshot(batch);
        p.reader.has.clearRetainingCapacity();
        const out = try p.reader.writeOut(batches[0].bytes());
        try testing.expectEqualSlices(u8, batches[1].bytes(), out.bytes());
        try testing.expectEqual(0, p.known.pendingPatch().len);
        const counted = try counts(batches[0].bytes());
        try testing.expectEqual(batches[1].ops + counted[0], batches[0].ops);
        try p.same();
        return counted;
    }

    fn same(p: *Pair) !void {
        for (p.both()) |t| try t.check();
        const one = try p.known.snapshotBytes(p.arena.allocator());
        try testing.expectEqualSlices(u8, try p.plain.snapshotBytes(p.arena.allocator()), one);
    }
};

fn counts(batch: []const u8) ![2]u32 {
    var n: [2]u32 = .{ 0, 0 };
    var r = wire.Reader.init(batch);
    while (!r.atEnd()) switch ((try r.record()).tag) {
        @backingInt(vocab.Operation.template) => n[0] += 1,
        @backingInt(vocab.Operation.use_template) => n[1] += 1,
        else => {},
    };
    return n;
}

/// A row of a list of orders: a link to the order, with its state.
const order: []const template.Node = &.{
    .{ .depth = 0, .element = .row, .holes = &.{.{ .row_index, 1 }} },
    .{ .depth = 1, .element = .link_box, .props = &.{.{ .label = "an order" }}, .holes = &.{.{ .href, 2 }} },
    .{ .depth = 2, .element = .text, .text = .{ .hole = 3 } },
    .{ .depth = 2, .element = .text, .text = .{ .same = "sent" } },
};

fn orderValues(number: u32) [3]template.Value {
    return .{ .{ .count = number }, .{ .url = "/orders" }, .{ .string = "An order" } };
}

/// Gives each tree of `p` a list to put rows in, the node 2.
fn list(p: *Pair) !void {
    for (p.both()) |t| {
        const root = try t.create(.box);
        try t.setRoot(root);
        const rows = try t.create(.list);
        try t.set(rows, &.{ .{ .total_rows = 1000 }, .{ .row_height = 20 } });
        try t.append(root, rows);
        try t.append(rows, try t.create(.list_rest));
    }
}

test "a host that reads templates is sent a use, and any other the nodes" {
    var p = try Pair.init(.{});
    defer p.deinit();
    try list(&p);
    const id = try p.keep(order);
    // A template draws nothing by itself.
    try testing.expectEqual([2]u32{ 0, 0 }, try p.patch());
    const first = try p.use(id, 2, 0, &orderValues(7));
    try testing.expectEqual(4, first);
    try testing.expectEqual(8, try p.use(id, 2, 1, &orderValues(8)));

    // The bytes: the template once, then each use.
    var want = view.Batch.init(testing.allocator);
    defer want.deinit();
    const box = @backingInt(vocab.Element.box);
    const text = @backingInt(vocab.Element.text);
    try want.template(1, 3, &.{
        .{ .depth = 0, .element = @backingInt(vocab.Element.row), .fallback = box, .slots = &.{.{ .tag = @backingInt(vocab.Property.row_index), .hole = 1 }} },
        .{ .depth = 1, .element = @backingInt(vocab.Element.link_box), .fallback = box, .slots = &.{
            .{ .tag = @backingInt(vocab.Property.label), .value = "an order" },
            .{ .tag = @backingInt(vocab.Property.href), .hole = 2 },
        } },
        .{ .depth = 2, .element = text, .fallback = 0, .slots = &.{.{ .tag = 0, .hole = 3 }} },
        .{ .depth = 2, .element = text, .fallback = 0, .slots = &.{.{ .tag = 0, .value = "sent" }} },
    });
    for ([_]struct { u32, []const u8 }{ .{ 4, "\x07" }, .{ 8, "\x08" } }, 0..) |row, index| {
        try want.useTemplate(1, row[0], .{ .under = .{ .parent = 2, .index = index } }, &.{
            .{ .type = .count, .value = row[1] },
            .{ .type = .url, .value = "/orders" },
            .{ .type = .string, .value = "An order" },
        });
    }
    try testing.expectEqualSlices(u8, want.bytes(), p.known.pendingPatch());
    try testing.expectEqual([2]u32{ 1, 2 }, try p.patch());

    // The host has it for the uses that come later.
    _ = try p.use(id, 2, 2, &orderValues(9));
    try testing.expectEqual([2]u32{ 0, 1 }, try p.patch());
    // Its nodes are like any others.
    for (p.both()) |t| {
        try t.setText(first + 2, "Another");
        try t.insert(2, 2, 8);
        try t.set(8, &.{.{ .row_index = 30 }});
        try t.remove(first);
    }
    try testing.expectEqual([2]u32{ 0, 0 }, try p.patch());
}

test "a host that did not say what it reads is sent no template" {
    var t = view.Tree.init(testing.allocator, .{});
    defer t.deinit();
    const id = try t.template(&.{.{ .depth = 0, .element = .box }});
    _ = try t.use(id, .root, &.{});
    var want = view.Batch.init(testing.allocator);
    defer want.deinit();
    try want.create(1, @backingInt(vocab.Element.box), 0);
    try want.root(1);
    try testing.expectEqualSlices(u8, want.bytes(), t.pendingPatch());
}

test "a whole tree declares anew what it uses, and has uses of what is one still" {
    var p = try Pair.init(.{});
    defer p.deinit();
    try list(&p);
    const id = try p.keep(order);
    const other = try p.keep(&.{ .{ .depth = 0, .element = .row, .holes = &.{.{ .row_index, 1 }} }, .{ .depth = 1, .element = .text, .text = .{ .same = "one more" } } });
    for (0..8) |i| _ = try p.use(id, 2, i, &orderValues(@intCast(10 * i)));
    // The first batch is such a one, whatever is pending.
    try testing.expectEqual([2]u32{ 1, 8 }, try p.whole());
    _ = try p.use(id, 2, 8, &orderValues(90));
    try testing.expectEqual([2]u32{ 0, 1 }, try p.patch());
    // One that was declared in a patch that this replaces is declared by the next that uses it.
    const last = try p.use(other, 2, 9, &.{.{ .count = 100 }});
    for (p.both()) |t| try t.remove(last);
    try testing.expectEqual([2]u32{ 1, 9 }, try p.whole());
    _ = try p.use(other, 2, 9, &.{.{ .count = 100 }});
    _ = try p.use(id, 2, 10, &orderValues(110));
    try testing.expectEqual([2]u32{ 1, 2 }, try p.patch());

    // Other values in the holes, and another place, and it is a use still.
    const row = 4;
    for (p.both()) |t| {
        try t.set(row, &.{.{ .row_index = 5 }});
        try t.setText(row + 2, "");
        try t.set(row + 4, &.{.{ .row_index = 1 }});
        try t.insert(2, 0, row + 4);
    }
    try testing.expectEqual([2]u32{ 2, 11 }, try p.whole());
    // One change after another in other rows, after each of which one is a use no more.
    const changes = struct {
        pub fn text(t: *view.Tree, first: view.NodeId) !void {
            try t.setText(first + 3, "lost");
        }
        pub fn value(t: *view.Tree, first: view.NodeId) !void {
            try t.set(first + 1, &.{.{ .label = "another" }});
        }
        pub fn gone(t: *view.Tree, first: view.NodeId) !void {
            try t.clear(first + 1, &.{.label});
        }
        pub fn new(t: *view.Tree, first: view.NodeId) !void {
            try t.set(first + 3, &.{.{ .bold = true }});
        }
        pub fn child(t: *view.Tree, first: view.NodeId) !void {
            try t.append(first, try t.create(.box));
        }
        pub fn removed(t: *view.Tree, first: view.NodeId) !void {
            try t.remove(first + 3);
        }
        pub fn moved(t: *view.Tree, first: view.NodeId) !void {
            try t.insert(first + 1, 0, first + 3);
        }
        pub fn elsewhere(t: *view.Tree, first: view.NodeId) !void {
            try t.insert(first, 0, first + 3);
        }
        pub fn swapped(t: *view.Tree, first: view.NodeId) !void {
            // As many properties, and the same bytes in them.
            try t.clear(first + 1, &.{.label});
            try t.set(first + 1, &.{.{ .key = "an order" }});
        }
    };
    var uses: u32 = 11;
    inline for (@typeInfo(changes).@"struct".decl_names, 0..) |name, i| {
        for (p.both()) |t| try @field(changes, name)(t, row + 4 * i);
        _ = try p.patch();
        uses -= 1;
        try testing.expectEqual([2]u32{ 2, uses }, try p.whole());
    }
    try testing.expectEqual(2, uses);
}

test "a use in what another made is one by itself" {
    var p = try Pair.init(.{});
    defer p.deinit();
    try list(&p);
    const line = try p.keep(&.{ .{ .depth = 0, .element = .box }, .{ .depth = 1, .element = .text, .text = .{ .hole = 1 } } });
    const row = try p.keep(&.{ .{ .depth = 0, .element = .row, .holes = &.{.{ .row_index, 1 }} }, .{ .depth = 1, .element = .box } });
    const first = try p.use(row, 2, 0, &.{.{ .count = 1 }});
    _ = try p.use(row, 2, 1, &.{.{ .count = 2 }});
    for ([_][]const u8{ "one", "two" }, 0..) |s, i| _ = try p.use(line, first + 1, i, &.{.{ .string = s }});
    try testing.expectEqual([2]u32{ 2, 4 }, try p.patch());
    try testing.expectEqual([2]u32{ 2, 3 }, try p.whole());
}

test "nodes that change places are no use, though each place has one" {
    var p = try Pair.init(.{});
    defer p.deinit();
    const box: template.Node = .{ .depth = 1, .element = .box };
    const text: template.Node = .{ .depth = 2, .element = .text, .text = .{ .same = "the same" } };
    const id = try p.keep(&.{ .{ .depth = 0, .element = .box }, box, text, box, text });
    for (p.both()) |t| _ = try t.use(id, .root, &.{});
    try testing.expectEqual([2]u32{ 1, 1 }, try p.whole());
    for (p.both()) |t| {
        try t.insert(2, 0, 5);
        try t.insert(4, 0, 3);
    }
    _ = try p.patch();
    try testing.expectEqual([2]u32{ 0, 0 }, try p.whole());
}

test "a hole of every type, one in two places, and one of a text" {
    var p = try Pair.init(.{});
    defer p.deinit();
    for (p.both()) |t| try t.setRoot(try t.create(.box));
    const all = try p.keep(&.{
        .{
            .depth = 0,
            .element = .box,
            .props = &.{.{ .bold = true }},
            .holes = &.{
                // In any order, as the properties of a node are.
                .{ .background, 5 }, .{ .key, 1 }, .{ .clickable, 2 }, .{ .flow, 3 }, .{ .gap, 4 },
            },
        },
        .{ .depth = 1, .element = .image, .holes = &.{ .{ .src, 6 }, .{ .image_width, 7 }, .{ .image_height, 7 }, .{ .label, 1 } } },
        .{ .depth = 1, .element = .text, .text = .{ .hole = 1 } },
    });
    const values = [_]template.Value{
        .{ .string = "k" },
        .{ .bool = true },
        .{ .@"enum" = @backingInt(vocab.Flow.column) },
        .{ .length = .{ .unit = .px, .value = 0.5 } },
        .{ .color = .rgb(0x102030) },
        .{ .url = "/a.png" },
        .{ .count = 300 },
    };
    const first = try p.use(all, 1, 0, &values);
    try testing.expectEqual([2]u32{ 1, 1 }, try p.patch());
    try testing.expectEqual([2]u32{ 1, 1 }, try p.whole());
    // One hole has one value: with two it is no use.
    for (p.both()) |t| try t.set(first + 1, &.{.{ .image_height = 200 }});
    _ = try p.patch();
    try testing.expectEqual([2]u32{ 0, 0 }, try p.whole());
    for (p.both()) |t| {
        try t.set(first + 1, &.{.{ .image_width = 200 }});
        try t.setText(first + 2, "another");
    }
    _ = try p.patch();
    try testing.expectEqual([2]u32{ 0, 0 }, try p.whole());
}

test "a page may be one use" {
    var p = try Pair.init(.{});
    defer p.deinit();
    const id = try p.keep(&.{ .{ .depth = 0, .element = .box }, .{ .depth = 1, .element = .text, .text = .{ .hole = 1 } } });
    for (p.both()) |t| try testing.expectEqual(1, try t.use(id, .root, &.{.{ .string = "you" }}));
    try testing.expectEqual([2]u32{ 1, 1 }, try p.whole());
}

test "nodes that are no template make none" {
    var t = view.Tree.init(testing.allocator, .{});
    defer t.deinit();
    const box: template.Node = .{ .depth = 0, .element = .box };
    const text: template.Node = .{ .depth = 1, .element = .text };
    const hole: template.Node = .{ .depth = 1, .element = .text, .text = .{ .hole = 1 } };
    const Case = struct { anyerror, []const template.Node };
    for ([_]Case{
        .{ error.BadTemplate, &.{} },
        .{ error.BadTemplate, &.{text} },
        .{ error.BadTemplate, &.{ box, box } },
        .{ error.BadTemplate, &.{ box, .{ .depth = 2, .element = .text } } },
        .{ error.NotContainer, &.{ box, text, .{ .depth = 2, .element = .text } } },
        .{ error.NotText, &.{.{ .depth = 0, .element = .box, .text = .{ .same = "x" } }} },
        .{ error.NotText, &.{.{ .depth = 0, .element = .box, .text = .{ .hole = 1 } }} },
        // Holes are numbered from 1, each is in a place, and takes values of one type.
        .{ error.BadTemplate, &.{.{ .depth = 0, .element = .box, .holes = &.{.{ .key, 0 }} }} },
        .{ error.BadTemplate, &.{.{ .depth = 0, .element = .box, .holes = &.{.{ .key, 2 }} }} },
        .{ error.BadTemplate, &.{.{ .depth = 0, .element = .box, .holes = &.{ .{ .key, 1 }, .{ .clickable, 1 } } }} },
        .{ error.BadTemplate, &.{ .{ .depth = 0, .element = .box, .holes = &.{.{ .gap, 1 }} }, hole } },
        // What a node of the tree may not have.
        .{ error.PropertyTwice, &.{.{ .depth = 0, .element = .box, .props = &.{ .{ .bold = true }, .{ .bold = false } } }} },
        .{ error.PropertyTwice, &.{.{ .depth = 0, .element = .box, .props = &.{.{ .key = "k" }}, .holes = &.{.{ .key, 1 }} }} },
        .{ error.BadUrl, &.{.{ .depth = 0, .element = .link_box, .props = &.{.{ .href = .{ .text = "//x" } }} }} },
        .{ error.OutOfRange, &.{.{ .depth = 0, .element = .heading, .props = &.{.{ .heading_level = 7 }} }} },
        .{ error.InvalidUtf8, &.{.{ .depth = 0, .element = .text, .text = .{ .same = "\xff" } }} },
    }) |case| try testing.expectError(case[0], t.template(case[1]));
    try testing.expectEqual(1, @backingInt(try t.template(&.{ box, hole })));
}

test "a use that is refused leaves the tree and the patch as they were" {
    var p = try Pair.init(.{ .max_nodes = 12 });
    defer p.deinit();
    try list(&p);
    const id = try p.keep(order);
    const looks = try p.keep(&.{
        .{ .depth = 0, .element = .box, .holes = &.{.{ .flow, 1 }} },
        .{ .depth = 1, .element = .heading, .holes = &.{.{ .heading_level, 2 }} },
    });
    _ = try p.use(id, 2, 0, &orderValues(1));
    const Case = struct { anyerror, template.Id, view.NodeId, usize, []const template.Value };
    for ([_]Case{
        .{ error.HoleCount, id, 2, 0, orderValues(2)[0..2] },
        .{ error.HoleCount, id, 2, 0, &(orderValues(2) ++ [_]template.Value{.{ .count = 1 }}) },
        .{ error.HoleMistyped, id, 2, 0, &.{ .{ .count = 2 }, .{ .string = "/orders" }, .{ .string = "An order" } } },
        .{ error.BadUrl, id, 2, 0, &.{ .{ .count = 2 }, .{ .url = "an order" }, .{ .string = "An order" } } },
        .{ error.InvalidUtf8, id, 2, 0, &.{ .{ .count = 2 }, .{ .url = "/orders" }, .{ .string = "\xff" } } },
        .{ error.BadValue, looks, 1, 0, &.{ .{ .@"enum" = 99 }, .{ .count = 1 } } },
        .{ error.OutOfRange, looks, 1, 0, &.{ .{ .@"enum" = 0 }, .{ .count = 7 } } },
        .{ error.NoSuchNode, id, 99, 0, &orderValues(2) },
        .{ error.IndexOutOfRange, id, 2, 3, &orderValues(2) },
        .{ error.NotContainer, id, 6, 0, &orderValues(2) },
        // Its own node: there is none when it is put there.
        .{ error.Cycle, id, 8, 0, &orderValues(2) },
    }) |case| {
        const at: template.Attach = .{ .under = .{ .parent = case[2], .index = case[3] } };
        for (p.both()) |t| {
            const before = .{ t.pendingPatch().len, t.patch.ops, t.patch.more, t.count() };
            try testing.expectError(case[0], t.use(case[1], at, case[4]));
            try testing.expectEqual(before, .{ t.pendingPatch().len, t.patch.ops, t.patch.more, t.count() });
        }
    }
    try testing.expectError(error.HoleCount, p.known.use(id, .root, &.{}));
    // The next has the ids that those would have had.
    try testing.expectEqual(8, try p.use(id, 2, 0, &orderValues(0)));
    // Two nodes of the four, and no more fit: neither stays, under a node or as the root.
    for (p.both()) |t| {
        for ([_]template.Attach{ .{ .under = .{ .parent = 2, .index = 0 } }, .root }) |at| {
            try testing.expectError(error.TooManyNodes, t.use(id, at, &orderValues(3)));
        }
        try testing.expectEqual(11, t.count());
        try testing.expectEqual(1, t.root);
    }
    try testing.expectEqual([2]u32{ 1, 2 }, try p.patch());
}

test "each bound on templates is one that a reader has" {
    const box: template.Node = .{ .depth = 0, .element = .box };
    const text: template.Node = .{ .depth = 1, .element = .text, .text = .{ .same = "seven b" } };
    const one: template.Node = .{ .depth = 1, .element = .text, .text = .{ .hole = 1 } };
    const two: template.Node = .{ .depth = 1, .element = .text, .text = .{ .hole = 2 } };
    var t = view.Tree.init(testing.allocator, .{
        .max_templates = 3,
        .max_template_nodes = 3,
        .max_template_holes = 1,
        // The id, the number of holes, a node of 4 bytes and one of 14.
        .max_template_bytes = 20,
    });
    defer t.deinit();
    _ = try t.template(&.{ box, one, one });
    try testing.expectError(error.TooManyTemplateNodes, t.template(&.{ box, one, one, one }));
    try testing.expectError(error.TooManyHoles, t.template(&.{ box, one, two }));
    _ = try t.template(&.{ box, text });
    try testing.expectError(error.TemplateTooLarge, t.template(&.{ box, .{ .depth = 1, .element = .text, .text = .{ .same = "8 bytes." } } }));
    _ = try t.template(&.{box});
    try testing.expectError(error.TooManyTemplates, t.template(&.{box}));

    // A value too long for a hole is none for a property or a text: the nodes go one by one.
    var p = try Pair.init(.{ .max_hole_bytes = 4 });
    defer p.deinit();
    for (p.both()) |tree| try tree.setRoot(try tree.create(.box));
    const id = try p.keep(&.{ box, one });
    _ = try p.use(id, 1, 0, &.{.{ .string = "four" }});
    _ = try p.use(id, 1, 1, &.{.{ .string = "5 of." }});
    try testing.expectEqual([2]u32{ 1, 1 }, try p.patch());
    try testing.expectEqual([2]u32{ 1, 1 }, try p.whole());
}

/// Lists 100 orders, and one more at each click.
const Orders = struct {
    var id: template.Id = undefined;
    var rows: u32 = 0;

    pub fn start(page: *guest.Page) !void {
        rows = 0;
        const t = &page.tree;
        const root = try t.create(.box);
        try t.setRoot(root);
        try t.set(root, &.{.{ .clickable = true }});
        const all = try t.create(.list);
        try t.set(all, &.{ .{ .total_rows = 1000 }, .{ .row_height = 20 } });
        try t.append(root, all);
        try t.append(all, try t.create(.list_rest));
        id = try t.template(order);
        for (0..100) |_| try more(page);
    }

    pub fn click(page: *guest.Page, _: view.NodeId) !void {
        try more(page);
    }

    fn more(page: *guest.Page) !void {
        _ = try page.tree.use(id, .{ .under = .{ .parent = 2, .index = rows } }, &orderValues(rows));
        rows += 1;
    }
};

/// The batch of a call's output, and whether it is a whole tree.
fn batchOf(output: []const u8) !struct { u32, []const u8 } {
    var r = wire.Reader.init(output);
    const record = try r.record();
    try testing.expect(r.atEnd());
    return .{ record.tag, record.payload };
}

test "a guest's host is sent what the start record says it reads" {
    const gpa = testing.allocator;
    const tags = guest.output_tags;
    var arena = std.heap.ArenaAllocator.init(gpa);
    defer arena.deinit();
    for ([_]?u32{ null, 0, template.level - 1, template.level, template.level + 1 }) |level| {
        var payload = wire.Writer.init(arena.allocator());
        try payload.integer(1);
        if (level) |n| {
            const o = try payload.open(guest.start_fields.level);
            try payload.integer(n);
            try payload.close(o);
        }
        try payload.record(guest.start_fields.route, "/");
        var start = wire.Writer.init(arena.allocator());
        try start.record(guest.input_tags.start, payload.bytes.items);

        var d = guest.Driver(Orders).init(gpa);
        defer d.deinit();
        const reads = (level orelse 0) >= template.level;
        const click = "\x04\x03\x01\x01\x01";
        const resync = "\x08\x00";
        for ([_]struct { []const u8, u32, [2]u32 }{
            .{ start.bytes.items, tags.snapshot, .{ 1, 100 } },
            .{ click, tags.patch, .{ 0, 1 } },
            .{ resync, tags.snapshot, .{ 1, 101 } },
            .{ click, tags.patch, .{ 0, 1 } },
        }, 0..) |step, i| {
            try testing.expectEqual(guest.CallResult.ok, if (i == 0) d.start(step[0]) else d.input(step[0]));
            const kind, const batch = try batchOf(d.output());
            try testing.expectEqual(step[1], kind);
            try testing.expectEqual(if (reads) step[2] else [2]u32{ 0, 0 }, try counts(batch));
        }
    }
}

test "what uses stand for counts for what a batch may be" {
    // A box that gets three lines more at each click.
    const Lines = struct {
        var id: template.Id = undefined;

        pub fn start(page: *guest.Page) !void {
            const t = &page.tree;
            try t.setRoot(try t.create(.box));
            try t.set(1, &.{.{ .clickable = true }});
            id = try t.template(&.{ .{ .depth = 0, .element = .box }, .{ .depth = 1, .element = .text, .text = .{ .hole = 1 } } });
        }

        pub fn click(page: *guest.Page, _: view.NodeId) !void {
            for (0..3) |i| _ = try page.tree.use(id, .{ .under = .{ .parent = 1, .index = i } }, &.{.{ .string = "a line" }});
        }
    };
    var d = guest.Driver(Lines).init(testing.allocator);
    defer d.deinit();
    try testing.expectEqual(guest.CallResult.ok, d.start("\x02\x07\x01\x01\x01\x07\x05\x01/"));
    // Each use is five operations, and the first patch has the template too.
    for ([_]u32{ 16, 15 }) |most| {
        d.page.tree.limits.max_ops = most;
        try testing.expectEqual(guest.CallResult.ok, d.input("\x04\x03\x01\x01\x01"));
        try testing.expectEqual(guest.output_tags.patch, (try batchOf(d.output()))[0]);
    }
    // One fewer, and the whole tree would go in its place, which is more.
    d.page.tree.limits.max_ops = 14;
    try testing.expectEqual(guest.CallResult.gave_up, d.input("\x04\x03\x01\x01\x01"));

    // The same of its bytes: as many as the patch has that says the lines one by one, however many
    // calls there were.
    var plain = guest.Driver(Lines).init(testing.allocator);
    defer plain.deinit();
    var known = guest.Driver(Lines).init(testing.allocator);
    defer known.deinit();
    try testing.expectEqual(guest.CallResult.ok, plain.start("\x02\x07\x01\x01\x01\x06\x05\x01/"));
    try testing.expectEqual(guest.CallResult.ok, known.start("\x02\x07\x01\x01\x01\x07\x05\x01/"));
    try testing.expectEqual(guest.CallResult.ok, known.input("\x04\x03\x01\x01\x01"));
    for (0..2) |_| try testing.expectEqual(guest.CallResult.ok, plain.input("\x04\x03\x01\x01\x01"));
    const most = (try batchOf(plain.output()))[1].len;
    known.page.tree.limits.max_batch_bytes = most;
    for (0..2) |_| {
        try testing.expectEqual(guest.CallResult.ok, known.input("\x04\x03\x01\x01\x01"));
        const kind, const batch = try batchOf(known.output());
        try testing.expectEqual(guest.output_tags.patch, kind);
        try testing.expect(batch.len < most);
    }
    known.page.tree.limits.max_batch_bytes = most - 1;
    try testing.expectEqual(guest.CallResult.gave_up, known.input("\x04\x03\x01\x01\x01"));
}
