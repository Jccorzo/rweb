//! A guest page written in Zig against the guest contract alone (`docs/GUEST.md`), with the
//! SDK in `sdk/zig`: a counter with a reset, kept in the origin's store, and a list you add
//! rows to, move up and remove by clicking. The desktop browser's store keeps the count
//! across a reload; the wasm shell's lasts as long as the page. Rows are keyed nodes, so a
//! move is one `insert` and a removal one `remove`; the tree is never built again. They are all
//! made by one template, so that a host that reads templates is sent only what a row is alone in.

const std = @import("std");
const rweb = @import("rweb");

comptime {
    rweb.exportGuest(@This());
}

pub const panic = rweb.panic;

/// The store key of the count.
const key = "count";
/// The most rows the list holds.
const max_rows = 50;

// ---- state ----------------------------------------------------------------------------------

var count: u32 = 0;

/// Where the count stands with the origin's store: one value, moved only by the functions
/// below (`change`, `answered`).
const Store = union(enum) {
    /// The page was not granted the store: the count lasts as long as the page.
    unavailable,
    /// The saved count was asked for (request `request`); `changed` once the count changed
    /// before the answer came, so the page's count wins over the stored one.
    loading: struct { request: u32, changed: bool = false },
    /// The count shown is the one stored.
    saved,
    /// The count is being written (request `request`, the only write in flight); `again` when
    /// it changed since, so it is written once more when this one is answered.
    saving: struct { request: u32, again: bool = false },
    /// The store failed; the count is not kept until the next change is written.
    failed,
};

var store: Store = .unavailable;
/// Why the store failed, for the status line.
var failure: [120]u8 = undefined;
var failure_len: usize = 0;

const Row = struct {
    number: u32,
    row: rweb.NodeId,
    up: rweb.NodeId,
    remove: rweb.NodeId,
};

var rows: [max_rows]Row = undefined;
var row_count: usize = 0;
var next_row: u32 = 1;

// The nodes the page changes or answers clicks on.
var count_text: rweb.NodeId = 0;
var status_text: rweb.NodeId = 0;
var increment: rweb.NodeId = 0;
var reset: rweb.NodeId = 0;
var add: rweb.NodeId = 0;
var list: rweb.NodeId = 0;

/// What the rows are made by, set at the start: they differ in the row's key, its text, and the
/// keys of its two buttons.
var row_template: rweb.template.Id = undefined;
/// Which of a row's nodes its buttons are, counted from the row.
const up_at = 3;
const remove_at = 5;

// ---- the page -------------------------------------------------------------------------------

pub fn start(page: *rweb.Page) !void {
    const t = &page.tree;
    const root = try t.create(.box);
    try t.set(root, &.{ .{ .key = "counter" }, .{ .flow = .column }, .{ .gap = px(12) } });
    try t.set(root, &padding(16, 16));
    try t.setRoot(root);

    try t.append(root, try textBox(t, "title", "A counter and a list, in Zig", &.{ .{ .bold = true }, .{ .text_size = px(20) } }));

    count_text = try t.create(.text);
    const count_box = try t.create(.box);
    try t.set(count_box, &.{ .{ .key = "count" }, .{ .text_size = px(18) } });
    try t.append(count_box, count_text);
    try t.append(root, count_box);

    const buttons = try t.create(.box);
    try t.set(buttons, &.{ .{ .flow = .row }, .{ .gap = px(8) } });
    increment = try button(t, "increment", "+1");
    reset = try button(t, "reset", "Reset");
    try t.append(buttons, increment);
    try t.append(buttons, reset);
    try t.append(root, buttons);

    status_text = try t.create(.text);
    const status_box = try t.create(.box);
    try t.set(status_box, &.{ .{ .key = "store" }, .{ .text_size = px(14) } });
    try t.append(status_box, status_text);
    try t.append(root, status_box);

    add = try button(t, "add", "Add a row");
    try t.append(root, add);
    list = try t.create(.box);
    try t.set(list, &.{ .{ .key = "rows" }, .{ .flow = .column }, .{ .gap = px(4) } });
    try t.append(root, list);
    row_template = try t.template(&.{
        .{ .depth = 0, .element = .box, .props = &.{ .{ .flow = .row }, .{ .gap = px(8) }, .{ .@"align" = .center } }, .holes = &.{.{ .key, 1 }} },
        .{ .depth = 1, .element = .box, .props = &.{.{ .grow = true }} },
        .{ .depth = 2, .element = .text, .text = .{ .hole = 2 } },
        .{ .depth = 1, .element = .box, .props = &buttonLook("Up"), .holes = &.{.{ .key, 3 }} },
        .{ .depth = 2, .element = .text, .text = .{ .same = "Up" } },
        .{ .depth = 1, .element = .box, .props = &buttonLook("Remove"), .holes = &.{.{ .key, 4 }} },
        .{ .depth = 2, .element = .text, .text = .{ .same = "Remove" } },
    });

    if (page.granted(.OriginKvStore)) {
        store = .{ .loading = .{ .request = try page.request(.{ .store_get = key }) } };
    } else {
        store = .unavailable;
    }
    try show(page);
}

pub fn click(page: *rweb.Page, node: rweb.NodeId) !void {
    if (node == increment) {
        if (count == std.math.maxInt(u32)) return;
        count += 1;
        try change(page);
    } else if (node == reset) {
        if (count == 0) return;
        count = 0;
        try change(page);
    } else if (node == add) {
        try addRow(page);
    } else {
        for (rows[0..row_count], 0..) |r, i| {
            if (node == r.up) return moveUp(page, i);
            if (node == r.remove) return removeRow(page, i);
        }
    }
}

pub fn answer(page: *rweb.Page, a: rweb.Answer) !void {
    switch (store) {
        .loading => |l| if (a.request == l.request) {
            if (a.outcome != .ok) return fail(page, a.message());
            if (l.changed) {
                // The page's count changed meanwhile: it wins, and is written.
                store = .saved;
                return change(page);
            }
            count = 0;
            if (try a.storeValue()) |value| {
                count = std.fmt.parseInt(u32, value, 10) catch return fail(page, "the saved count is not a number");
            }
            store = .saved;
            return show(page);
        },
        .saving => |s| if (a.request == s.request) {
            if (a.outcome != .ok) return fail(page, a.message());
            store = .saved;
            if (s.again) return change(page);
            return show(page);
        },
        // An answer to a request this state no longer waits for: nothing to do.
        .unavailable, .saved, .failed => {},
    }
}

// ---- moves of the store's state -------------------------------------------------------------

/// The count changed: write it, unless a write is in flight (then once more after it) or the
/// stored count is still being read (then the page's count wins when it comes).
fn change(page: *rweb.Page) !void {
    switch (store) {
        .unavailable => {},
        .loading => |*l| l.changed = true,
        .saving => |*s| s.again = true,
        .saved, .failed => {
            var buf: [10]u8 = undefined;
            const value = std.fmt.bufPrint(&buf, "{d}", .{count}) catch unreachable;
            const request = try page.request(.{ .store_set = .{ .key = key, .value = value } });
            store = .{ .saving = .{ .request = request } };
        },
    }
    try show(page);
}

fn fail(page: *rweb.Page, why: []const u8) !void {
    failure_len = @min(why.len, failure.len);
    @memcpy(failure[0..failure_len], why[0..failure_len]);
    store = .failed;
    try show(page);
}

/// The count's and the store's lines, from the state.
fn show(page: *rweb.Page) !void {
    var buf: [200]u8 = undefined;
    try page.tree.setText(count_text, try std.fmt.bufPrint(&buf, "Count: {d}", .{count}));
    const status = switch (store) {
        .unavailable => "The count is not kept: this page has no store.",
        .loading => "Reading the saved count…",
        .saved => "Kept in this origin's store.",
        .saving => "Saving…",
        .failed => try std.fmt.bufPrint(&buf, "Not saved: {s}", .{failure[0..failure_len]}),
    };
    try page.tree.setText(status_text, status);
}

// ---- the list -------------------------------------------------------------------------------

fn addRow(page: *rweb.Page) !void {
    if (row_count == max_rows) return;
    const number = next_row;
    next_row += 1;
    var row_key: [16]u8 = undefined;
    var label: [16]u8 = undefined;
    var up_key: [16]u8 = undefined;
    var remove_key: [16]u8 = undefined;
    const row = try page.tree.use(row_template, .{ .under = .{ .parent = list, .index = row_count } }, &.{
        .{ .string = try std.fmt.bufPrint(&row_key, "row-{d}", .{number}) },
        .{ .string = try std.fmt.bufPrint(&label, "Row {d}", .{number}) },
        .{ .string = try std.fmt.bufPrint(&up_key, "up-{d}", .{number}) },
        .{ .string = try std.fmt.bufPrint(&remove_key, "remove-{d}", .{number}) },
    });
    rows[row_count] = .{ .number = number, .row = row, .up = row + up_at, .remove = row + remove_at };
    row_count += 1;
}

fn moveUp(page: *rweb.Page, i: usize) !void {
    if (i == 0) return;
    try page.tree.insert(list, i - 1, rows[i].row);
    std.mem.swap(Row, &rows[i - 1], &rows[i]);
}

fn removeRow(page: *rweb.Page, i: usize) !void {
    try page.tree.remove(rows[i].row);
    std.mem.copyForwards(Row, rows[i .. row_count - 1], rows[i + 1 .. row_count]);
    row_count -= 1;
}

// ---- building blocks ------------------------------------------------------------------------

fn px(v: f32) rweb.vocab.Length {
    return .{ .unit = .px, .value = v };
}

/// Padding `y` above and below, `x` left and right.
fn padding(y: f32, x: f32) [4]rweb.Prop {
    return .{ .{ .padding_top = px(y) }, .{ .padding_right = px(x) }, .{ .padding_bottom = px(y) }, .{ .padding_left = px(x) } };
}

/// A box keyed `key` holding the text `s`, with `props`.
fn textBox(t: *rweb.Tree, k: []const u8, s: []const u8, props: []const rweb.Prop) !rweb.NodeId {
    const b = try t.create(.box);
    try t.set(b, &.{.{ .key = k }});
    try t.set(b, props);
    const text = try t.create(.text);
    try t.setText(text, s);
    try t.append(b, text);
    return b;
}

/// What makes a box a button that says `s`: clickable, with the button role and `s` as its label.
fn buttonLook(s: []const u8) [12]rweb.Prop {
    return [_]rweb.Prop{
        .{ .label = s },
        .{ .role = .button },
        .{ .clickable = true },
        .{ .corner_radius = px(6) },
        .{ .border_width = px(1) },
        .{ .cursor = .pointer },
        .{ .background = .rgb(0xf4f4f5) },
        .{ .border_color = .rgb(0xa1a1aa) },
    } ++ padding(4, 8);
}

/// A button keyed `key` saying `s`.
fn button(t: *rweb.Tree, k: []const u8, s: []const u8) !rweb.NodeId {
    const b = try t.create(.box);
    try t.set(b, &.{.{ .key = k }});
    try t.set(b, &buttonLook(s));
    const text = try t.create(.text);
    try t.setText(text, s);
    try t.append(b, text);
    return b;
}
