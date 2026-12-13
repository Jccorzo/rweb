//! Capabilities a page can ask for, and the mask that lists them on the wire.
//!
//! A page receives authority only through capability values in its signature (see the SDK's
//! `caps` module). The mask is how the server tells the browser which of them a route needs, so
//! the browser can grant the ambient ones and prompt for the elevated ones before running it.

use core::fmt;

use serde::{Deserialize, Deserializer, Serialize, Serializer, de};

/// One capability. The bit positions are part of the protocol and never change; new
/// capabilities take new bits.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[repr(u8)]
pub enum Capability {
    /// HTTP requests to the page's own origin (`https://<origin>/*`). Bit 0.
    OriginHttp = 0,
    /// The origin's own key-value store. Bit 1.
    OriginKvStore = 1,
    /// Navigating this tab or opening a new one to an `https://` URL. Bit 2.
    Navigator = 2,
    /// Reading the clipboard (elevated: the browser asks the user). Bit 3.
    ClipboardRead = 3,
    /// Writing the clipboard (elevated). Bit 4.
    ClipboardWrite = 4,
    /// Reading files the user picks (elevated). Bit 5.
    FilePickerRead = 5,
    /// HTTP requests to another named origin (elevated; the hosts are listed elsewhere). Bit 6.
    CrossOriginHttp = 6,
}

impl Capability {
    /// Every capability, in bit order.
    pub const ALL: [Capability; 7] = [
        Self::OriginHttp,
        Self::OriginKvStore,
        Self::Navigator,
        Self::ClipboardRead,
        Self::ClipboardWrite,
        Self::FilePickerRead,
        Self::CrossOriginHttp,
    ];

    /// The bit position of this capability in a [`CapabilityMask`].
    pub const fn bit(self) -> u8 {
        self as u8
    }

    /// The capability at a bit position, if one is assigned.
    pub fn from_bit(bit: u8) -> Option<Self> {
        Self::ALL.get(usize::from(bit)).copied()
    }

    /// Whether the browser must ask the user before granting it.
    pub const fn is_elevated(self) -> bool {
        matches!(
            self,
            Self::ClipboardRead
                | Self::ClipboardWrite
                | Self::FilePickerRead
                | Self::CrossOriginHttp
        )
    }

    /// The name of the SDK type that carries this capability. A page parameter whose type's
    /// last path segment is this name asks for the capability.
    pub const fn type_name(self) -> &'static str {
        match self {
            Self::OriginHttp => "OriginHttp",
            Self::OriginKvStore => "OriginKvStore",
            Self::Navigator => "Navigator",
            Self::ClipboardRead => "ClipboardRead",
            Self::ClipboardWrite => "ClipboardWrite",
            Self::FilePickerRead => "FilePickerRead",
            Self::CrossOriginHttp => "CrossOriginHttp",
        }
    }

    /// The capability whose SDK type is called `name`.
    pub fn from_type_name(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|cap| cap.type_name() == name)
    }
}

impl fmt::Display for Capability {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.type_name())
    }
}

/// A mask with a bit set that no [`Capability`] has.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct UnknownCapabilityBits(pub u32);

impl fmt::Display for UnknownCapabilityBits {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "unknown capability bits {:#x}: this browser cannot grant them",
            self.0
        )
    }
}

impl std::error::Error for UnknownCapabilityBits {}

/// A set of [`Capability`] values, one bit each. On the wire: a `u32`, little-endian in frames.
///
/// A mask read from the wire with a bit no capability has is an error
/// ([`UnknownCapabilityBits`]) rather than a silently dropped bit: a browser that does not know a
/// capability cannot grant it, and must not run a page that needs it as if it did.
#[derive(Clone, Copy, Default, PartialEq, Eq, Hash)]
pub struct CapabilityMask(u32);

impl CapabilityMask {
    /// No capabilities.
    pub const EMPTY: Self = Self(0);

    const KNOWN: u32 = (1 << Capability::ALL.len()) - 1;

    /// Reads a mask, refusing bits that no capability has.
    pub const fn from_bits(bits: u32) -> Result<Self, UnknownCapabilityBits> {
        if bits & !Self::KNOWN != 0 {
            Err(UnknownCapabilityBits(bits & !Self::KNOWN))
        } else {
            Ok(Self(bits))
        }
    }

    /// The raw bits.
    pub const fn bits(self) -> u32 {
        self.0
    }

    /// This mask plus `cap`.
    #[must_use]
    pub const fn with(self, cap: Capability) -> Self {
        Self(self.0 | (1 << cap as u8))
    }

    /// Adds `cap`.
    pub fn insert(&mut self, cap: Capability) {
        *self = self.with(cap);
    }

    /// Whether `cap` is in the mask.
    pub const fn contains(self, cap: Capability) -> bool {
        self.0 & (1 << cap as u8) != 0
    }

    /// Whether the mask is empty.
    pub const fn is_empty(self) -> bool {
        self.0 == 0
    }

    /// The capabilities in the mask, in bit order.
    pub fn iter(self) -> impl Iterator<Item = Capability> {
        Capability::ALL
            .into_iter()
            .filter(move |cap| self.contains(*cap))
    }

    /// The elevated capabilities in the mask: the ones the browser asks the user for.
    pub fn elevated(self) -> impl Iterator<Item = Capability> {
        self.iter().filter(|cap| cap.is_elevated())
    }
}

impl FromIterator<Capability> for CapabilityMask {
    fn from_iter<I: IntoIterator<Item = Capability>>(iter: I) -> Self {
        iter.into_iter().fold(Self::EMPTY, Self::with)
    }
}

impl fmt::Debug for CapabilityMask {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_set().entries(self.iter()).finish()
    }
}

impl Serialize for CapabilityMask {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_u32(self.0)
    }
}

impl<'de> Deserialize<'de> for CapabilityMask {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let bits = u32::deserialize(deserializer)?;
        Self::from_bits(bits).map_err(de::Error::custom)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bits_are_fixed() {
        let expected = [
            (Capability::OriginHttp, 0),
            (Capability::OriginKvStore, 1),
            (Capability::Navigator, 2),
            (Capability::ClipboardRead, 3),
            (Capability::ClipboardWrite, 4),
            (Capability::FilePickerRead, 5),
            (Capability::CrossOriginHttp, 6),
        ];
        for (cap, bit) in expected {
            assert_eq!(cap.bit(), bit);
            assert_eq!(Capability::from_bit(bit), Some(cap));
            assert_eq!(Capability::from_type_name(cap.type_name()), Some(cap));
        }
        assert_eq!(Capability::from_bit(7), None);
    }

    #[test]
    fn mask_set_operations() {
        let mask: CapabilityMask = [Capability::OriginHttp, Capability::ClipboardWrite]
            .into_iter()
            .collect();
        assert_eq!(mask.bits(), 0b1_0001);
        assert!(mask.contains(Capability::OriginHttp));
        assert!(!mask.contains(Capability::Navigator));
        assert_eq!(
            mask.elevated().collect::<Vec<_>>(),
            [Capability::ClipboardWrite]
        );
        assert_eq!(format!("{mask:?}"), "{OriginHttp, ClipboardWrite}");
    }

    #[test]
    fn unknown_bits_are_refused() {
        assert_eq!(
            CapabilityMask::from_bits(1 << 7),
            Err(UnknownCapabilityBits(1 << 7))
        );
        assert!(serde_json::from_str::<CapabilityMask>("128").is_err());
        let mask = CapabilityMask::from_bits(0b111_1111).unwrap();
        let json = serde_json::to_string(&mask).unwrap();
        assert_eq!(json, "127");
        assert_eq!(serde_json::from_str::<CapabilityMask>(&json).unwrap(), mask);
    }
}
