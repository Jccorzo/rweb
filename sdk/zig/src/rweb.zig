//! A small library for writing an rweb guest page in Zig: a WebAssembly module that follows
//! the guest contract (`docs/GUEST.md`) and draws in the view format (`docs/VIEW.md`), with
//! the standard library only.
//!
//! ```zig
//! const rweb = @import("rweb");
//! comptime {
//!     rweb.exportGuest(@This());
//! }
//! pub const panic = rweb.panic;
//!
//! pub fn start(page: *rweb.Page) !void {
//!     const root = try page.tree.create(.box);
//!     try page.tree.setRoot(root);
//!     const hello = try page.tree.create(.text);
//!     try page.tree.setText(hello, "hello");
//!     try page.tree.append(root, hello);
//! }
//! ```

const std = @import("std");
const builtin = @import("builtin");

pub const wire = @import("wire.zig");
pub const vocab = @import("vocab.zig");
pub const values = @import("values.zig");
pub const template = @import("template.zig");
pub const view = @import("view.zig");
pub const guest = @import("guest.zig");
pub const section = @import("section.zig");
pub const caps = @import("caps.zig");

pub const NodeId = view.NodeId;
pub const Tree = view.Tree;
pub const Page = guest.Page;
pub const Start = guest.Start;
pub const Answer = guest.Answer;
pub const Request = guest.Request;
pub const Rows = guest.Rows;
pub const Timer = guest.Timer;
pub const Capability = caps.Capability;
pub const Prop = vocab.Prop;
pub const Element = vocab.Element;

/// Gives the module the contract's exports, running `App` as its page.
pub const exportGuest = guest.exportGuest;

/// The panic handler a guest's root declares (`pub const panic = rweb.panic;`): the message
/// goes to the host as a `log` record of kind 2, then the guest traps.
pub const panic = std.debug.FullPanic(guest.panicFn);

test {
    std.testing.refAllDecls(wire);
    std.testing.refAllDecls(template);
    std.testing.refAllDecls(view);
    std.testing.refAllDecls(section);
    _ = @import("guest_test.zig");
    _ = @import("template_test.zig");
}
