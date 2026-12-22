//! The Zig counter page's build:
//!
//!     zig build          builds zig-out/counter.wasm, its self-description written in
//!     zig build update   writes it to counter.wasm, the module the example serves
//!     zig build check    fails when counter.wasm is not what page/counter.zig builds

const std = @import("std");
const rweb = @import("rweb");

pub fn build(b: *std.Build) void {
    const sdk = b.dependency("rweb", .{});
    const module = rweb.addGuest(b, sdk, .{
        .name = "counter",
        .root_source_file = b.path("page/counter.zig"),
        // The page's requests are commands of vocabulary level 2.
        .level = 2,
        .routes = &.{"/counter"},
    });
    b.getInstallStep().dependOn(&b.addInstallFile(module, "counter.wasm").step);
    rweb.addCommitted(b, sdk, module, "counter.wasm");
}
