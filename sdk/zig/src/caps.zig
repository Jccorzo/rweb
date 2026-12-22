//! The capabilities a page can be granted, by their bit numbers (`docs/GUEST.md`, section 2,
//! the start record's `grants`; `docs/PROTOCOL.md`). The names are the vocabulary's, so the
//! generated command table can name the capability each command needs.

/// A capability, by its bit number.
pub const Capability = enum(u6) {
    OriginHttp = 0,
    OriginKvStore = 1,
    Navigator = 2,
    ClipboardRead = 3,
    ClipboardWrite = 4,
    FilePickerRead = 5,
    CrossOriginHttp = 6,
};

/// The capabilities a page was granted: a set of bit numbers. A bit number this SDK does not
/// know (64 or more) is not kept.
pub const Grants = struct {
    bits: u64 = 0,

    pub fn has(g: Grants, c: Capability) bool {
        return g.bits & (@as(u64, 1) << @backingInt(c)) != 0;
    }

    /// Adds bit number `bit`.
    pub fn add(g: *Grants, bit: u32) void {
        if (bit < 64) g.bits |= @as(u64, 1) << @intCast(bit);
    }
};
