//! A module's self-description (`docs/GUEST.md`, section 10): the payload of its `rweb.guest`
//! custom section, and the section added to a built module.

const std = @import("std");
const wire = @import("wire.zig");
const guest = @import("guest.zig");

/// The custom section's name.
pub const name = "rweb.guest";
/// The most bytes and routes a server reads.
pub const max_bytes = 64 << 10;
pub const max_routes = 256;
/// The largest module a host takes (`docs/GUEST.md`, section 6).
pub const max_module_bytes = 16 << 20;

const field_level: u32 = 1;
const field_route: u32 = 3;
const field_build: u32 = 5;
/// The longest `build` a server reads.
pub const max_build_bytes = 64;

/// What a module says it is.
pub const Description = struct {
    /// The view vocabulary level the module needs.
    level: u32,
    /// The route patterns it serves (each once, not empty).
    routes: []const []const u8,
    /// The identity of the app build the module belongs to, as that build's server says it
    /// (1 to `max_build_bytes` opaque bytes), or null when it belongs to none.
    build: ?[]const u8 = null,
};

pub const Error = error{ NoRoute, EmptyRoute, RouteTwice, TooManyRoutes, BuildLength, TooLarge, InvalidUtf8, OutOfMemory };

/// The section's payload: the contract level, `level`, each route, then `build` if there is
/// one.
pub fn encode(w: *wire.Writer, d: Description) Error!void {
    if (d.routes.len == 0) return error.NoRoute;
    if (d.routes.len > max_routes) return error.TooManyRoutes;
    for (d.routes, 0..) |r, i| {
        if (r.len == 0) return error.EmptyRoute;
        if (!std.unicode.utf8ValidateSlice(r)) return error.InvalidUtf8;
        for (d.routes[0..i]) |q| {
            if (std.mem.eql(u8, q, r)) return error.RouteTwice;
        }
    }
    if (d.build) |id| {
        if (id.len == 0 or id.len > max_build_bytes) return error.BuildLength;
    }
    const start = w.bytes.items.len;
    try w.integer(guest.contract);
    const o = try w.open(field_level);
    try w.integer(d.level);
    try w.close(o);
    for (d.routes) |r| try w.record(field_route, r);
    if (d.build) |id| try w.record(field_build, id);
    if (w.bytes.items.len - start > max_bytes) return error.TooLarge;
}

pub const ModuleError = error{
    /// Not a WebAssembly 1.0 module.
    NotAModule,
    /// A section runs past the end of the bytes.
    Truncated,
    /// The module already has an `rweb.guest` section.
    AlreadyDescribed,
    OutOfMemory,
};

/// `module` with a custom section `rweb.guest` holding `payload` added at its end. The
/// module's sections are walked by their headers to check it is whole and has no such section
/// yet; nothing else of it is read.
pub fn describe(gpa: std.mem.Allocator, module: []const u8, payload: []const u8) ModuleError![]u8 {
    const header = "\x00asm\x01\x00\x00\x00";
    if (module.len < header.len or !std.mem.eql(u8, module[0..header.len], header)) return error.NotAModule;
    var r = wire.Reader.init(module[header.len..]);
    while (!r.atEnd()) {
        const id = (r.take(1) catch return error.Truncated)[0];
        const len = r.integer() catch return error.Truncated;
        const body = r.take(len) catch return error.Truncated;
        if (id == 0) {
            var b = wire.Reader.init(body);
            const n = b.string() catch return error.Truncated;
            if (std.mem.eql(u8, n, name)) return error.AlreadyDescribed;
        }
    }
    var w = wire.Writer.init(gpa);
    errdefer w.deinit();
    try w.raw(module);
    try w.raw(&.{0});
    try w.integer(@intCast(wire.integerLen(name.len) + name.len + payload.len));
    try w.string(name);
    try w.raw(payload);
    return w.bytes.toOwnedSlice(gpa);
}

test "a description is the contract level, the vocabulary level and the routes" {
    var w = wire.Writer.init(std.testing.allocator);
    defer w.deinit();
    try encode(&w, .{ .level = 2, .routes = &.{"/counter"} });
    try std.testing.expectEqualSlices(u8, "\x01\x01\x01\x02\x03\x08/counter", w.bytes.items);
    try std.testing.expectError(error.RouteTwice, encode(&w, .{ .level = 2, .routes = &.{ "/a", "/a" } }));
    try std.testing.expectError(error.NoRoute, encode(&w, .{ .level = 2, .routes = &.{} }));
}

test "a build identity comes last, 1 to 64 bytes" {
    var w = wire.Writer.init(std.testing.allocator);
    defer w.deinit();
    try encode(&w, .{ .level = 2, .routes = &.{"/a"}, .build = "\xaa\xbb" });
    try std.testing.expectEqualSlices(u8, "\x01\x01\x01\x02\x03\x02/a\x05\x02\xaa\xbb", w.bytes.items);
    const long: [max_build_bytes + 1]u8 = @splat(1);
    try encode(&w, .{ .level = 2, .routes = &.{"/a"}, .build = long[1..] });
    try std.testing.expectError(error.BuildLength, encode(&w, .{ .level = 2, .routes = &.{"/a"}, .build = &long }));
    try std.testing.expectError(error.BuildLength, encode(&w, .{ .level = 2, .routes = &.{"/a"}, .build = "" }));
}

test "the section goes at the end of a whole module, once" {
    const gpa = std.testing.allocator;
    const empty = "\x00asm\x01\x00\x00\x00";
    const described = try describe(gpa, empty, "\x01");
    defer gpa.free(described);
    try std.testing.expectEqualSlices(u8, empty ++ "\x00\x0c\x0arweb.guest\x01", described);
    try std.testing.expectError(error.AlreadyDescribed, describe(gpa, described, "\x01"));
    try std.testing.expectError(error.Truncated, describe(gpa, empty ++ "\x01\x05", ""));
    try std.testing.expectError(error.NotAModule, describe(gpa, "\x00asm", ""));
}
