//! The value types of properties (`docs/VIEW.md`, section 2, property records and values) that
//! are not plain Zig types: a length, a color, a URL, and the bytes of a value of a type this SDK
//! has no encoder for.

/// A length: a unit and a finite number that is not negative (nor negative zero).
pub fn Length(comptime Unit: type) type {
    return struct {
        unit: Unit,
        value: f32,
    };
}

/// A color: red, green, blue and alpha (255 is opaque).
pub const Color = struct {
    r: u8,
    g: u8,
    b: u8,
    a: u8 = 255,

    /// `0xRRGGBB`, opaque.
    pub fn rgb(hex: u24) Color {
        return .{ .r = @truncate(hex >> 16), .g = @truncate(hex >> 8), .b = @truncate(hex) };
    }
};

/// A URL a page leads to or loads, exactly as it is written: relative, or of a scheme of the
/// vocabulary's list, with every character a URL cannot hold percent-encoded (`view.checkUrl`).
pub const Url = struct {
    text: []const u8,
};

/// The bytes of a value whose type the vocabulary names but this SDK does not know, written
/// as given. Regenerating the tables from a newer vocabulary gives such a property this type
/// until the SDK learns to encode it.
pub const Raw = struct {
    bytes: []const u8,
};
