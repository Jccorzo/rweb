//! The guest contract (`docs/GUEST.md`): the module's interface, the records that cross it,
//! and one page's life on this side of it.
//!
//! A page is a Zig type with these declarations (each optional but `start`):
//!
//!     pub fn start(page: *rweb.Page) !void              // build the first frame
//!     pub fn click(page: *rweb.Page, node: rweb.NodeId) !void
//!     pub fn viewport(page: *rweb.Page, list: rweb.NodeId, rows: rweb.Rows) !void
//!     pub fn timer(page: *rweb.Page, timer: rweb.Timer) !void
//!     pub fn answer(page: *rweb.Page, answer: rweb.Answer) !void
//!
//! `exportGuest(Page)` gives the module what the contract needs and nothing else: the
//! exports `rweb_alloc`, `rweb_start` and `rweb_input` (Zig exports the memory as `memory`),
//! and the one import, `rweb.output`. Each call's input is read whole and checked before the
//! page sees any of it, and the page hears of no event that its tree, as it is by then, does not
//! take: it may be late (`docs/GUEST.md`, section 2). Input this SDK cannot read, or a page that
//! fails, makes the guest give up the documented way: a log line saying why, and a return value
//! of 1, after which the host never calls it again.

const builtin = @import("builtin");
const std = @import("std");
const caps = @import("caps.zig");
const view = @import("view.zig");
const vocab = @import("vocab.zig");
const wire = @import("wire.zig");

/// The contract level this SDK speaks.
pub const contract: u32 = 1;

/// Input record tags (`docs/GUEST.md`, section 2).
pub const input_tags = struct {
    pub const start: u32 = 2;
    pub const events: u32 = 4;
    pub const response: u32 = 6;
    pub const resync: u32 = 8;
};

/// Output record tags (section 3).
pub const output_tags = struct {
    pub const log: u32 = 1;
    pub const snapshot: u32 = 2;
    pub const patch: u32 = 4;
    pub const request: u32 = 6;
};

/// The start record's field tags (section 2, the start record).
pub const start_fields = struct {
    pub const level: u32 = 1;
    pub const origin: u32 = 3;
    pub const route: u32 = 5;
    pub const path: u32 = 7;
    pub const params: u32 = 9;
    pub const grants: u32 = 11;
    pub const input: u32 = 13;
};

/// A log line's kind (section 3).
pub const LogKind = enum(u32) {
    output = 0,
    error_output = 1,
    panic = 2,
};

/// The host's limits this side keeps (section 6): a page that asks for more is refused here,
/// before the host would stop it.
pub const max_requests_per_call = 64;
pub const max_in_flight = 64;
/// The timers of a page that run at once, and the shortest time one waits, in milliseconds.
pub const max_timers = 16;
pub const min_timer_ms = 100;
/// The most bytes of one log line the host keeps.
pub const max_log_line = 4096;

/// Why input could not be read.
pub const InputError = wire.Error || error{
    /// A record this SDK must understand and does not (an even tag), or one in the wrong call.
    UnknownRecord,
    /// The start record's contract level is 0.
    BadContract,
    /// A field of the start record with an even tag, given twice or out of order.
    BadField,
    /// The start record has no `route`.
    NoRoute,
    /// An answer to a request that is not waiting for one.
    UnexpectedAnswer,
    /// `resync` with a payload.
    BadResync,
    /// An answer's body that does not have its command's shape.
    BadAnswer,
    /// A node id of 0.
    ZeroId,
};

/// What the host said about the page in the start record.
pub const Start = struct {
    /// The contract level the host speaks.
    contract: u32,
    /// The view vocabulary level the reader understands (0: not said).
    level: u32 = 0,
    origin: []const u8 = "",
    /// The route pattern (`/orders/{id}/actions`).
    route: []const u8,
    /// The path that matched it.
    path: []const u8 = "",
    /// The route parameters as the record has them: pairs of strings (`param` reads them).
    params: []const u8 = "",
    grants: caps.Grants = .{},
    /// The page's input bytes, as the page's own server produced them.
    input: []const u8 = "",

    /// The value of route parameter `name`.
    pub fn param(s: *const Start, name: []const u8) ?[]const u8 {
        var r = wire.Reader.init(s.params);
        while (!r.atEnd()) {
            const n = r.string() catch return null;
            const v = r.string() catch return null;
            if (std.mem.eql(u8, n, name)) return v;
        }
        return null;
    }
};

/// Reads a start record's payload: the contract level, then field records with odd tags in
/// increasing order. A field this SDK does not know is skipped.
pub fn readStart(payload: []const u8) InputError!Start {
    var r = wire.Reader.init(payload);
    const level = try r.integer();
    if (level == 0) return error.BadContract;
    var s: Start = .{ .contract = level, .route = "" };
    var has_route = false;
    var last: u32 = 0;
    while (!r.atEnd()) {
        const f = try r.record();
        if (!wire.skippable(f.tag) or f.tag <= last) return error.BadField;
        last = f.tag;
        var v = wire.Reader.init(f.payload);
        switch (f.tag) {
            start_fields.level => {
                s.level = try v.integer();
                try v.end();
            },
            start_fields.origin => s.origin = try wire.utf8(f.payload),
            start_fields.route => {
                s.route = try wire.utf8(f.payload);
                has_route = true;
            },
            start_fields.path => s.path = try wire.utf8(f.payload),
            start_fields.params => {
                while (!v.atEnd()) {
                    _ = try v.string();
                    _ = try v.string();
                }
                s.params = f.payload;
            },
            start_fields.grants => while (!v.atEnd()) s.grants.add(try v.integer()),
            start_fields.input => s.input = f.payload,
            else => {},
        }
    }
    if (!has_route) return error.NoRoute;
    return s;
}

/// How a request ended (`docs/VIEW.md`, the `outcome` values). An outcome this SDK does not
/// know reads as `error`.
pub const Outcome = vocab.Outcome;

/// The answer to a request.
pub const Answer = struct {
    /// The request's number, as `Page.request` returned it.
    request: u32,
    /// The command it carried.
    command: vocab.Command,
    outcome: Outcome,
    body: []const u8,

    /// A `store_get`'s value: `null` when the key is absent.
    pub fn storeValue(a: Answer) InputError!?[]const u8 {
        if (a.body.len == 0) return error.UnexpectedEnd;
        return switch (a.body[0]) {
            0 => if (a.body.len == 1) null else error.TrailingBytes,
            1 => a.body[1..],
            else => error.BadAnswer,
        };
    }

    /// The message of an `error` or `refused` answer, or the message after the status of a
    /// `status` answer, as text.
    pub fn message(a: Answer) []const u8 {
        var body = a.body;
        if (a.outcome == .status) {
            var r = wire.Reader.init(body);
            _ = r.integer() catch return "";
            body = r.rest();
        }
        return if (std.unicode.utf8ValidateSlice(body)) body else "";
    }
};

/// Rows of a list, from one to another, both included.
pub const Rows = struct { first: u32, last: u32 };

/// A timer the page started (`Page.startTimer`): the number of the request that did.
pub const Timer = u32;

/// An event (`docs/VIEW.md`, section 2, events).
pub const Event = union(enum) {
    /// The page hears of it when the user can click the node (`view.Tree.takesClick`).
    click: view.NodeId,
    /// The rows list `node` should hold: the ones that show, and those around them. The page
    /// hears of it when the list is there and has them (`view.Tree.hasRows`).
    viewport: struct { node: view.NodeId, rows: Rows },
    /// The time of a timer came. The page hears of it while the timer runs.
    timer: Timer,
    /// A skippable event this SDK does not know: its tag, its node and the rest of its payload.
    other: struct { tag: u32, node: view.NodeId, rest: []const u8 },
};

/// Reads one event record. A click has its node and nothing after it, a viewport its first and
/// last row, a timer its number where they have a node; an unknown event with an even tag cannot
/// be read.
pub fn readEvent(e: wire.Record) InputError!Event {
    var r = wire.Reader.init(e.payload);
    const node = try r.integer();
    if (node == 0) return error.ZeroId;
    if (e.tag == @backingInt(vocab.Event.click)) {
        try r.end();
        return .{ .click = node };
    }
    if (e.tag == @backingInt(vocab.Event.viewport)) {
        const rows: Rows = .{ .first = try r.integer(), .last = try r.integer() };
        try r.end();
        return .{ .viewport = .{ .node = node, .rows = rows } };
    }
    if (e.tag == @backingInt(vocab.Event.timer)) {
        try r.end();
        return .{ .timer = node };
    }
    if (!wire.skippable(e.tag)) return error.UnknownRecord;
    return .{ .other = .{ .tag = e.tag, .node = node, .rest = r.rest() } };
}

/// A `response` record's payload, read.
pub const Response = struct {
    number: u32,
    /// An outcome this SDK does not know reads as `error`.
    outcome: Outcome,
    body: []const u8,
};

/// Reads a `response` record's payload: the request's number, the outcome, the body.
pub fn readResponse(payload: []const u8) InputError!Response {
    var r = wire.Reader.init(payload);
    const number = try r.integer();
    const outcome = try r.integer();
    return .{
        .number = number,
        .outcome = std.enums.fromInt(Outcome, outcome) orelse .@"error",
        .body = r.rest(),
    };
}

/// A request a page makes (section 4), with its payload's fields.
pub const Request = union(enum) {
    call: struct { name: []const u8, schema: u64, body: []const u8 },
    origin_get: []const u8,
    store_get: []const u8,
    store_set: struct { key: []const u8, value: []const u8 },
    store_remove: []const u8,
    navigate: []const u8,
    clipboard_read,
    clipboard_write: []const u8,
    pick_file,
    cross_origin_get: []const u8,
    /// `Page.startTimer` makes it.
    start_timer: struct { after_ms: u32, repeats: bool },
    /// `Page.stopTimer` makes it.
    stop_timer: Timer,

    /// The vocabulary's command for it.
    pub fn command(r: Request) vocab.Command {
        return switch (r) {
            inline else => |_, tag| @field(vocab.Command, @tagName(tag)),
        };
    }

    /// The command's payload, appended to `w`.
    pub fn payload(r: Request, w: *wire.Writer) !void {
        switch (r) {
            .call => |c| {
                try w.string(c.name);
                var schema: [8]u8 = undefined;
                std.mem.writeInt(u64, &schema, c.schema, .little);
                try w.raw(&schema);
                try w.raw(c.body);
            },
            .store_set => |s| {
                try w.string(s.key);
                try w.raw(s.value);
            },
            .clipboard_read, .pick_file => {},
            .start_timer => |t| {
                try w.integer(t.after_ms);
                try w.raw(&.{@intFromBool(t.repeats)});
            },
            .stop_timer => |number| try w.integer(number),
            .origin_get, .store_get, .store_remove, .navigate, .clipboard_write, .cross_origin_get => |s| try w.raw(s),
        }
    }
};

/// A `request` record: its number, the command's tag, then the payload.
pub fn writeRequest(w: *wire.Writer, number: u32, command: u32, payload: []const u8) !void {
    const o = try w.open(output_tags.request);
    try w.integer(number);
    try w.integer(command);
    try w.raw(payload);
    try w.close(o);
}

/// A `log` record.
pub fn writeLog(w: *wire.Writer, kind: LogKind, line: []const u8) !void {
    const o = try w.open(output_tags.log);
    try w.integer(@backingInt(kind));
    try w.raw(line[0..@min(line.len, max_log_line)]);
    try w.close(o);
}

/// Why a page's request was refused here.
pub const RequestError = error{
    /// The command needs a capability the page was not granted (the host would stop the guest).
    Ungranted,
    /// More requests in one call, or waiting, or timers than the host allows.
    TooManyRequests,
    OutOfMemory,
};

const InFlight = struct {
    number: u32,
    command: vocab.Command,
    /// Answered earlier in the call being read (only while it is checked).
    seen: bool = false,
    /// What a timer still has to say: nothing once the page stopped it, or its one time came.
    timer: enum { none, once, every } = .none,
};

/// One page's state on this side of the contract, handed to the page's functions.
pub const Page = struct {
    gpa: std.mem.Allocator,
    /// The page's UI: change it, and the call's output carries the patch.
    tree: view.Tree,
    /// What the start record said; its slices are the page's own copy.
    start: Start = .{ .contract = 0, .route = "" },
    start_bytes: []u8 = &.{},
    next_request: u32 = 1,
    in_flight: std.ArrayList(InFlight) = .empty,
    /// The current call's requests and log lines.
    requests: wire.Writer,
    requests_this_call: u32 = 0,
    logs: wire.Writer,

    pub fn init(gpa: std.mem.Allocator) Page {
        return .{
            .gpa = gpa,
            .tree = .init(gpa, .{}),
            .requests = .init(gpa),
            .logs = .init(gpa),
        };
    }

    pub fn deinit(p: *Page) void {
        p.tree.deinit();
        p.gpa.free(p.start_bytes);
        p.in_flight.deinit(p.gpa);
        p.requests.deinit();
        p.logs.deinit();
    }

    /// Whether the page was granted `c`.
    pub fn granted(p: *const Page, c: caps.Capability) bool {
        return p.start.grants.has(c);
    }

    /// Asks the host for `r`; the answer comes in a later call, to the page's `answer`, with
    /// the number this returns. Numbers only grow.
    pub fn request(p: *Page, r: Request) RequestError!u32 {
        const command = r.command();
        if (command.capability()) |c| {
            if (!p.granted(c)) return error.Ungranted;
        }
        const timer = r == .start_timer;
        if (p.requests_this_call >= max_requests_per_call or p.count(timer) >= @as(usize, if (timer) max_timers else max_in_flight))
            return error.TooManyRequests;
        if (p.next_request == 0) return error.TooManyRequests; // every number was used
        const number = p.next_request;
        var body = wire.Writer.init(p.gpa);
        defer body.deinit();
        try r.payload(&body);
        try p.in_flight.ensureUnusedCapacity(p.gpa, 1);
        try writeRequest(&p.requests, number, @backingInt(command), body.bytes.items);
        p.in_flight.appendAssumeCapacity(.{
            .number = number,
            .command = command,
            .timer = if (r != .start_timer) .none else if (r.start_timer.repeats) .every else .once,
        });
        p.requests_this_call += 1;
        p.next_request +%= 1;
        return number;
    }

    /// The timers that run, or the requests that wait for an answer: a timer's is no such one.
    fn count(p: *const Page, timers: bool) usize {
        var n: usize = 0;
        for (p.in_flight.items) |w| {
            if (if (timers) w.timer != .none else w.command != .start_timer) n += 1;
        }
        return n;
    }

    /// Has the host call the page's `timer` in `after_ms` milliseconds (`min_timer_ms` at the
    /// least), once or every time as many pass (`docs/GUEST.md`, section 4, timers), with the
    /// number this returns. A page that is out of sight is not called: what came meanwhile comes
    /// once when it is shown again. The page's `answer` hears when the timer is over, and at once
    /// when the host runs none (its outcome is not `ok`).
    pub fn startTimer(p: *Page, after_ms: u32, repeats: enum { once, every }) RequestError!Timer {
        return p.request(.{ .start_timer = .{ .after_ms = @max(after_ms, min_timer_ms), .repeats = repeats == .every } });
    }

    /// Stops a timer: the page's `timer` is not called for it any more. One that is over already
    /// is left as it is.
    pub fn stopTimer(p: *Page, timer: Timer) RequestError!void {
        for (p.in_flight.items) |*w| {
            if (w.number != timer or w.timer == .none) continue;
            _ = try p.request(.{ .stop_timer = timer });
            // `request` may have moved the list.
            p.over(timer);
            return;
        }
    }

    /// Nothing more comes of a timer.
    fn over(p: *Page, timer: Timer) void {
        for (p.in_flight.items) |*w| {
            if (w.number == timer) w.timer = .none;
        }
    }

    /// Whether the time of `timer` that came is one the page waits for.
    fn takesTimer(p: *Page, timer: Timer) bool {
        for (p.in_flight.items) |*w| {
            if (w.number != timer or w.timer == .none) continue;
            if (w.timer == .once) w.timer = .none;
            return true;
        }
        return false;
    }

    /// Writes a line to the page's console (the host keeps 64 lines of a call, each cut at
    /// 4096 bytes).
    pub fn log(p: *Page, kind: LogKind, line: []const u8) void {
        writeLog(&p.logs, kind, line) catch {};
    }

    /// `log` with a formatted line.
    pub fn logf(p: *Page, kind: LogKind, comptime fmt: []const u8, args: anytype) void {
        var buf: [256]u8 = undefined;
        p.log(kind, std.fmt.bufPrint(&buf, fmt, args) catch fmt);
    }
};

/// What one call did: `ok` with its output, or the guest gave up (its output then holds only
/// the log line saying why).
pub const CallResult = enum { ok, gave_up };

/// One page on this side of the contract, its calls as bytes in and bytes out: the module's
/// exports are thin wrappers around `start` and `input`, and tests drive it directly.
pub fn Driver(comptime App: type) type {
    return struct {
        const Self = @This();

        page: Page,
        phase: enum { fresh, running, gave_up } = .fresh,
        /// The last call's output.
        out: wire.Writer,
        /// A snapshot being written.
        snap: view.Batch,

        pub fn init(gpa: std.mem.Allocator) Self {
            return .{ .page = .init(gpa), .out = .init(gpa), .snap = .init(gpa) };
        }

        pub fn deinit(d: *Self) void {
            d.page.deinit();
            d.out.deinit();
            d.snap.deinit();
        }

        /// The output of the last call.
        pub fn output(d: *const Self) []const u8 {
            return d.out.bytes.items;
        }

        /// The `rweb_start` call: `bytes` must be one start record.
        pub fn start(d: *Self, bytes: []const u8) CallResult {
            if (d.phase != .fresh) return d.giveUp("rweb_start was called twice");
            d.phase = .running;
            d.begin();
            var r = wire.Reader.init(bytes);
            const rec = r.record() catch |e| return d.giveUpWith("the start input", e);
            if (rec.tag != input_tags.start or !r.atEnd()) return d.giveUp("the start input is not one start record");
            const s = readStart(rec.payload) catch |e| return d.giveUpWith("the start record", e);
            _ = s;
            d.keepStart(rec.payload) catch return d.giveUp("out of memory");
            App.start(&d.page) catch |e| return d.giveUpWith("the page's start", e);
            return d.finish(true);
        }

        /// A `rweb_input` call.
        pub fn input(d: *Self, bytes: []const u8) CallResult {
            if (d.phase != .running) return d.giveUp("rweb_input was called before rweb_start");
            d.begin();
            // Check the whole input before the page sees any of it.
            const resync = d.check(bytes) catch |e| return d.giveUpWith("the input", e);
            var r = wire.Reader.init(bytes);
            while (!r.atEnd()) {
                const rec = r.record() catch unreachable;
                switch (rec.tag) {
                    input_tags.events => {
                        var ev = wire.Reader.init(rec.payload);
                        while (!ev.atEnd()) {
                            const e = readEvent(ev.record() catch unreachable) catch unreachable;
                            switch (e) {
                                .click => |node| if (@hasDecl(App, "click") and d.page.tree.takesClick(node)) {
                                    App.click(&d.page, node) catch |err| return d.giveUpWith("the page's click", err);
                                },
                                .viewport => |v| if (@hasDecl(App, "viewport") and d.page.tree.hasRows(v.node, v.rows.first, v.rows.last)) {
                                    App.viewport(&d.page, v.node, v.rows) catch |err| return d.giveUpWith("the page's viewport", err);
                                },
                                .timer => |timer| if (d.page.takesTimer(timer) and @hasDecl(App, "timer")) {
                                    App.timer(&d.page, timer) catch |err| return d.giveUpWith("the page's timer", err);
                                },
                                .other => {},
                            }
                        }
                    },
                    input_tags.response => {
                        const resp = readResponse(rec.payload) catch unreachable;
                        const at = d.waiting(resp.number).?;
                        const command = d.page.in_flight.orderedRemove(at).command;
                        const answer: Answer = .{
                            .request = resp.number,
                            .command = command,
                            .outcome = resp.outcome,
                            .body = resp.body,
                        };
                        if (@hasDecl(App, "answer")) {
                            App.answer(&d.page, answer) catch |err| return d.giveUpWith("the page's answer", err);
                        }
                    },
                    else => {},
                }
            }
            return d.finish(resync);
        }

        /// Checks `bytes` as a call's input: every record readable, every event and answer
        /// well formed, every answer for a request that waits for it. Says whether it asks for
        /// a snapshot (`resync`).
        fn check(d: *Self, bytes: []const u8) InputError!bool {
            for (d.page.in_flight.items) |*w| w.seen = false;
            var resync = false;
            var r = wire.Reader.init(bytes);
            while (!r.atEnd()) {
                const rec = try r.record();
                switch (rec.tag) {
                    input_tags.events => {
                        var ev = wire.Reader.init(rec.payload);
                        while (!ev.atEnd()) _ = try readEvent(try ev.record());
                    },
                    input_tags.response => {
                        const number = (try readResponse(rec.payload)).number;
                        const at = d.waiting(number) orelse return error.UnexpectedAnswer;
                        if (d.page.in_flight.items[at].seen) return error.UnexpectedAnswer;
                        d.page.in_flight.items[at].seen = true;
                    },
                    input_tags.resync => {
                        if (rec.payload.len != 0) return error.BadResync;
                        resync = true;
                    },
                    else => if (!wire.skippable(rec.tag)) return error.UnknownRecord,
                }
            }
            return resync;
        }

        fn waiting(d: *Self, number: u32) ?usize {
            for (d.page.in_flight.items, 0..) |w, i| {
                if (w.number == number) return i;
            }
            return null;
        }

        /// Keeps the start record: the host may reuse the input buffer, so the page's `start`
        /// reads a copy.
        fn keepStart(d: *Self, payload: []const u8) !void {
            const copy = try d.page.gpa.dupe(u8, payload);
            d.page.start_bytes = copy;
            d.page.start = readStart(copy) catch unreachable;
            d.page.tree.level = d.page.start.level;
        }

        fn begin(d: *Self) void {
            d.out.clear();
            d.page.requests.clear();
            d.page.logs.clear();
            d.page.requests_this_call = 0;
        }

        /// The call's output: its log lines, its batch (a snapshot when `whole`, else the
        /// patch, if anything changed), then its requests.
        fn finish(d: *Self, whole: bool) CallResult {
            const tree = &d.page.tree;
            tree.check() catch |e| return d.giveUpWith("the page's tree", e);
            d.out.raw(d.page.logs.bytes.items) catch return d.giveUp("out of memory");
            // A patch longer than a reader takes goes as the whole tree instead.
            if (whole or !tree.patch.within(tree.limits)) {
                d.snap.clear();
                tree.takeSnapshot(&d.snap) catch return d.giveUp("out of memory");
                if (!d.snap.within(tree.limits)) return d.giveUp("the page's tree is larger than a batch");
                d.out.record(output_tags.snapshot, d.snap.bytes()) catch return d.giveUp("out of memory");
            } else if (tree.pendingPatch().len > 0) {
                d.out.record(output_tags.patch, tree.pendingPatch()) catch return d.giveUp("out of memory");
                tree.takePatch();
            }
            d.out.raw(d.page.requests.bytes.items) catch return d.giveUp("out of memory");
            return .ok;
        }

        fn giveUpWith(d: *Self, what: []const u8, e: anyerror) CallResult {
            var buf: [256]u8 = undefined;
            return d.giveUp(std.fmt.bufPrint(&buf, "{s}: {s}", .{ what, @errorName(e) }) catch what);
        }

        fn giveUp(d: *Self, why: []const u8) CallResult {
            d.phase = .gave_up;
            d.out.clear();
            var buf: [300]u8 = undefined;
            const line = std.fmt.bufPrint(&buf, "the guest gave up: {s}", .{why}) catch why;
            writeLog(&d.out, .error_output, line) catch {};
            return .gave_up;
        }
    };
}

/// The contract's one import.
const host = struct {
    extern "rweb" fn output(ptr: [*]const u8, len: usize) void;
};

/// A panic's message, as a `log` record of kind 2, then a trap (`docs/GUEST.md`,
/// section 3). Outside a call the host traps on `output` itself.
pub fn panicFn(msg: []const u8, _: ?usize) noreturn {
    var buf: [max_log_line + 16]u8 = undefined;
    var w = std.Io.Writer.fixed(&buf);
    const line = msg[0..@min(msg.len, max_log_line)];
    var tag: [5]u8 = undefined;
    var len: [5]u8 = undefined;
    w.writeAll(wire.encodeInteger(&tag, output_tags.log)) catch {};
    w.writeAll(wire.encodeInteger(&len, @intCast(line.len + 1))) catch {};
    w.writeByte(@intCast(@backingInt(LogKind.panic))) catch {};
    w.writeAll(line) catch {};
    host.output(w.buffered().ptr, w.buffered().len);
    @trap();
}

/// The module's side of the contract on WebAssembly: one page, its input buffer, and the
/// exports. On other targets (the SDK's own tests) only `Driver` is used.
pub fn Module(comptime App: type) type {
    return struct {
        const D = Driver(App);
        const gpa = std.heap.wasm_allocator;
        /// The largest input buffer handed out: the host's bound on one call's input is far
        /// below it.
        const max_input: u32 = 64 << 20;

        var driver: ?D = null;
        var buffer: []u8 = &.{};

        fn rwebAlloc(len: i32) callconv(.c) i32 {
            const n: u32 = @bitCast(len);
            if (n > max_input) return 0;
            if (n > buffer.len or buffer.len == 0) {
                gpa.free(buffer);
                buffer = &.{};
                buffer = gpa.alloc(u8, @max(n, 1024)) catch return 0;
            }
            return @bitCast(@as(u32, @intCast(@intFromPtr(buffer.ptr))));
        }

        /// The call's input, when `ptr..ptr+len` is inside the buffer `rwebAlloc` gave.
        fn inputAt(ptr: i32, len: i32) ?[]const u8 {
            const at: usize = @as(u32, @bitCast(ptr));
            const n: usize = @as(u32, @bitCast(len));
            const start = @intFromPtr(buffer.ptr);
            if (at < start or n > buffer.len or at - start > buffer.len - n) return null;
            return buffer[at - start ..][0..n];
        }

        fn call(comptime first: bool, ptr: i32, len: i32) i32 {
            if (driver == null) driver = D.init(gpa);
            const d = &driver.?;
            const outcome = if (inputAt(ptr, len)) |bytes|
                (if (first) d.start(bytes) else d.input(bytes))
            else
                d.giveUp("the host's input is not in the buffer the guest gave");
            const out = d.output();
            if (out.len > 0) host.output(out.ptr, out.len);
            return switch (outcome) {
                .ok => 0,
                .gave_up => 1,
            };
        }

        fn rwebStart(ptr: i32, len: i32) callconv(.c) i32 {
            return call(true, ptr, len);
        }

        fn rwebInput(ptr: i32, len: i32) callconv(.c) i32 {
            return call(false, ptr, len);
        }

        pub fn exportAll() void {
            @export(&rwebAlloc, .{ .name = "rweb_alloc" });
            @export(&rwebStart, .{ .name = "rweb_start" });
            @export(&rwebInput, .{ .name = "rweb_input" });
        }
    };
}

/// Exports `App` as the module's page (call it in a `comptime` block of the module's root).
pub fn exportGuest(comptime App: type) void {
    Module(App).exportAll();
}
