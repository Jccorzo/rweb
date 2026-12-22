//! The format's integers and records (`docs/VIEW.md`, section 2): an unsigned 32-bit integer is
//! LEB128 with exactly one accepted encoding, and a record is a tag, a length and that many
//! bytes of payload. `Reader` reads hostile bytes: every length is checked against the bytes
//! that remain before it is used, and every failure is an error, never a guess. `Writer`
//! appends records to a growing buffer.

const std = @import("std");

/// Why bytes could not be read.
pub const Error = error{
    /// The bytes end where another byte is needed.
    UnexpectedEnd,
    /// An integer in a longer form than it needs (`0x80 0x00`).
    OverlongInteger,
    /// An integer past 32 bits, or of more than five bytes.
    IntegerTooLarge,
    /// A record's length runs past the end of the bytes.
    LengthPastEnd,
    /// Bytes left after the last field of a payload of fixed shape.
    TrailingBytes,
    /// A text that is not UTF-8.
    InvalidUtf8,
};

/// Whether a reader that does not know `tag` may skip its record (odd) or must refuse (even).
pub fn skippable(tag: u32) bool {
    return tag & 1 == 1;
}

/// A record: its tag and its payload.
pub const Record = struct {
    tag: u32,
    payload: []const u8,
};

/// Reads integers, strings and records from `bytes`, front to back.
pub const Reader = struct {
    bytes: []const u8,
    pos: usize = 0,

    pub fn init(bytes: []const u8) Reader {
        return .{ .bytes = bytes };
    }

    /// Whether every byte was read.
    pub fn atEnd(r: *const Reader) bool {
        return r.pos == r.bytes.len;
    }

    /// The bytes not read yet.
    pub fn remaining(r: *const Reader) usize {
        return r.bytes.len - r.pos;
    }

    /// One unsigned 32-bit integer in its one accepted encoding.
    pub fn integer(r: *Reader) Error!u32 {
        var value: u32 = 0;
        var i: usize = 0;
        while (true) : (i += 1) {
            if (r.pos >= r.bytes.len) return error.UnexpectedEnd;
            const b = r.bytes[r.pos];
            r.pos += 1;
            if (i == 4) {
                // The fifth byte holds bits 28 to 31 and ends the integer.
                if (b > 0x0f) return error.IntegerTooLarge;
                if (b == 0) return error.OverlongInteger;
                return value | (@as(u32, b) << 28);
            }
            value |= @as(u32, b & 0x7f) << @intCast(7 * i);
            if (b & 0x80 == 0) {
                if (b == 0 and i > 0) return error.OverlongInteger;
                return value;
            }
        }
    }

    /// The next `n` bytes.
    pub fn take(r: *Reader, n: usize) Error![]const u8 {
        if (n > r.remaining()) return error.UnexpectedEnd;
        const out = r.bytes[r.pos..][0..n];
        r.pos += n;
        return out;
    }

    /// Every byte not read yet.
    pub fn rest(r: *Reader) []const u8 {
        const out = r.bytes[r.pos..];
        r.pos = r.bytes.len;
        return out;
    }

    /// A string: an integer length, then that many bytes of UTF-8.
    pub fn string(r: *Reader) Error![]const u8 {
        const len = try r.integer();
        if (len > r.remaining()) return error.LengthPastEnd;
        const s = try r.take(len);
        if (!std.unicode.utf8ValidateSlice(s)) return error.InvalidUtf8;
        return s;
    }

    /// The next record: a tag, a length at most the bytes left, and the payload.
    pub fn record(r: *Reader) Error!Record {
        const tag = try r.integer();
        const len = try r.integer();
        if (len > r.remaining()) return error.LengthPastEnd;
        return .{ .tag = tag, .payload = try r.take(len) };
    }

    /// Fails unless every byte was read.
    pub fn end(r: *const Reader) Error!void {
        if (!r.atEnd()) return error.TrailingBytes;
    }
};

/// `bytes` as UTF-8, or `InvalidUtf8`.
pub fn utf8(bytes: []const u8) Error![]const u8 {
    if (!std.unicode.utf8ValidateSlice(bytes)) return error.InvalidUtf8;
    return bytes;
}

/// The number of bytes `value` takes as an integer.
pub fn integerLen(value: u32) usize {
    var v = value;
    var n: usize = 1;
    while (v >= 0x80) : (v >>= 7) n += 1;
    return n;
}

/// Appends records and their parts to a buffer the writer owns.
pub const Writer = struct {
    gpa: std.mem.Allocator,
    bytes: std.ArrayList(u8) = .empty,

    pub fn init(gpa: std.mem.Allocator) Writer {
        return .{ .gpa = gpa };
    }

    pub fn deinit(w: *Writer) void {
        w.bytes.deinit(w.gpa);
    }

    /// Forgets what was written, keeping the buffer.
    pub fn clear(w: *Writer) void {
        w.bytes.clearRetainingCapacity();
    }

    pub fn integer(w: *Writer, value: u32) error{OutOfMemory}!void {
        var buf: [5]u8 = undefined;
        try w.bytes.appendSlice(w.gpa, encodeInteger(&buf, value));
    }

    pub fn raw(w: *Writer, bytes: []const u8) error{OutOfMemory}!void {
        try w.bytes.appendSlice(w.gpa, bytes);
    }

    /// A string: its length, then its bytes.
    pub fn string(w: *Writer, s: []const u8) error{OutOfMemory}!void {
        try w.integer(@intCast(s.len));
        try w.raw(s);
    }

    /// A whole record.
    pub fn record(w: *Writer, tag: u32, payload: []const u8) error{OutOfMemory}!void {
        try w.integer(tag);
        try w.integer(@intCast(payload.len));
        try w.raw(payload);
    }

    /// Starts a record whose payload is written next; `close` writes its length.
    pub fn open(w: *Writer, tag: u32) error{OutOfMemory}!Open {
        try w.integer(tag);
        return .{ .start = w.bytes.items.len };
    }

    /// Ends the record `o` started: its length goes in front of its payload.
    pub fn close(w: *Writer, o: Open) error{OutOfMemory}!void {
        const len = w.bytes.items.len - o.start;
        var buf: [5]u8 = undefined;
        try w.bytes.insertSlice(w.gpa, o.start, encodeInteger(&buf, @intCast(len)));
    }

    pub const Open = struct { start: usize };
};

/// `value` as an integer, in `buf`.
pub fn encodeInteger(buf: *[5]u8, value: u32) []const u8 {
    var v = value;
    var i: usize = 0;
    while (true) {
        const b: u8 = @intCast(v & 0x7f);
        v >>= 7;
        if (v == 0) {
            buf[i] = b;
            return buf[0 .. i + 1];
        }
        buf[i] = b | 0x80;
        i += 1;
    }
}

test "integers have one accepted encoding" {
    const ok = [_]struct { []const u8, u32 }{
        .{ "\x00", 0 },
        .{ "\x7f", 127 },
        .{ "\x80\x01", 128 },
        .{ "\xac\x02", 300 },
        .{ "\xff\xff\xff\xff\x0f", 0xffff_ffff },
    };
    for (ok) |c| {
        var r = Reader.init(c[0]);
        try std.testing.expectEqual(c[1], try r.integer());
        try std.testing.expect(r.atEnd());
        var buf: [5]u8 = undefined;
        try std.testing.expectEqualSlices(u8, c[0], encodeInteger(&buf, c[1]));
        try std.testing.expectEqual(c[0].len, integerLen(c[1]));
    }
    const bad = [_]struct { []const u8, Error }{
        .{ "\x80\x00", error.OverlongInteger },
        .{ "\xff\xff\xff\xff\x1f", error.IntegerTooLarge },
        .{ "\x80\x80\x80\x80\x00", error.OverlongInteger },
        .{ "\x80", error.UnexpectedEnd },
        .{ "", error.UnexpectedEnd },
    };
    for (bad) |c| {
        var r = Reader.init(c[0]);
        try std.testing.expectError(c[1], r.integer());
    }
}

test "a record's length is checked against the bytes left" {
    var r = Reader.init("\x02\x05abc");
    try std.testing.expectError(error.LengthPastEnd, r.record());
    var s = Reader.init("\x03ab");
    try std.testing.expectError(error.LengthPastEnd, s.string());
    var u = Reader.init("\x01\xff");
    try std.testing.expectError(error.InvalidUtf8, u.string());
}

test "an open record gets its length when it closes" {
    var w = Writer.init(std.testing.allocator);
    defer w.deinit();
    const o = try w.open(6);
    const filler: [200]u8 = @splat(0xaa);
    try w.raw(&filler);
    try w.close(o);
    try std.testing.expectEqualSlices(u8, "\x06\xc8\x01", w.bytes.items[0..3]);
    try std.testing.expectEqual(@as(usize, 203), w.bytes.items.len);
}
