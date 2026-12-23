//! The SDK's side of the contract driven directly: what a page sees and what a call hands
//! back, for good input and for input the guest cannot read.

const std = @import("std");
const testing = std.testing;
const guest = @import("guest.zig");
const wire = @import("wire.zig");
const view = @import("view.zig");
const vocab = @import("vocab.zig");

/// A page with one button showing how often it was clicked, which asks for the stored count
/// at the start when it may.
const Clicks = struct {
    var clicks: u32 = 0;
    var label: view.NodeId = 0;
    var button: view.NodeId = 0;
    var answers: u32 = 0;

    pub fn start(page: *guest.Page) !void {
        clicks = 0;
        answers = 0;
        const t = &page.tree;
        const root = try t.create(.box);
        try t.setRoot(root);
        button = try t.create(.box);
        try t.set(button, &.{ .{ .key = "b" }, .{ .clickable = true } });
        try t.append(root, button);
        label = try t.create(.text);
        try t.setText(label, "0");
        try t.append(button, label);
        if (page.granted(.OriginKvStore)) _ = try page.request(.{ .store_get = "clicks" });
    }

    pub fn click(page: *guest.Page, node: view.NodeId) !void {
        if (node != button) return;
        clicks += 1;
        var buf: [16]u8 = undefined;
        try page.tree.setText(label, try std.fmt.bufPrint(&buf, "{d}", .{clicks}));
    }

    pub fn viewport(page: *guest.Page, node: view.NodeId, rows: guest.Rows) !void {
        var buf: [32]u8 = undefined;
        try page.tree.setText(label, try std.fmt.bufPrint(&buf, "{d}: {d} to {d}", .{ node, rows.first, rows.last }));
    }

    pub fn answer(_: *guest.Page, a: guest.Answer) !void {
        answers += 1;
        try testing.expectEqual(.store_get, a.command);
    }
};

const D = guest.Driver(Clicks);

fn startRecord(gpa: std.mem.Allocator, grants: []const u32) ![]u8 {
    var payload = wire.Writer.init(gpa);
    defer payload.deinit();
    try payload.integer(1);
    try payload.record(guest.start_fields.route, "/");
    const o = try payload.open(guest.start_fields.grants);
    for (grants) |g| try payload.integer(g);
    try payload.close(o);
    var w = wire.Writer.init(gpa);
    try w.record(guest.input_tags.start, payload.bytes.items);
    return w.bytes.toOwnedSlice(gpa);
}

/// The records of `out`, by tag.
fn tags(out: []const u8, buf: []u32) ![]u32 {
    var r = wire.Reader.init(out);
    var n: usize = 0;
    while (!r.atEnd()) : (n += 1) buf[n] = (try r.record()).tag;
    return buf[0..n];
}

fn gaveUp(d: *D, result: guest.CallResult) !void {
    try testing.expectEqual(guest.CallResult.gave_up, result);
    var r = wire.Reader.init(d.output());
    const rec = try r.record();
    try testing.expectEqual(guest.output_tags.log, rec.tag);
    try testing.expectEqual(@as(u8, 1), rec.payload[0]);
    try testing.expect(r.atEnd());
}

test "the start gives a snapshot, a click a patch, a resync a snapshot again" {
    const gpa = testing.allocator;
    var d = D.init(gpa);
    defer d.deinit();
    const start = try startRecord(gpa, &.{});
    defer gpa.free(start);
    try testing.expectEqual(guest.CallResult.ok, d.start(start));
    var buf: [8]u32 = undefined;
    try testing.expectEqualSlices(u32, &.{guest.output_tags.snapshot}, try tags(d.output(), &buf));

    // A click on the button: a patch of one text.
    var click = wire.Writer.init(gpa);
    defer click.deinit();
    var ev = wire.Writer.init(gpa);
    defer ev.deinit();
    const o = try ev.open(1);
    try ev.integer(Clicks.button);
    try ev.close(o);
    try click.record(guest.input_tags.events, ev.bytes.items);
    try testing.expectEqual(guest.CallResult.ok, d.input(click.bytes.items));
    var r = wire.Reader.init(d.output());
    const patch = try r.record();
    try testing.expectEqual(guest.output_tags.patch, patch.tag);
    var want = view.Batch.init(gpa);
    defer want.deinit();
    try want.text(Clicks.label, "1");
    try testing.expectEqualSlices(u8, want.bytes(), patch.payload);

    // A click on a node the page does not answer: no batch at all.
    var other = wire.Writer.init(gpa);
    defer other.deinit();
    try other.record(guest.input_tags.events, "\x01\x01\x01");
    try testing.expectEqual(guest.CallResult.ok, d.input(other.bytes.items));
    try testing.expectEqual(@as(usize, 0), d.output().len);

    // Resync: the whole tree, as it is now.
    try testing.expectEqual(guest.CallResult.ok, d.input("\x08\x00"));
    r = wire.Reader.init(d.output());
    const snap = try r.record();
    try testing.expectEqual(guest.output_tags.snapshot, snap.tag);
    const whole = try d.page.tree.snapshotBytes(gpa);
    defer gpa.free(whole);
    try testing.expectEqualSlices(u8, whole, snap.payload);
}

test "the page hears which rows a list needs" {
    const gpa = testing.allocator;
    var d = D.init(gpa);
    defer d.deinit();
    const start = try startRecord(gpa, &.{});
    defer gpa.free(start);
    try testing.expectEqual(guest.CallResult.ok, d.start(start));
    const t = &d.page.tree;
    const list = try t.create(.list);
    try t.set(list, &.{ .{ .total_rows = 5000 }, .{ .row_height = 20 } });
    try t.append(1, list);
    try t.append(list, try t.create(.list_rest));
    try testing.expectEqual(@as(view.NodeId, 4), list);
    const heard = struct {
        fn heard(on: *D) []const u8 {
            return on.page.tree.get(Clicks.label).?.text;
        }
    }.heard;
    // List 4 needs its rows 40 to 60, and as many as a list holds at once.
    try testing.expectEqual(guest.CallResult.ok, d.input("\x04\x05\x11\x03\x04\x28\x3c"));
    try testing.expectEqualStrings("4: 40 to 60", heard(&d));
    try testing.expectEqual(guest.CallResult.ok, d.input("\x04\x06\x11\x04\x04\x00\xe7\x07"));
    try testing.expectEqualStrings("4: 0 to 999", heard(&d));
    // One more than that, from a later row to an earlier, a node that is no list (what it says of
    // rows means nothing) or not there: the page hears of none, and goes on.
    try t.set(1, &.{.{ .total_rows = 9 }});
    for ([_][]const u8{
        "\x04\x06\x11\x04\x04\x00\xe8\x07",
        "\x04\x05\x11\x03\x04\x28\x27",
        "\x04\x05\x11\x03\x01\x00\x01",
        "\x04\x05\x11\x03\x63\x00\x01",
    }) |none| {
        try testing.expectEqual(guest.CallResult.ok, d.input(none));
        try testing.expectEqualStrings("4: 0 to 999", heard(&d));
    }
    // Nor of rows the list does not have now, only of those it has.
    try t.set(list, &.{.{ .total_rows = 60 }});
    try testing.expectEqual(guest.CallResult.ok, d.input("\x04\x05\x11\x03\x04\x28\x3c"));
    try testing.expectEqualStrings("4: 0 to 999", heard(&d));
    try testing.expectEqual(guest.CallResult.ok, d.input("\x04\x05\x11\x03\x04\x28\x3b"));
    try testing.expectEqualStrings("4: 40 to 59", heard(&d));
}

/// A page that notes every click it hears of. When it hears of one on `folds`, the page removes
/// it.
const Heard = struct {
    var nodes: [32]view.NodeId = undefined;
    var count: usize = 0;
    var folds: view.NodeId = 0;

    pub fn start(page: *guest.Page) !void {
        count = 0;
        folds = 0;
        try page.tree.setRoot(try page.tree.create(.box));
    }

    pub fn click(page: *guest.Page, node: view.NodeId) !void {
        nodes[count] = node;
        count += 1;
        if (node == folds) try page.tree.remove(node);
    }

    fn all() []const view.NodeId {
        return nodes[0..count];
    }
};

test "the page hears of a click on what the user can click, and of no other" {
    const gpa = testing.allocator;
    const start = try startRecord(gpa, &.{});
    defer gpa.free(start);
    const Dh = guest.Driver(Heard);
    var d = Dh.init(gpa);
    defer d.deinit();
    try testing.expectEqual(guest.CallResult.ok, d.start(start));
    const t = &d.page.tree;
    const add = struct {
        fn add(tree: *view.Tree, element: vocab.Element, props: []const vocab.Prop) !view.NodeId {
            const id = try tree.create(element);
            try tree.set(id, props);
            try tree.append(1, id);
            return id;
        }
    }.add;
    const box = try add(t, .box, &.{.{ .clickable = true }});
    const button = try add(t, .button, &.{.{ .clickable = true }});
    const disabled = try add(t, .button, &.{ .{ .clickable = true }, .{ .disabled = true } });
    const pending = try add(t, .button, &.{ .{ .clickable = true }, .{ .pending = true } });
    const plain = try add(t, .box, &.{});
    const not = try add(t, .button, &.{.{ .clickable = false }});
    const checkbox = try add(t, .checkbox, &.{.{ .clickable = true }});
    const form = try add(t, .form, &.{.{ .clickable = true }});

    // One call with a click on each, and on a node that is not there: none is an error.
    var events = wire.Writer.init(gpa);
    defer events.deinit();
    for ([_]view.NodeId{ disabled, box, 99, pending, plain, not, checkbox, form, button, box }) |id| {
        const o = try events.open(@backingInt(vocab.Event.click));
        try events.integer(id);
        try events.close(o);
    }
    var in = wire.Writer.init(gpa);
    defer in.deinit();
    try in.record(guest.input_tags.events, events.bytes.items);
    try testing.expectEqual(guest.CallResult.ok, d.input(in.bytes.items));
    try testing.expectEqualSlices(view.NodeId, &.{ box, button, box }, Heard.all());

    // The tree as it is when a click's turn comes counts: the same again, where the handler
    // removes the box at the first click on it and a disabled button is one no more.
    Heard.count = 0;
    Heard.folds = box;
    try t.set(disabled, &.{.{ .disabled = false }});
    try t.set(button, &.{.{ .disabled = true }});
    try testing.expectEqual(guest.CallResult.ok, d.input(in.bytes.items));
    try testing.expectEqualSlices(view.NodeId, &.{ disabled, box }, Heard.all());
}

test "a request goes out only when granted, and its answer comes back once" {
    const gpa = testing.allocator;
    var d = D.init(gpa);
    defer d.deinit();
    const start = try startRecord(gpa, &.{1});
    defer gpa.free(start);
    try testing.expectEqual(guest.CallResult.ok, d.start(start));
    var buf: [8]u32 = undefined;
    try testing.expectEqualSlices(u32, &.{ guest.output_tags.snapshot, guest.output_tags.request }, try tags(d.output(), &buf));
    // The answer to request 1: absent.
    try testing.expectEqual(guest.CallResult.ok, d.input("\x06\x03\x01\x00\x00"));
    try testing.expectEqual(@as(u32, 1), Clicks.answers);
    // A second answer to it is input the guest cannot read.
    try gaveUp(&d, d.input("\x06\x03\x01\x00\x00"));
    // And a guest that gave up is not entered again.
    try gaveUp(&d, d.input("\x08\x00"));
}

/// A page that shows which of its timers came, and starts and stops them as clicks say.
const Ticks = struct {
    var label: view.NodeId = 0;
    var once: guest.Timer = 0;
    var every: guest.Timer = 0;
    var stops: bool = false;
    var ended: std.ArrayList(guest.Answer) = .empty;
    var came: std.ArrayList(guest.Timer) = .empty;

    pub fn start(page: *guest.Page) !void {
        const root = try page.tree.create(.box);
        try page.tree.setRoot(root);
        try page.tree.set(root, &.{.{ .clickable = true }});
        once = try page.startTimer(1500, .once);
        every = try page.startTimer(1, .every);
    }

    pub fn click(page: *guest.Page, _: view.NodeId) !void {
        try page.stopTimer(every);
    }

    pub fn timer(_: *guest.Page, t: guest.Timer) !void {
        try came.append(testing.allocator, t);
    }

    pub fn answer(_: *guest.Page, a: guest.Answer) !void {
        try ended.append(testing.allocator, a);
    }
};

/// One call's input of events and answers: a click on node 1, a timer's event, an answer.
fn happened(gpa: std.mem.Allocator, what: []const union(enum) { click, timer: guest.Timer, ok: u32, @"error": u32 }) ![]u8 {
    var w = wire.Writer.init(gpa);
    defer w.deinit();
    for (what) |h| switch (h) {
        .click, .timer => {
            const events = try w.open(guest.input_tags.events);
            const o = try w.open(if (h == .click) 1 else 25);
            try w.integer(if (h == .click) 1 else h.timer);
            try w.close(o);
            try w.close(events);
        },
        .ok, .@"error" => |number| {
            const o = try w.open(guest.input_tags.response);
            try w.integer(number);
            try w.integer(if (h == .ok) 0 else 1);
            try w.close(o);
        },
    };
    return w.bytes.toOwnedSlice(gpa);
}

test "a page is called when a timer comes, and not once it is over" {
    const gpa = testing.allocator;
    var d = guest.Driver(Ticks).init(gpa);
    defer d.deinit();
    defer Ticks.came.clearAndFree(gpa);
    defer Ticks.ended.clearAndFree(gpa);
    const start = try startRecord(gpa, &.{});
    defer gpa.free(start);
    try testing.expectEqual(guest.CallResult.ok, d.start(start));
    // The snapshot, then the two requests: the shorter time is the least a host counts.
    var r = wire.Reader.init(d.output());
    _ = try r.record();
    try testing.expectEqualSlices(u8, &.{ 1, 47, 0xdc, 0x0b, 0 }, (try r.record()).payload);
    try testing.expectEqualSlices(u8, &.{ 2, 47, 100, 1 }, (try r.record()).payload);
    try testing.expect(r.atEnd());

    // One that comes once comes once, whatever a host says; one of no request is nobody's.
    const first = try happened(gpa, &.{ .{ .timer = 1 }, .{ .ok = 1 }, .{ .timer = 1 }, .{ .timer = 2 }, .{ .timer = 2 }, .{ .timer = 9 } });
    defer gpa.free(first);
    try testing.expectEqual(guest.CallResult.ok, d.input(first));
    try testing.expectEqualSlices(guest.Timer, &.{ 1, 2, 2 }, Ticks.came.items);

    // Stopped by the click before it, one whose time came is not heard.
    const second = try happened(gpa, &.{ .click, .{ .timer = 2 } });
    defer gpa.free(second);
    try testing.expectEqual(guest.CallResult.ok, d.input(second));
    try testing.expectEqual(3, Ticks.came.items.len);
    var out = wire.Reader.init(d.output());
    try testing.expectEqualSlices(u8, &.{ 3, 49, 2 }, (try out.record()).payload);
    // Stopping it again asks for nothing.
    const third = try happened(gpa, &.{ .{ .ok = 2 }, .{ .ok = 3 }, .click });
    defer gpa.free(third);
    try testing.expectEqual(guest.CallResult.ok, d.input(third));
    try testing.expectEqual(0, d.output().len);
    try testing.expectEqual(3, Ticks.ended.items.len);
    try testing.expectEqual(0, d.page.in_flight.items.len);
}

test "a page has so many timers, which are no requests that wait" {
    const gpa = testing.allocator;
    var page = guest.Page.init(gpa);
    defer page.deinit();
    for (0..guest.max_timers) |_| _ = try page.startTimer(1000, .every);
    try testing.expectError(error.TooManyRequests, page.startTimer(1000, .once));
    // One stopped makes room, also before the host said so.
    try page.stopTimer(1);
    _ = try page.startTimer(1000, .once);
    page.requests_this_call = 0;
    const call: guest.Request = .{ .call = .{ .name = "f", .schema = 0, .body = "" } };
    // The stop waits for its answer as any request does.
    for (0..guest.max_in_flight - 1) |_| _ = try page.request(call);
    page.requests_this_call = 0;
    try testing.expectError(error.TooManyRequests, page.request(call));
}

test "input the guest cannot read makes it give up before the page sees any of it" {
    const gpa = testing.allocator;
    const start = try startRecord(gpa, &.{});
    defer gpa.free(start);
    const cases = [_][]const u8{
        "\x04\x03\x01\x01", // an event record running past the end
        "\x04\x04\x01\x02\x80\x00", // an overlong node id
        "\x04\x03\x01\x01\x00", // a click on node 0
        "\x04\x04\x01\x02\x05\x07", // a click with bytes after its node
        "\x04\x02\x02\x00", // an event this SDK must know and does not
        "\x0a\x00", // an input record it must know and does not
        "\x02\x00", // a second start
        "\x08\x01\x00", // a resync with a payload
        "\x06\x02\x07\x00", // an answer to a request never made
        "\x04\x03\x01\x01\x02\x08", // a click on the button, then a record past the end: not handled
    };
    for (cases) |c| {
        var d = D.init(gpa);
        defer d.deinit();
        try testing.expectEqual(guest.CallResult.ok, d.start(start));
        Clicks.clicks = 0;
        try gaveUp(&d, d.input(c));
        try testing.expectEqual(@as(u32, 0), Clicks.clicks);
    }
    // Skippable records and events this SDK does not know are passed over.
    var d = D.init(gpa);
    defer d.deinit();
    try testing.expectEqual(guest.CallResult.ok, d.start(start));
    try testing.expectEqual(guest.CallResult.ok, d.input("\x09\x00\x04\x04\x03\x02\x05\xab"));
}

test "a start record the guest cannot read makes it give up" {
    const gpa = testing.allocator;
    const cases = [_][]const u8{
        "", // nothing
        "\x04\x00", // not a start record
        "\x02\x01\x00", // contract level 0
        "\x02\x01\x01", // no route
        "\x02\x07\x01\x05\x01/\x05\x01/", // the route twice
        "\x02\x07\x01\x07\x01/\x05\x01/", // fields out of order
        "\x02\x05\x01\x04\x01\x00\x00", // a field with an even tag
        "\x02\x05\x01\x05\x01\xff", // a route that is not UTF-8
        "\x02\x08\x01\x05\x01/\x09\x02\x01a", // params that end inside a pair
        "\x02\x08\x01\x01\x02\x02\x00\x05\x01/", // a level with bytes after it
        "\x02\x04\x01\x05\x01/\x00", // bytes after the start record
    };
    for (cases) |c| {
        var d = D.init(gpa);
        defer d.deinit();
        try gaveUp(&d, d.start(c));
    }
    // The fewest fields: the contract level and a route; unknown odd fields are skipped.
    var d = D.init(gpa);
    defer d.deinit();
    try testing.expectEqual(guest.CallResult.ok, d.start("\x02\x06\x01\x05\x01/\x0f\x00"));
    try testing.expectEqualStrings("/", d.page.start.route);
}

/// A page that goes past the reader's bounds on a whole tree when it is clicked: a click on
/// node 1 makes its tree too deep, one on node 2 makes more operations than a batch may hold
/// (here 100).
const PastBounds = struct {
    pub fn start(page: *guest.Page) !void {
        page.tree.limits.max_ops = 100;
        const root = try page.tree.create(.box);
        try page.tree.setRoot(root);
        const second = try page.tree.create(.box);
        try page.tree.append(root, second);
        for ([_]view.NodeId{ root, second }) |id| try page.tree.set(id, &.{.{ .clickable = true }});
    }

    pub fn click(page: *guest.Page, node: view.NodeId) !void {
        const t = &page.tree;
        if (node == 1) {
            // Two chains, each within the bound, one hung under the other.
            var tops: [2]view.NodeId = undefined;
            var ends: [2]view.NodeId = undefined;
            for (&tops, &ends) |*top, *end| {
                top.* = try t.create(.box);
                end.* = top.*;
                for (1..100) |_| {
                    const next = try t.create(.box);
                    try t.append(end.*, next);
                    end.* = next;
                }
            }
            try t.append(1, tops[0]);
            try t.append(ends[0], tops[1]);
        } else {
            for (0..t.limits.max_ops + 1) |i| try t.set(2, &.{.{ .bold = i % 2 == 0 }});
        }
    }
};

test "a tree or a patch past a reader's bounds never reaches it" {
    const gpa = testing.allocator;
    const start = try startRecord(gpa, &.{});
    defer gpa.free(start);
    const Dp = guest.Driver(PastBounds);
    {
        // Too deep only once the batch is whole: the guest gives up rather than sending it.
        var d = Dp.init(gpa);
        defer d.deinit();
        try testing.expectEqual(guest.CallResult.ok, d.start(start));
        try testing.expectEqual(guest.CallResult.gave_up, d.input("\x04\x03\x01\x01\x01"));
        try testing.expect(std.mem.indexOf(u8, d.output(), "TooDeep") != null);
    }
    {
        // Too many operations: the tree itself is fine, so it goes whole.
        var d = Dp.init(gpa);
        defer d.deinit();
        try testing.expectEqual(guest.CallResult.ok, d.start(start));
        try testing.expectEqual(guest.CallResult.ok, d.input("\x04\x03\x01\x01\x02"));
        var buf: [8]u32 = undefined;
        try testing.expectEqualSlices(u32, &.{guest.output_tags.snapshot}, try tags(d.output(), &buf));
    }
}
