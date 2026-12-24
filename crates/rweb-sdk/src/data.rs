//! A page's data: what a document page or a 3D scene page renders, as it travels in a frame
//! stream to a client that draws such pages from data (`docs/PROTOCOL.md`).
//!
//! A document page returns a [`Document`] and a scene page a [`Scene3dDesc`]; neither does
//! anything else a reader could observe, so the server renders the page natively from its
//! loader's props and sends the value, and the client draws it without the page's code. The
//! value travels as its postcard bytes (the encoding the protocol already uses for Rust values),
//! zstd-compressed in a `DOCUMENT_ZSTD` or `SCENE_ZSTD` frame. The two payloads are versioned
//! with the protocol; they are not part of the view format's vocabulary.
//!
//! [`PageData::encode`] and [`PageData::decode`] are the one definition of that encoding: the
//! server writes it, the client runtime reads it, under [`PageData::DECODE_LIMITS`]. Each value
//! also has a form that any language can write, which has a version of its own:
//! [`doc::content`](crate::doc::content) and [`scene::wire`](crate::scene::wire).

use core::fmt;

pub use rweb_protocol::http::DataKind;

use crate::doc::Document;
use crate::rpc::DecodeLimits;
use crate::scene::Scene3dDesc;

/// What a document page or a scene page rendered.
#[derive(Clone, Debug, PartialEq)]
pub enum PageData {
    /// A document page's document.
    Document(Document),
    /// A scene page's scene description.
    Scene(Box<Scene3dDesc>),
}

/// Why a page's data could not be encoded or decoded.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DataError {
    /// The value could not be encoded.
    Encode(String),
    /// The bytes are not a value of the kind, or break the decode limits.
    Decode {
        /// The kind the frame said.
        kind: DataKind,
        /// What was wrong.
        message: String,
    },
}

impl fmt::Display for DataError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Encode(m) => write!(f, "the page's data could not be encoded: {m}"),
            Self::Decode { kind, message } => {
                write!(f, "the page's {} does not decode: {message}", kind.token())
            }
        }
    }
}

impl std::error::Error for DataError {}

impl PageData {
    /// The bounds a client decodes a page's data under: nesting a document or scene needs
    /// (lists and quotes inside each other, each a few levels of the encoding), and at most one
    /// value per byte of the largest frame the protocol allows.
    pub const DECODE_LIMITS: DecodeLimits = DecodeLimits {
        max_depth: 192,
        max_values: rweb_protocol::frame::MAX_FRAME_BYTES as u64,
    };

    /// Its kind.
    pub fn kind(&self) -> DataKind {
        match self {
            Self::Document(_) => DataKind::Document,
            Self::Scene(_) => DataKind::Scene,
        }
    }

    /// Its postcard bytes (the payload of its frame, before compression).
    pub fn encode(&self) -> Result<Vec<u8>, DataError> {
        match self {
            Self::Document(d) => postcard::to_allocvec(d),
            Self::Scene(s) => postcard::to_allocvec(&**s),
        }
        .map_err(|e| DataError::Encode(e.to_string()))
    }

    /// Reads a value of `kind` from all of `bytes`, under [`PageData::DECODE_LIMITS`].
    pub fn decode(kind: DataKind, bytes: &[u8]) -> Result<Self, DataError> {
        Self::decode_with(kind, bytes, Self::DECODE_LIMITS)
    }

    /// Reads a value of `kind` from all of `bytes`, under `limits`.
    pub fn decode_with(
        kind: DataKind,
        bytes: &[u8],
        limits: DecodeLimits,
    ) -> Result<Self, DataError> {
        let error = |message| DataError::Decode { kind, message };
        Ok(match kind {
            DataKind::Document => {
                Self::Document(crate::limited::from_postcard(bytes, limits).map_err(error)?)
            }
            DataKind::Scene => Self::Scene(Box::new(
                crate::limited::from_postcard(bytes, limits).map_err(error)?,
            )),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::doc::{DocBlock, ListBlock};

    #[test]
    fn data_round_trips_through_its_encoding() {
        let doc = PageData::Document(
            Document::new()
                .title("Orders")
                .block(DocBlock::heading(1, "Orders"))
                .block(DocBlock::text("Three open.")),
        );
        let scene = PageData::Scene(Box::new(Scene3dDesc::new(
            crate::scene::Camera3d::perspective(45.0),
        )));
        for data in [doc, scene] {
            let bytes = data.encode().unwrap();
            assert_eq!(PageData::decode(data.kind(), &bytes).unwrap(), data);
        }
    }

    #[test]
    fn hostile_bytes_are_errors() {
        let doc = PageData::Document(Document::new().block(DocBlock::text("x")))
            .encode()
            .unwrap();
        // The wrong kind, a truncation, trailing garbage: errors, never panics.
        assert!(PageData::decode(DataKind::Scene, &doc).is_err());
        for cut in 0..doc.len() {
            assert!(PageData::decode(DataKind::Document, &doc[..cut]).is_err());
        }
        let mut long = doc.clone();
        long.push(0);
        assert!(PageData::decode(DataKind::Document, &long).is_err());
        // A document nested deeper than the limits fails cleanly.
        let mut block = DocBlock::text("deep");
        for _ in 0..200 {
            block = DocBlock::Quote(vec![block]);
        }
        let deep = PageData::Document(Document::new().block(block))
            .encode()
            .unwrap();
        let err = PageData::decode(DataKind::Document, &deep).unwrap_err();
        assert!(matches!(err, DataError::Decode { .. }), "{err}");
        // A list a few levels deep is well within them.
        let mut item = DocBlock::text("item");
        for _ in 0..12 {
            item = DocBlock::List(ListBlock {
                items: vec![vec![item]],
                ..ListBlock::default()
            });
        }
        let nested = PageData::Document(Document::new().block(item));
        let bytes = nested.encode().unwrap();
        assert_eq!(
            PageData::decode(DataKind::Document, &bytes).unwrap(),
            nested
        );
    }
}
