//! Fails when a committed file differs from a freshly built one:
//!
//!     rweb-stale <fresh> <committed> <how to update>
//!
//! Used by a guest's `check` step, so a committed module that its source no longer builds
//! is found.

const std = @import("std");

pub fn main(init: std.process.Init) !void {
    const arena = init.arena.allocator();
    const io = init.io;
    const args = try init.minimal.args.toSlice(arena);
    if (args.len != 4) {
        std.debug.print("usage: rweb-stale <fresh> <committed> <how to update>\n", .{});
        std.process.exit(2);
    }
    const cwd = std.Io.Dir.cwd();
    const limit: std.Io.Limit = .limited(64 << 20);
    const fresh = try cwd.readFileAlloc(io, args[1], arena, limit);
    const committed = cwd.readFileAlloc(io, args[2], arena, limit) catch |e| switch (e) {
        error.FileNotFound => {
            std.debug.print("{s} is missing: {s}\n", .{ args[2], args[3] });
            std.process.exit(1);
        },
        else => return e,
    };
    if (!std.mem.eql(u8, fresh, committed)) {
        std.debug.print("{s} is stale: {s}\n", .{ args[2], args[3] });
        std.process.exit(1);
    }
}
