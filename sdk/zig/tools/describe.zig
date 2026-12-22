//! Writes a built guest module's self-description (`docs/GUEST.md`, section 10) into it:
//!
//!     rweb-describe <module.wasm> <out.wasm> <level> <build> <route>...
//!
//! The output is the module with a custom section `rweb.guest` added at its end, holding the
//! contract level, the vocabulary level `level`, the routes and, unless `build` is `-`, the
//! build identity it gives in hexadecimal, encoded by the SDK. A module
//! that already has the section, or is not whole, is refused. The output is written whole (a
//! temporary file, then a rename).

const std = @import("std");
const rweb = @import("rweb");

pub fn main(init: std.process.Init) !void {
    const arena = init.arena.allocator();
    const io = init.io;
    const args = try init.minimal.args.toSlice(arena);
    if (args.len < 6) {
        std.debug.print("usage: rweb-describe <module.wasm> <out.wasm> <level> <build> <route>...\n", .{});
        std.process.exit(2);
    }
    const level = std.fmt.parseInt(u32, args[3], 10) catch {
        std.debug.print("rweb-describe: the level `{s}` is not a number\n", .{args[3]});
        std.process.exit(2);
    };
    var id: [rweb.section.max_build_bytes]u8 = undefined;
    const app_build: ?[]const u8 = if (std.mem.eql(u8, args[4], "-")) null else std.fmt.hexToBytes(&id, args[4]) catch {
        std.debug.print("rweb-describe: the build identity `{s}` is not 1 to {d} bytes in hexadecimal\n", .{ args[4], id.len });
        std.process.exit(2);
    };
    const cwd = std.Io.Dir.cwd();
    const module = try cwd.readFileAlloc(io, args[1], arena, .limited(rweb.section.max_module_bytes));
    var payload = rweb.wire.Writer.init(arena);
    rweb.section.encode(&payload, .{ .level = level, .routes = args[5..], .build = app_build }) catch |e| {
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
