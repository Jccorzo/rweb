//! The Zig SDK's build: the `rweb` module a guest imports, its tests, its generated tables,
//! and the tool that writes a built module's self-description.
//!
//!     zig build test     the SDK's tests and the shared conformance vectors
//!     zig build vocab    writes src/vocab.zig again from crates/rweb-view/vocabulary.json
//!     zig build check    fails when src/vocab.zig is stale
//!
//! A guest's own build calls `addGuest` (see `examples/zig-guest/build.zig`).

const std = @import("std");

/// The WebAssembly features a guest may use (`docs/GUEST.md`, section 1): WebAssembly 1.0 with
/// mutable globals, and sign extension, saturating float-to-int conversion, bulk memory,
/// multiple values and reference types. Nothing else, whatever the compiler's default.
pub const guest_cpu_features = .{
    .bulk_memory,
    .multivalue,
    .mutable_globals,
    .nontrapping_fptoint,
    .reference_types,
    .sign_ext,
};

/// The target every guest is compiled for: 32-bit WebAssembly, no operating system, the
/// MVP processor with exactly the contract's features added.
pub fn guestTarget(b: *std.Build) std.Build.ResolvedTarget {
    return b.resolveTargetQuery(.{
        .cpu_arch = .wasm32,
        .os_tag = .freestanding,
        .cpu_model = .{ .explicit = &std.Target.wasm.cpu.mvp },
        .cpu_features_add = std.Target.wasm.featureSet(&guest_cpu_features),
    });
}

pub const GuestOptions = struct {
    /// The module's name (its file is `<name>.wasm`).
    name: []const u8,
    /// The page's source.
    root_source_file: std.Build.LazyPath,
    /// The view vocabulary level the page needs.
    level: u32,
    /// The route patterns the page serves.
    routes: []const []const u8,
    /// The identity of the app build the module belongs to, in hexadecimal, for a server whose
    /// page asks for one (`docs/GUEST.md`, section 10). A page of an app whose own source does
    /// not include the guest's is registered without one, and the module names none.
    app_build: ?[]const u8 = null,
    /// Safety checks stay on by default: a bug in the page or the SDK (an index past an end,
    /// an overflow) then traps with its message in the page's console, where `.ReleaseSmall`
    /// would go on with undefined behaviour.
    optimize: std.builtin.OptimizeMode = .ReleaseSafe,
};

/// A guest module built from `options.root_source_file` with the SDK as `rweb`, and its
/// self-description written into it: the returned path is the finished module.
pub fn addGuest(b: *std.Build, sdk: *std.Build.Dependency, options: GuestOptions) std.Build.LazyPath {
    const exe = b.addExecutable(.{
        .name = options.name,
        .root_module = b.createModule(.{
            .root_source_file = options.root_source_file,
            .target = guestTarget(b),
            .optimize = options.optimize,
            .strip = true,
            .single_threaded = true,
            .imports = &.{.{ .name = "rweb", .module = sdk.module("rweb") }},
        }),
        // Zig's own linker exports exactly the `export`ed functions and the memory (the
        // system linker would export the stack pointer too).
        .use_lld = false,
    });
    exe.entry = .disabled;
    exe.rdynamic = true;
    const describe = b.addRunArtifact(sdk.artifact("rweb-describe"));
    describe.addArtifactArg(exe);
    const out = describe.addOutputFileArg(b.fmt("{s}.wasm", .{options.name}));
    describe.addArg(b.fmt("{d}", .{options.level}));
    describe.addArg(options.app_build orelse "-");
    describe.addArgs(options.routes);
    return out;
}

/// Steps for a guest whose built module is committed at `committed` (relative to the
/// guest's build root): `update` writes the freshly built module there, `check` fails when
/// the committed one is not exactly what the source builds.
pub fn addCommitted(b: *std.Build, sdk: *std.Build.Dependency, built: std.Build.LazyPath, committed: []const u8) void {
    const update = b.addUpdateSourceFiles();
    update.addCopyFileToSource(built, committed);
    b.step("update", b.fmt("Write the built module to {s}", .{committed})).dependOn(&update.step);
    const check = b.addRunArtifact(sdk.artifact("rweb-stale"));
    check.addFileArg(built);
    check.addFileArg(b.path(committed));
    check.addArg("run `zig build update` and commit it");
    check.has_side_effects = true;
    b.step("check", b.fmt("Fail when {s} is not what the source builds", .{committed})).dependOn(&check.step);
}

pub fn build(b: *std.Build) void {
    const optimize = b.standardOptimizeOption(.{});
    const host = b.graph.host;

    const rweb = b.addModule("rweb", .{
        .root_source_file = b.path("src/rweb.zig"),
    });

    const describe = b.addExecutable(.{
        .name = "rweb-describe",
        .root_module = b.createModule(.{
            .root_source_file = b.path("tools/describe.zig"),
            .target = host,
            .optimize = .ReleaseSafe,
            .imports = &.{.{ .name = "rweb", .module = rweb }},
        }),
    });
    b.installArtifact(describe);
    b.installArtifact(b.addExecutable(.{
        .name = "rweb-stale",
        .root_module = b.createModule(.{
            .root_source_file = b.path("tools/stale.zig"),
            .target = host,
            .optimize = .ReleaseSafe,
        }),
    }));

    // The tables, generated from the vocabulary file.
    const vocab_tool = b.addExecutable(.{
        .name = "vocab",
        .root_module = b.createModule(.{
            .root_source_file = b.path("tools/vocab.zig"),
            .target = host,
            .optimize = .ReleaseSafe,
        }),
    });
    const vocabulary = b.path("../../crates/rweb-view/vocabulary.json");
    const write = b.addRunArtifact(vocab_tool);
    write.addFileArg(vocabulary);
    const generated = write.addOutputFileArg("vocab.zig");
    const update = b.addUpdateSourceFiles();
    update.addCopyFileToSource(generated, "src/vocab.zig");
    b.step("vocab", "Write src/vocab.zig from the vocabulary file").dependOn(&update.step);
    const check = b.addRunArtifact(vocab_tool);
    check.addFileArg(vocabulary);
    check.addFileArg(b.path("src/vocab.zig"));
    check.addArg("--check");
    check.has_side_effects = true;
    b.step("check", "Fail when src/vocab.zig is stale").dependOn(&check.step);

    // Tests: the SDK's own, natively, and the shared conformance vectors, read in their folder.
    const unit = b.addTest(.{ .root_module = b.createModule(.{
        .root_source_file = b.path("src/rweb.zig"),
        .target = host,
        .optimize = optimize,
    }) });
    const vectors = b.addTest(.{ .root_module = b.createModule(.{
        .root_source_file = b.path("tests/vectors.zig"),
        .target = host,
        .optimize = optimize,
        .imports = &.{.{ .name = "rweb", .module = rweb }},
    }) });
    const run_vectors = b.addRunArtifact(vectors);
    run_vectors.setCwd(b.path("../../crates/rweb-view/vectors"));
    // The build does not see which files they read, so it runs them each time.
    run_vectors.has_side_effects = true;
    const test_step = b.step("test", "Run the SDK's tests and the conformance vectors");
    test_step.dependOn(&b.addRunArtifact(unit).step);
    test_step.dependOn(&run_vectors.step);
}
