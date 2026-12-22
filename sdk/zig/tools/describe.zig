//! Writes a built guest module's self-description (`docs/GUEST.md`, section 10) into it:
//!
//!     rweb-describe <module.wasm> <out.wasm> <level> <route>...
//!
//! The output is the module with a custom section `rweb.guest` added at its end, holding the
//! contract level, the vocabulary level `level` and the routes, encoded by the SDK. A module
//! that already has the section, or is not whole, is refused. The output is written whole (a
//! temporary file, then a rename).

const std = @import("std");
const rweb = @import("rweb");

pub fn main(init: std.process.Init) !void {
    const arena = init.arena.allocator();
    const io = init.io;
    const args = try init.minimal.args.toSlice(arena);
    if (args.len < 5) {
        std.debug.print("usage: rweb-describe <module.wasm> <out.wasm> <level> <route>...\n", .{});
        std.process.exit(2);
    }
    const level = std.fmt.parseInt(u32, args[3], 10) catch {
        std.debug.print("rweb-describe: the level `{s}` is not a number\n", .{args[3]});
        std.process.exit(2);
    };
    const cwd = std.Io.Dir.cwd();
    const module = try cwd.readFileAlloc(io, args[1], arena, .limited(rweb.section.max_module_bytes));
    var payload = rweb.wire.Writer.init(arena);
    rweb.section.encode(&payload, .{ .level = level, .routes = args[4..] }) catch |e| {
        std.debug.print("rweb-describe: {s}\n", .{@errorName(e)});
        std.process.exit(1);
    };
    const described = rweb.section.describe(arena, module, payload.bytes.items) catch |e| {
        std.debug.print("rweb-describe: {s}: {s}\n", .{ args[1], @errorName(e) });
        std.process.exit(1);
    };
    const tmp = try std.fmt.allocPrint(arena, "{s}.tmp", .{args[2]});
    try cwd.writeFile(io, .{ .sub_path = tmp, .data = described });
    try cwd.rename(tmp, cwd, args[2], io);
}
