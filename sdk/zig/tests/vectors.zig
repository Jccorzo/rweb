//! The SDK against the shared conformance vectors (`crates/rweb-view/vectors`, read from the
//! files themselves; the test runs in that directory): every operation's text written as its
//! bytes, every canonical step's tree encoded as exactly the step's bytes, the tree after
//! every step of the patches vector dumped as the vector's dump, the events read, and each
//! guest record (requests, the whole output, log lines, the self-description) written and each
//! input and response read.

const std = @import("std");
const testing = std.testing;
const rweb = @import("rweb");
const template = rweb.template;
const vocab = rweb.vocab;
const view = rweb.view;
const wire = rweb.wire;
const guest = rweb.guest;
const Value = std.json.Value;

fn load(arena: std.mem.Allocator, name: []const u8) !Value {
    const bytes = try std.Io.Dir.cwd().readFileAlloc(testing.io, name, arena, .limited(4 << 20));
    return std.json.parseFromSliceLeaky(Value, arena, bytes, .{});
}

fn hex(arena: std.mem.Allocator, s: []const u8) ![]u8 {
    const out = try arena.alloc(u8, s.len / 2);
    return std.fmt.hexToBytes(out, s);
}

fn str(v: Value, key: []const u8) []const u8 {
    return v.object.get(key).?.string;
}

fn num(v: Value, key: []const u8) u32 {
    return @intCast(v.object.get(key).?.integer);
}

// ---- the text form of operations (docs/VIEW.md, section 10) --------------------------------

/// Splits a line at spaces outside quotes.
const Tokens = struct {
    line: []const u8,
    pos: usize = 0,

    fn next(t: *Tokens) ?[]const u8 {
        while (t.pos < t.line.len and t.line[t.pos] == ' ') t.pos += 1;
        if (t.pos == t.line.len) return null;
        const start = t.pos;
        var quoted = false;
        while (t.pos < t.line.len) : (t.pos += 1) {
            const c = t.line[t.pos];
            if (quoted and c == '\\') {
                t.pos += 1;
            } else if (c == '"') {
                quoted = !quoted;
            } else if (c == ' ' and !quoted) break;
        }
        return t.line[start..t.pos];
    }
};

/// A quoted string, its escapes undone.
fn unquote(arena: std.mem.Allocator, s: []const u8) ![]const u8 {
    if (s.len < 2 or s[0] != '"' or s[s.len - 1] != '"') return error.NotAString;
    var out: std.ArrayList(u8) = .empty;
    var i: usize = 1;
    while (i < s.len - 1) : (i += 1) {
        if (s[i] != '\\') {
            try out.append(arena, s[i]);
            continue;
        }
        i += 1;
        switch (s[i]) {
            'n' => try out.append(arena, '\n'),
            'r' => try out.append(arena, '\r'),
            't' => try out.append(arena, '\t'),
            'u' => {
                const end = std.mem.indexOfScalarPos(u8, s, i, '}').?;
                const cp = try std.fmt.parseInt(u21, s[i + 2 .. end], 16);
                var buf: [4]u8 = undefined;
                try out.appendSlice(arena, buf[0..try std.unicode.utf8Encode(cp, &buf)]);
                i = end;
            },
            else => try out.append(arena, s[i]),
        }
    }
    return out.items;
}

/// `x"0aff"` as its bytes.
fn rawBytes(arena: std.mem.Allocator, s: []const u8) !?[]u8 {
    if (!std.mem.startsWith(u8, s, "x\"")) return null;
    return try hex(arena, s[2 .. s.len - 1]);
}

/// An element by name, or `?tag`.
fn elementTag(s: []const u8) !u32 {
    if (s[0] == '?') return std.fmt.parseInt(u32, s[1..], 10);
    return @backingInt(std.meta.stringToEnum(vocab.Element, s) orelse return error.UnknownElement);
}

/// A property by name, or `?tag`.
fn propertyTag(s: []const u8) !u32 {
    if (s[0] == '?') return std.fmt.parseInt(u32, s[1..], 10);
    return @backingInt(std.meta.stringToEnum(vocab.Property, s) orelse return error.UnknownProperty);
}

/// The typed value of property `name` written as `text`.
fn typedProp(arena: std.mem.Allocator, name: []const u8, text: []const u8) !vocab.Prop {
    const info = @typeInfo(vocab.Prop).@"union";
    inline for (info.field_names, info.field_types) |field_name, T| {
        if (std.mem.eql(u8, field_name, name)) {
            const v: T = switch (T) {
                []const u8 => try unquote(arena, text),
                bool => std.mem.eql(u8, text, "true"),
                vocab.Url => .{ .text = try unquote(arena, text) },
                u32 => try std.fmt.parseInt(u32, text, 10),
                vocab.Length => blk: {
                    const unit_at = std.mem.indexOfAny(u8, text, "abcdefghijklmnopqrstuvwxyz").?;
                    break :blk .{
                        .unit = std.meta.stringToEnum(vocab.Unit, text[unit_at..]).?,
                        .value = try std.fmt.parseFloat(f32, text[0..unit_at]),
                    };
                },
                vocab.Color => blk: {
                    var b: [4]u8 = undefined;
                    _ = try std.fmt.hexToBytes(&b, text[1..]);
                    break :blk .{ .r = b[0], .g = b[1], .b = b[2], .a = b[3] };
                },
                vocab.Raw => .{ .bytes = (try rawBytes(arena, text)).? },
                else => std.meta.stringToEnum(T, text) orelse return error.UnknownValue,
            };
            return @unionInit(vocab.Prop, field_name, v);
        }
    }
    return error.UnknownProperty;
}

/// `name=value` as an encoded property.
fn encodedProp(arena: std.mem.Allocator, token: []const u8) !view.Encoded {
    const eq = std.mem.indexOfScalar(u8, token, '=').?;
    const name = token[0..eq];
    const text = token[eq + 1 ..];
    const tag = try propertyTag(name);
    if (try rawBytes(arena, text)) |raw| return .{ .tag = tag, .value = raw };
    const buf = try arena.create([5]u8);
    const value = try view.encodeValue(try typedProp(arena, name, text), buf, .{});
    return .{ .tag = tag, .value = value };
}

/// `$3` as the number of a hole; null for anything else.
fn holeNumber(s: []const u8) !?u32 {
    return if (s[0] == '$') try std.fmt.parseInt(u32, s[1..], 10) else null;
}

/// The nodes of a template, after its id and how many holes it has: each starts with its depth,
/// then a colon.
fn wireNodes(arena: std.mem.Allocator, t: *Tokens) ![]const template.WireNode {
    var nodes: std.ArrayList(template.WireNode) = .empty;
    var token = t.next();
    while (token) |head| {
        const colon = std.mem.indexOfScalar(u8, head, ':').?;
        var node: template.WireNode = .{
            .depth = try std.fmt.parseInt(u32, head[0..colon], 10),
            .element = try elementTag(head[colon + 1 ..]),
            .fallback = 0,
            .slots = &.{},
        };
        var slots: std.ArrayList(template.Slot) = .empty;
        token = t.next();
        while (token) |s| : (token = t.next()) {
            if (std.ascii.isDigit(s[0])) break;
            if (std.mem.startsWith(u8, s, "fallback=")) {
                node.fallback = try elementTag(s["fallback=".len..]);
            } else if (try holeNumber(s)) |hole| {
                try slots.append(arena, .{ .tag = 0, .hole = hole });
            } else if (s[0] == '"') {
                try slots.append(arena, .{ .tag = 0, .value = try unquote(arena, s) });
            } else {
                const eq = std.mem.indexOfScalar(u8, s, '=').?;
                if (try holeNumber(s[eq + 1 ..])) |hole| {
                    try slots.append(arena, .{ .tag = try propertyTag(s[0..eq]), .hole = hole });
                } else {
                    const p = try encodedProp(arena, s);
                    try slots.append(arena, .{ .tag = p.tag, .value = p.value });
                }
            }
        }
        node.slots = slots.items;
        try nodes.append(arena, node);
    }
    return nodes.items;
}

/// The nodes of a template as a page gives them, of elements and properties it knows.
fn pageNodes(arena: std.mem.Allocator, t: *Tokens) ![]const template.Node {
    var nodes: std.ArrayList(template.Node) = .empty;
    var token = t.next();
    while (token) |head| {
        const colon = std.mem.indexOfScalar(u8, head, ':').?;
        var node: template.Node = .{
            .depth = try std.fmt.parseInt(u32, head[0..colon], 10),
            .element = std.meta.stringToEnum(vocab.Element, head[colon + 1 ..]).?,
        };
        var props: std.ArrayList(vocab.Prop) = .empty;
        var holes: std.ArrayList(template.Hole) = .empty;
        token = t.next();
        while (token) |s| : (token = t.next()) {
            if (std.ascii.isDigit(s[0])) break;
            // Which one it is, the element says.
            if (std.mem.startsWith(u8, s, "fallback=")) continue;
            if (try holeNumber(s)) |hole| {
                node.text = .{ .hole = hole };
            } else if (s[0] == '"') {
                node.text = .{ .same = try unquote(arena, s) };
            } else {
                const eq = std.mem.indexOfScalar(u8, s, '=').?;
                if (try holeNumber(s[eq + 1 ..])) |hole| {
                    try holes.append(arena, .{ std.meta.stringToEnum(vocab.Property, s[0..eq]).?, hole });
                } else try props.append(arena, try typedProp(arena, s[0..eq], s[eq + 1 ..]));
            }
        }
        node.props = props.items;
        node.holes = holes.items;
        try nodes.append(arena, node);
    }
    return nodes.items;
}

/// A value that fills a hole.
fn holeValue(arena: std.mem.Allocator, s: []const u8) !template.Value {
    if (s[0] == '"') return .{ .string = try unquote(arena, s) };
    if (s[0] == '#') return .{ .color = (try typedProp(arena, "background", s)).background };
    if (std.mem.eql(u8, s, "true") or std.mem.eql(u8, s, "false")) return .{ .bool = s[0] == 't' };
    if (std.mem.startsWith(u8, s, "url:")) return .{ .url = try unquote(arena, s["url:".len..]) };
    if (std.mem.startsWith(u8, s, "enum:")) return .{ .@"enum" = try std.fmt.parseInt(u32, s["enum:".len..], 10) };
    if (std.mem.endsWith(u8, s, "px")) return .{ .length = (try typedProp(arena, "gap", s)).gap };
    return .{ .count = try std.fmt.parseInt(u32, s, 10) };
}

/// That value as the bytes have it, also of a unit there is not (`length:x"..."`).
fn filling(arena: std.mem.Allocator, s: []const u8) !template.Filling {
    if (std.mem.startsWith(u8, s, "length:")) return .{ .type = .length, .value = (try rawBytes(arena, s["length:".len..])).? };
    const buf = try arena.create([5]u8);
    const value = try holeValue(arena, s);
    return .{ .type = value, .value = switch (value) {
        .string, .url => |v| v,
        .@"enum", .count => |n| wire.encodeInteger(buf, n),
        .bool => |v| try view.encodeValue(.{ .bold = v }, buf, .{}),
        .length => |v| try view.encodeValue(.{ .gap = v }, buf, .{}),
        .color => |v| try view.encodeValue(.{ .background = v }, buf, .{}),
    } };
}

/// Where a use goes: `root`, or a node and an index.
fn attachment(t: *Tokens) !template.Attach {
    const at = t.next().?;
    if (std.mem.eql(u8, at, "root")) return .root;
    return .{ .under = .{ .parent = try std.fmt.parseInt(u32, at, 10), .index = try int(t) } };
}

fn int(t: *Tokens) !u32 {
    return std.fmt.parseInt(u32, t.next().?, 10);
}

/// The bytes of the operation written as `line`, by the SDK's writer.
fn encodeOp(arena: std.mem.Allocator, line: []const u8) ![]const u8 {
    var b = view.Batch.init(arena);
    var t: Tokens = .{ .line = line };
    const op = t.next().?;
    if (std.mem.eql(u8, op, "create")) {
        const id = try int(&t);
        const element = try elementTag(t.next().?);
        var fallback: u32 = 0;
        if (t.next()) |f| fallback = try elementTag(f["fallback=".len..]);
        try b.create(id, element, fallback);
    } else if (std.mem.eql(u8, op, "set")) {
        const id = try int(&t);
        var props: std.ArrayList(view.Encoded) = .empty;
        while (t.next()) |p| try props.append(arena, try encodedProp(arena, p));
        try b.set(id, props.items);
    } else if (std.mem.eql(u8, op, "clear")) {
        const id = try int(&t);
        var tags: std.ArrayList(u32) = .empty;
        while (t.next()) |p| try tags.append(arena, try propertyTag(p));
        try b.clearProps(id, tags.items);
    } else if (std.mem.eql(u8, op, "text")) {
        const id = try int(&t);
        try b.text(id, try unquote(arena, t.next().?));
    } else if (std.mem.eql(u8, op, "insert")) {
        const parent = try int(&t);
        const index = try int(&t);
        try b.insert(parent, index, try int(&t));
    } else if (std.mem.eql(u8, op, "remove")) {
        try b.remove(try int(&t));
    } else if (std.mem.eql(u8, op, "root")) {
        try b.root(try int(&t));
    } else if (std.mem.eql(u8, op, "template")) {
        const id = try int(&t);
        const holes = try int(&t);
        try b.template(id, holes, try wireNodes(arena, &t));
    } else if (std.mem.eql(u8, op, "use_template")) {
        const id = try int(&t);
        const first = try int(&t);
        const attach = try attachment(&t);
        var values: std.ArrayList(template.Filling) = .empty;
        while (t.next()) |s| try values.append(arena, try filling(arena, s));
        try b.useTemplate(id, first, attach, values.items);
    } else if (op[0] == '?') {
        try b.record(try std.fmt.parseInt(u32, op[1..], 10), (try rawBytes(arena, t.next().?)).?);
    } else return error.UnknownOperation;
    return b.bytes();
}

/// Applies the operation `line` to `tree` through the page's API.
fn applyOp(arena: std.mem.Allocator, tree: *view.Tree, line: []const u8) !void {
    var t: Tokens = .{ .line = line };
    const op = t.next().?;
    if (std.mem.eql(u8, op, "create")) {
        const id = try int(&t);
        try tree.createWithId(id, std.meta.stringToEnum(vocab.Element, t.next().?).?);
    } else if (std.mem.eql(u8, op, "set")) {
        const id = try int(&t);
        var props: std.ArrayList(vocab.Prop) = .empty;
        while (t.next()) |p| {
            const eq = std.mem.indexOfScalar(u8, p, '=').?;
            try props.append(arena, try typedProp(arena, p[0..eq], p[eq + 1 ..]));
        }
        try tree.set(id, props.items);
    } else if (std.mem.eql(u8, op, "clear")) {
        const id = try int(&t);
        var props: std.ArrayList(vocab.Property) = .empty;
        while (t.next()) |p| try props.append(arena, std.meta.stringToEnum(vocab.Property, p).?);
        try tree.clear(id, props.items);
    } else if (std.mem.eql(u8, op, "text")) {
        const id = try int(&t);
        try tree.setText(id, try unquote(arena, t.next().?));
    } else if (std.mem.eql(u8, op, "insert")) {
        const parent = try int(&t);
        const index = try int(&t);
        try tree.insert(parent, index, try int(&t));
    } else if (std.mem.eql(u8, op, "remove")) {
        try tree.remove(try int(&t));
    } else if (std.mem.eql(u8, op, "root")) {
        try tree.setRoot(try int(&t));
    } else if (std.mem.eql(u8, op, "template")) {
        const id = try int(&t);
        _ = try int(&t);
        try testing.expectEqual(id, @backingInt(try tree.template(try pageNodes(arena, &t))));
    } else if (std.mem.eql(u8, op, "use_template")) {
        const id = try int(&t);
        const first = try int(&t);
        const attach = try attachment(&t);
        var values: std.ArrayList(template.Value) = .empty;
        while (t.next()) |s| try values.append(arena, try holeValue(arena, s));
        // Whoever wrote the batch may have passed over ids, or have made nodes with later ones.
        const next = tree.next_id;
        tree.next_id = first;
        try testing.expectEqual(first, try tree.use(@fromBackingInt(id), attach, values.items));
        tree.next_id = @max(tree.next_id, next);
    } else return error.UnknownOperation;
}

// ---- the dump of a tree (docs/VIEW.md, section 10) -----------------------------------------

fn writeQuoted(w: *std.Io.Writer, s: []const u8) !void {
    try w.writeByte('"');
    const view_ = try std.unicode.Utf8View.init(s);
    var it = view_.iterator();
    while (it.nextCodepointSlice()) |cs| {
        const cp = try std.unicode.utf8Decode(cs);
        switch (cp) {
            '"' => try w.writeAll("\\\""),
            '\\' => try w.writeAll("\\\\"),
            '\n' => try w.writeAll("\\n"),
            '\r' => try w.writeAll("\\r"),
            '\t' => try w.writeAll("\\t"),
            0...8, 11, 12, 14...31, 127 => try w.print("\\u{{{x}}}", .{cp}),
            else => try w.writeAll(cs),
        }
    }
    try w.writeByte('"');
}

fn writeValue(w: *std.Io.Writer, tag: u32, value: []const u8) !void {
    const info = @typeInfo(vocab.Prop).@"union";
    inline for (info.field_names, info.field_types) |field_name, T| {
        if (@backingInt(@field(vocab.Property, field_name)) == tag) {
            try w.print("{s}=", .{field_name});
            switch (T) {
                []const u8, vocab.Url => try writeQuoted(w, value),
                bool => try w.writeAll(if (value[0] == 1) "true" else "false"),
                u32 => {
                    var r = wire.Reader.init(value);
                    try w.print("{d}", .{try r.integer()});
                },
                vocab.Length => {
                    const n: f32 = @bitCast(std.mem.readInt(u32, value[1..5], .little));
                    const unit = std.enums.fromInt(vocab.Unit, value[0]).?;
                    try w.print("{d}{s}", .{ n, @tagName(unit) });
                },
                vocab.Color => try w.print("#{x}", .{value}),
                vocab.Raw => try w.print("x\"{x}\"", .{value}),
                else => {
                    var r = wire.Reader.init(value);
                    try w.writeAll(@tagName(std.enums.fromInt(T, try r.integer()).?));
                },
            }
            return;
        }
    }
    return error.UnknownProperty;
}

/// The dump's lines of `tree`, in document order.
fn dump(arena: std.mem.Allocator, tree: *const view.Tree) ![]const []const u8 {
    var lines: std.ArrayList([]const u8) = .empty;
    if (tree.root == 0) return lines.items;
    const Item = struct { id: view.NodeId, depth: usize };
    var stack: std.ArrayList(Item) = .empty;
    try stack.append(arena, .{ .id = tree.root, .depth = 0 });
    while (stack.pop()) |item| {
        const n = tree.get(item.id).?;
        var out: std.Io.Writer.Allocating = .init(arena);
        const w = &out.writer;
        try w.splatByteAll(' ', 2 * item.depth);
        const element = std.enums.fromInt(vocab.Element, n.element).?;
        try w.print("{d} {s}", .{ item.id, @tagName(element) });
        if (element.fallback()) |f| try w.print(" fallback={s}", .{@tagName(f)});
        for (n.props) |p| {
            try w.writeByte(' ');
            try writeValue(w, p.tag, p.value);
        }
        if (element.content() == .text) {
            try w.writeByte(' ');
            try writeQuoted(w, n.text);
        }
        try lines.append(arena, out.written());
        const children = tree.children(item.id);
        var i = children.len;
        while (i > 0) {
            i -= 1;
            try stack.append(arena, .{ .id = children[i], .depth = item.depth + 1 });
        }
    }
    return lines.items;
}

/// The bytes of a step's records.
fn stepBytes(arena: std.mem.Allocator, step: Value) ![]const u8 {
    var out: std.ArrayList(u8) = .empty;
    for (step.object.get("records").?.array.items) |pair| try out.appendSlice(arena, try hex(arena, pair.array.items[1].string));
    return out.items;
}

// ---- the view vectors -----------------------------------------------------------------------

const view_vectors = [_][]const u8{ "01-every-value.json", "02-patches.json", "03-unknowns.json", "04-refused.json", "07-controls.json", "10-text-and-links.json", "11-scroll-and-lists.json", "13-behaviours.json", "14-overlays.json", "16-article.json", "17-templates.json", "18-rows.json" };

test "every operation's text is written as its bytes" {
    var arena_state = std.heap.ArenaAllocator.init(testing.allocator);
    defer arena_state.deinit();
    const arena = arena_state.allocator();
    var checked: usize = 0;
    for (view_vectors) |file| {
        const v = try load(arena, file);
        for (v.object.get("steps").?.array.items) |step| {
            const records = step.object.get("records") orelse continue;
            for (records.array.items) |pair| {
                const text = pair.array.items[0].string;
                const want = try hex(arena, pair.array.items[1].string);
                const got = encodeOp(arena, text) catch |e| {
                    std.debug.print("{s}: `{s}`: {s}\n", .{ file, text, @errorName(e) });
                    return e;
                };
                testing.expectEqualSlices(u8, want, got) catch |e| {
                    std.debug.print("{s}: `{s}`\n", .{ file, text });
                    return e;
                };
                checked += 1;
            }
        }
    }
    try testing.expect(checked > 50);
}

test "a canonical step's tree encodes as exactly its bytes, and each patch leaves the vector's tree" {
    var arena_state = std.heap.ArenaAllocator.init(testing.allocator);
    defer arena_state.deinit();
    const arena = arena_state.allocator();
    var canonical: usize = 0;
    var dumps: usize = 0;
    for (view_vectors) |file| {
        const v = try load(arena, file);
        var tree = view.Tree.init(arena, .{});
        var follows = true;
        for (v.object.get("steps").?.array.items) |step| {
            // Only steps the page's API can make: known elements and properties, accepted.
            if (step.object.get("error") != null) continue;
            const records = step.object.get("records") orelse continue;
            var known = true;
            for (records.array.items) |pair| {
                const text = pair.array.items[0].string;
                if (std.mem.indexOfScalar(u8, text, '?') != null or std.mem.indexOf(u8, text, "x\"") != null) known = false;
            }
            const is_snapshot = std.mem.eql(u8, str(step, "kind"), "snapshot");
            // What comes after one it cannot make builds on that, until a snapshot begins again.
            follows = known and (follows or is_snapshot);
            if (!follows) continue;
            if (is_snapshot) {
                tree.deinit();
                tree = view.Tree.init(arena, .{});
            }
            for (records.array.items) |pair| {
                applyOp(arena, &tree, pair.array.items[0].string) catch |e| {
                    std.debug.print("{s}: {s}: `{s}`\n", .{ file, str(step, "name"), pair.array.items[0].string });
                    return e;
                };
            }
            try tree.check();
            if (step.object.get("canonical")) |c| if (c.bool) {
                const got = try tree.snapshotBytes(arena);
                try testing.expectEqualSlices(u8, try stepBytes(arena, step), got);
                canonical += 1;
            };
            const lines = try dump(arena, &tree);
            const want_lines = step.object.get("dump").?.array.items;
            testing.expectEqual(want_lines.len, lines.len) catch |e| {
                std.debug.print("{s}: {s}\n", .{ file, str(step, "name") });
                return e;
            };
            for (want_lines, lines) |a, b| try testing.expectEqualStrings(a.string, b);
            dumps += 1;
        }
    }
    try testing.expect(canonical >= 4);
    try testing.expect(dumps >= 12);
}

test "a page's templates and uses go to a host that reads them as the vector's bytes" {
    var arena_state = std.heap.ArenaAllocator.init(testing.allocator);
    defer arena_state.deinit();
    const arena = arena_state.allocator();
    const steps = (try load(arena, "17-templates.json")).object.get("steps").?.array.items;
    var tree = view.Tree.init(arena, .{});
    tree.level = template.level;
    // The first page, and then patches of it.
    for ([_]usize{ 0, 3, 4, 5 }) |at| {
        for (steps[at].object.get("records").?.array.items) |pair| try applyOp(arena, &tree, pair.array.items[0].string);
        try testing.expectEqualSlices(u8, try stepBytes(arena, steps[at]), tree.pendingPatch());
        tree.takePatch();
        if (at > 0) continue;
        // The page without templates, and again with them, as whole trees.
        try testing.expectEqualSlices(u8, try stepBytes(arena, steps[1]), try tree.snapshotBytes(arena));
        var whole = view.Batch.init(arena);
        try tree.takeSnapshot(&whole);
        try testing.expectEqualSlices(u8, try stepBytes(arena, steps[2]), whole.bytes());
    }
}

test "the page's tree refuses each arrangement of controls, text and links the vector's reader refuses" {
    var arena_state = std.heap.ArenaAllocator.init(testing.allocator);
    defer arena_state.deinit();
    const arena = arena_state.allocator();
    const codes = [_]struct { []const u8, view.TreeCheck }{
        .{ "misplaced", error.Misplaced },
        .{ "duplicate_name", error.DuplicateName },
        .{ "missing_property", error.MissingProperty },
        .{ "bad_toggle", error.BadToggle },
        .{ "bad_overlay", error.BadOverlay },
        .{ "too_many_open", error.TooManyOpen },
        .{ "row_outside", error.RowOutside },
        .{ "row_order", error.RowOrder },
        .{ "missing_rest", error.MissingRest },
        .{ "list_too_high", error.ListTooHigh },
        .{ "list_too_deep", error.ListTooDeep },
        .{ "blocks_too_deep", error.BlocksTooDeep },
        .{ "too_many_table_rows", error.TooManyTableRows },
        .{ "too_many_columns", error.TooManyColumns },
    };
    for ([_][]const u8{ "07-controls.json", "10-text-and-links.json", "11-scroll-and-lists.json", "13-behaviours.json", "14-overlays.json", "16-article.json" }) |file| {
        const steps = (try load(arena, file)).object.get("steps").?.array.items;
        var refused: usize = 0;
        for (steps, 0..) |step, at| {
            const e = step.object.get("error") orelse continue;
            // Bytes no operation of the page's can make are a reader's test.
            if (step.object.get("records") == null) continue;
            const code = str(e, "code");
            var tree = view.Tree.init(arena, .{});
            // The tree the accepted steps before it left; a snapshot starts from none.
            const from = if (std.mem.eql(u8, str(step, "kind"), "snapshot")) at else 0;
            for (steps[from..at]) |before| {
                if (before.object.get("error") != null) continue;
                for (before.object.get("records").?.array.items) |pair| try applyOp(arena, &tree, pair.array.items[0].string);
            }
            const ops = step.object.get("records").?.array.items;
            // The page hears of these where it sets the value.
            const at_set: ?anyerror = if (std.mem.eql(u8, code, "out_of_range"))
                error.OutOfRange
            else if (std.mem.eql(u8, code, "bad_shortcut"))
                error.BadShortcut
            else
                null;
            if (at_set) |want| {
                try testing.expectError(want, applyOp(arena, &tree, ops[0].array.items[0].string));
                refused += 1;
                continue;
            }
            for (ops) |pair| try applyOp(arena, &tree, pair.array.items[0].string);
            const want = for (codes) |c| {
                if (std.mem.eql(u8, code, c[0])) break c[1];
            } else return error.UnknownCode;
            testing.expectError(want, tree.check()) catch |err| {
                std.debug.print("{s}\n", .{str(step, "name")});
                return err;
            };
            refused += 1;
        }
        try testing.expect(refused >= 5);
    }
}

test "a control's event is one this SDK passes over, with its node" {
    var arena_state = std.heap.ArenaAllocator.init(testing.allocator);
    defer arena_state.deinit();
    const arena = arena_state.allocator();
    const v = try load(arena, "08-control-events.json");
    for (v.object.get("events").?.array.items) |e| {
        var r = wire.Reader.init(try hex(arena, str(e, "bytes")));
        const event = try guest.readEvent(try r.record());
        try testing.expect(r.atEnd());
        try testing.expectEqual(@backingInt(std.meta.stringToEnum(vocab.Event, str(e, "event")).?), event.other.tag);
        try testing.expectEqual(num(e, "node"), event.other.node);
    }
}

test "an event that asks for rows is read with its list and its rows" {
    var arena_state = std.heap.ArenaAllocator.init(testing.allocator);
    defer arena_state.deinit();
    const arena = arena_state.allocator();
    const v = try load(arena, "12-viewport-events.json");
    for (v.object.get("events").?.array.items) |e| {
        var r = wire.Reader.init(try hex(arena, str(e, "bytes")));
        const event = try guest.readEvent(try r.record());
        try testing.expect(r.atEnd());
        try testing.expectEqual(num(e, "node"), event.viewport.node);
        try testing.expectEqual(num(e, "first"), event.viewport.rows.first);
        try testing.expectEqual(num(e, "last"), event.viewport.rows.last);
    }
}

test "the event of a timer is read with the timer" {
    var arena_state = std.heap.ArenaAllocator.init(testing.allocator);
    defer arena_state.deinit();
    const arena = arena_state.allocator();
    const v = try load(arena, "15-timer-events.json");
    for (v.object.get("events").?.array.items) |e| {
        var r = wire.Reader.init(try hex(arena, str(e, "bytes")));
        const event = try guest.readEvent(try r.record());
        try testing.expect(r.atEnd());
        try testing.expectEqual(num(e, "timer"), event.timer);
    }
}

test "events are read with their node" {
    var arena_state = std.heap.ArenaAllocator.init(testing.allocator);
    defer arena_state.deinit();
    const arena = arena_state.allocator();
    const v = try load(arena, "05-events.json");
    for (v.object.get("events").?.array.items) |e| {
        var r = wire.Reader.init(try hex(arena, str(e, "bytes")));
        const event = try guest.readEvent(try r.record());
        try testing.expect(r.atEnd());
        const name = str(e, "event");
        switch (event) {
            .click => |node| {
                try testing.expectEqualStrings("click", name);
                try testing.expectEqual(num(e, "node"), node);
            },
            .other => |o| {
                try testing.expectEqual(try std.fmt.parseInt(u32, name[1..], 10), o.tag);
                try testing.expectEqual(num(e, "node"), o.node);
                try testing.expectEqualSlices(u8, try hex(arena, str(e, "rest")), o.rest);
            },
            .viewport, .timer => return error.UnexpectedEvent,
        }
    }
}

// ---- the guest vectors ----------------------------------------------------------------------

fn request(arena: std.mem.Allocator, r: Value) !guest.Request {
    const command = str(r, "command");
    const c = std.meta.stringToEnum(std.meta.Tag(guest.Request), command) orelse return error.Unknown;
    return switch (c) {
        // The schema is the hash as a hexadecimal number.
        .call => .{ .call = .{
            .name = str(r, "name"),
            .schema = try std.fmt.parseInt(u64, str(r, "schema"), 16),
            .body = try hex(arena, str(r, "body")),
        } },
        .origin_get => .{ .origin_get = str(r, "path") },
        .store_get => .{ .store_get = str(r, "key") },
        .store_set => .{ .store_set = .{ .key = str(r, "key"), .value = str(r, "value") } },
        .store_remove => .{ .store_remove = str(r, "key") },
        .navigate => .{ .navigate = str(r, "target") },
        .clipboard_read => .clipboard_read,
        .clipboard_write => .{ .clipboard_write = str(r, "text") },
        .pick_file => .pick_file,
        .cross_origin_get => .{ .cross_origin_get = str(r, "url") },
        .start_timer => .{ .start_timer = .{
            .after_ms = @intCast(num(r, "after_ms")),
            .repeats = r.object.get("repeats").?.bool,
        } },
        .stop_timer => .{ .stop_timer = @intCast(num(r, "timer")) },
    };
}

test "each request, the whole output, each log line and the self-description are written as their bytes" {
    var arena_state = std.heap.ArenaAllocator.init(testing.allocator);
    defer arena_state.deinit();
    const arena = arena_state.allocator();
    const v = try load(arena, "06-guest.json");

    for (v.object.get("requests").?.array.items) |r| {
        var w = wire.Writer.init(arena);
        const command = str(r, "command");
        if (command[0] == '?') {
            try guest.writeRequest(&w, num(r, "number"), try std.fmt.parseInt(u32, command[1..], 10), try hex(arena, str(r, "payload")));
        } else {
            const req = try request(arena, r);
            var body = wire.Writer.init(arena);
            try req.payload(&body);
            try testing.expectEqualStrings(command, @tagName(req.command()));
            try guest.writeRequest(&w, num(r, "number"), @backingInt(req.command()), body.bytes.items);
        }
        try testing.expectEqualSlices(u8, try hex(arena, str(r, "bytes")), w.bytes.items);
    }

    // The whole output: a snapshot record of `create 1 text`, then request 5, navigating to
    // /orders.
    {
        var batch = view.Batch.init(arena);
        try batch.create(1, @backingInt(vocab.Element.text), 0);
        var w = wire.Writer.init(arena);
        try w.record(guest.output_tags.snapshot, batch.bytes());
        var body = wire.Writer.init(arena);
        const nav: guest.Request = .{ .navigate = "/orders" };
        try nav.payload(&body);
        try guest.writeRequest(&w, 5, @backingInt(nav.command()), body.bytes.items);
        const output = v.object.get("output").?;
        try testing.expectEqualSlices(u8, try hex(arena, str(output, "bytes")), w.bytes.items);
    }

    for (v.object.get("logs").?.array.items) |l| {
        var w = wire.Writer.init(arena);
        try guest.writeLog(&w, @fromBackingInt(@intCast(num(l, "kind"))), str(l, "text"));
        try testing.expectEqualSlices(u8, try hex(arena, str(l, "bytes")), w.bytes.items);
    }

    for ([_][]const u8{ "section", "built_section" }) |which| {
        const s = v.object.get(which).?;
        var routes: std.ArrayList([]const u8) = .empty;
        for (s.object.get("routes").?.array.items) |r| try routes.append(arena, r.string);
        var w = wire.Writer.init(arena);
        try rweb.section.encode(&w, .{
            .level = vocab.level,
            .routes = routes.items,
            .build = if (s.object.get("build")) |id| try hex(arena, id.string) else null,
        });
        try testing.expectEqualSlices(u8, try hex(arena, str(s, "bytes")), w.bytes.items);
    }
}

test "each input record and response is read" {
    var arena_state = std.heap.ArenaAllocator.init(testing.allocator);
    defer arena_state.deinit();
    const arena = arena_state.allocator();
    const v = try load(arena, "06-guest.json");

    const inputs = v.object.get("inputs").?.array.items;
    // The start record with every field.
    {
        var r = wire.Reader.init(try hex(arena, str(inputs[0], "bytes")));
        const rec = try r.record();
        try testing.expectEqual(guest.input_tags.start, rec.tag);
        const s = try guest.readStart(rec.payload);
        try testing.expectEqual(@as(u32, 1), s.contract);
        try testing.expectEqual(vocab.level, s.level);
        try testing.expectEqualStrings("https://example.com", s.origin);
        try testing.expectEqualStrings("/orders/{id}/actions", s.route);
        try testing.expectEqualStrings("/orders/7/actions", s.path);
        try testing.expectEqualStrings("7", s.param("id").?);
        try testing.expect(s.grants.has(.OriginHttp) and s.grants.has(.Navigator) and !s.grants.has(.OriginKvStore));
        try testing.expectEqualSlices(u8, "\x00\x00", s.input);
    }
    // With only the contract level and a route.
    {
        var r = wire.Reader.init(try hex(arena, str(inputs[1], "bytes")));
        const s = try guest.readStart((try r.record()).payload);
        try testing.expectEqualStrings("/", s.route);
        try testing.expectEqualStrings("", s.origin);
        try testing.expectEqual(@as(u64, 0), s.grants.bits);
    }
    // A click on node 4, a resync, and a skippable record, each through a page's driver.
    {
        var r = wire.Reader.init(try hex(arena, str(inputs[2], "bytes")));
        const rec = try r.record();
        try testing.expectEqual(guest.input_tags.events, rec.tag);
        var ev = wire.Reader.init(rec.payload);
        try testing.expectEqual(guest.Event{ .click = 4 }, try guest.readEvent(try ev.record()));
        try testing.expectEqualSlices(u8, "\x08\x00", try hex(arena, str(inputs[3], "bytes")));
        var skip = wire.Reader.init(try hex(arena, str(inputs[4], "bytes")));
        try testing.expect(wire.skippable((try skip.record()).tag));
    }

    for (v.object.get("responses").?.array.items) |resp| {
        var r = wire.Reader.init(try hex(arena, str(resp, "bytes")));
        const rec = try r.record();
        try testing.expectEqual(guest.input_tags.response, rec.tag);
        const got = try guest.readResponse(rec.payload);
        try testing.expectEqual(num(resp, "request"), got.number);
        try testing.expectEqualStrings(str(resp, "outcome"), @tagName(got.outcome));
        try testing.expectEqualSlices(u8, try hex(arena, str(resp, "body")), got.body);
    }
}
