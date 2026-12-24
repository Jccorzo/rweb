//! A content page in parts (`docs/SERVER.md`): what a page that returns a document sends to a
//! client that reads the elements of a text.
//!
//! Its document goes as a view tree ([`rweb::doc::content`]), cut between two blocks: the first
//! part is as many blocks as fit in the first flight, so it is on screen before the client could
//! have asked for more. The part after it holds about [`PART_BYTES`], and each one after that twice
//! as many as the one before, up to [`MAX_PART_BYTES`]: each is compressed by itself, which costs
//! less the larger it is, and the more of the page a reader has the longer the next part may take.
//! A part is made when the connection takes it, so the first is on its way before the rest is
//! compressed.
//!
//! A client that does not say it reads those elements gets the document's value in
//! one frame, as it always did, and so does every client when the document is past what a reader
//! takes as a view ([`rweb_view::Limits::CONTENT`]).

use rweb::doc::content::Content;
use rweb_protocol::frame::Frame;
use rweb_protocol::http::Payloads;
use rweb_view::Element;

use crate::first_frame::{FIRST_FLIGHT_BUDGET, bounded, compress};

/// The most bytes the first part's payload takes, compressed: the first flight, less room for
/// the answer's headers and the frames before it. A single block that takes more goes alone.
pub const FIRST_PART_BYTES: usize = FIRST_FLIGHT_BUDGET - 1024;

/// About how many bytes the second part is, before it is compressed: it ends with the block that
/// reaches them. Each part after it is about twice the one before, up to [`MAX_PART_BYTES`].
pub const PART_BYTES: usize = 64 * 1024;

/// About how many bytes a part is at most, before it is compressed.
pub const MAX_PART_BYTES: usize = 256 * 1024;

/// How a client takes a document page's document.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Takes {
    /// As its value, in one frame.
    Value,
    /// As a view tree, in parts.
    View,
}

impl Takes {
    /// What a client that reads the view vocabulary up to `level` does (0 for one that did not
    /// say).
    pub(crate) fn at(level: u32) -> Self {
        if level >= Element::Article.level() {
            Self::View
        } else {
            Self::Value
        }
    }
}

/// Which part of a content page goes next.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Next {
    /// The blocks from this one on.
    Blocks(usize),
    /// That this was all of it.
    End,
    /// Nothing: it was said.
    Nothing,
}

/// The parts of a content page after its first.
#[derive(Debug)]
pub(crate) struct Parts {
    content: Content,
    next: Next,
    /// About how many bytes the next part is.
    bytes: usize,
    payloads: Payloads,
    zstd_level: i32,
}

impl Parts {
    /// The first part of `content`, in a frame as `payloads` says (compressed at `zstd_level`, or
    /// plain), its size before that, and the parts after it.
    pub(crate) fn first(
        content: Content,
        payloads: Payloads,
        zstd_level: i32,
    ) -> Result<(Frame, usize, Self), String> {
        let (blocks, compressed) = first_part(&content, zstd_level)?;
        let raw = content.first(blocks);
        let len = raw.len();
        let frame = match payloads {
            Payloads::Zstd => Frame::Content(compressed),
            // What compresses it is the answer's content coding, to about the same.
            Payloads::Plain => Frame::ContentPlain(raw.to_vec()),
        };
        let mut parts = Self {
            content,
            next: Next::End,
            bytes: PART_BYTES,
            payloads,
            zstd_level,
        };
        parts.sent(blocks);
        Ok((frame, len, parts))
    }

    /// The blocks before `to` went.
    fn sent(&mut self, to: usize) {
        self.next = if to < self.content.blocks() {
            Next::Blocks(to)
        } else {
            Next::End
        };
    }

    /// Whether all the blocks went, and it is only left to say so.
    pub(crate) fn at_end(&self) -> bool {
        self.next == Next::End
    }

    /// The next frame, or `None` after the last.
    pub(crate) fn next(&mut self) -> Result<Option<Frame>, String> {
        let from = match self.next {
            Next::Blocks(from) => from,
            Next::End => {
                self.next = Next::Nothing;
                return Ok(Some(Frame::ContentEnd));
            }
            Next::Nothing => return Ok(None),
        };
        let to = from + self.content.blocks_of(from, self.bytes).max(1);
        self.bytes = (2 * self.bytes).min(MAX_PART_BYTES);
        let raw = self.content.more(from, to);
        let frame = match self.payloads {
            Payloads::Zstd => Frame::Content(compress(raw, self.zstd_level)?),
            Payloads::Plain => {
                bounded(raw)?;
                Frame::ContentPlain(raw.to_vec())
            }
        };
        self.sent(to);
        Ok(Some(frame))
    }
}

/// How many blocks of `content` go first, and their payload compressed: about as many as fit in
/// [`FIRST_PART_BYTES`], at least one when there is one. How well a text compresses is only known
/// by doing it, so it is done to a guess, and to a smaller one by what that came to.
fn first_part(
    content: &Content,
    zstd_level: i32,
) -> Result<(usize, rweb_protocol::frame::Compressed), String> {
    let mut blocks = content.blocks_of(0, 3 * FIRST_PART_BYTES);
    loop {
        let raw = content.first(blocks);
        let compressed = compress(raw, zstd_level)?;
        if compressed.bytes.len() <= FIRST_PART_BYTES || blocks <= 1 {
            return Ok((blocks, compressed));
        }
        let fits = raw.len() * FIRST_PART_BYTES / compressed.bytes.len();
        // Up to the block that would pass it, and always fewer than before.
        blocks = content
            .blocks_of(0, fits)
            .saturating_sub(1)
            .clamp(1, blocks - 1);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rweb::doc::{DocBlock, Document};
    use rweb_protocol::http::{MEDIA_FRAME, accept_level, asked_level};

    /// A text that does not compress to much less: `n` paragraphs of digits.
    fn digits(n: usize, each: usize) -> Document {
        let mut x = 7u64;
        (0..n).fold(Document::new().title("Digits"), |doc, _| {
            let text: String = (0..each)
                .map(|_| {
                    x = x.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1);
                    char::from(b'0' + (x >> 60) as u8 % 10)
                })
                .collect();
            doc.block(DocBlock::text(text))
        })
    }

    fn all(doc: &Document, payloads: Payloads) -> Vec<Frame> {
        let (first, _, mut parts) = Parts::first(Content::new(doc).unwrap(), payloads, 3).unwrap();
        let mut frames = vec![first];
        while let Some(f) = parts.next().unwrap() {
            frames.push(f);
        }
        frames
    }

    #[test]
    fn only_a_client_that_reads_the_elements_of_a_text_takes_a_view() {
        for (accept, takes) in [
            (None, Takes::Value),
            (Some(MEDIA_FRAME.to_owned()), Takes::Value),
            (Some(accept_level(5)), Takes::Value),
            (Some(accept_level(6)), Takes::View),
            (Some(accept_level(60)), Takes::View),
            (Some("*/*;level=6".to_owned()), Takes::Value),
        ] {
            let level = asked_level(accept.as_deref()).unwrap_or(0);
            assert_eq!(Takes::at(level), takes, "{accept:?}");
        }
    }

    #[test]
    fn the_first_part_is_what_fits_in_the_first_flight() {
        for doc in [digits(400, 300), rweb::doc::Document::new()] {
            let frames = all(&doc, Payloads::Zstd);
            let Frame::Content(first) = &frames[0] else {
                panic!("{:?}", frames[0]);
            };
            assert!(first.bytes.len() <= FIRST_PART_BYTES);
            assert_eq!(frames.last(), Some(&Frame::ContentEnd));
            if !doc.blocks.is_empty() {
                assert!(first.bytes.len() > FIRST_PART_BYTES * 3 / 4, "well used");
                assert!(frames.len() > 3);
            }
        }
        // A block that does not fit goes alone: here each does.
        let frames = all(&digits(3, PART_BYTES), Payloads::Zstd);
        let Frame::Content(first) = &frames[0] else {
            panic!("{:?}", frames[0]);
        };
        assert!(first.bytes.len() > FIRST_PART_BYTES);
        assert_eq!(frames.len(), 4);
    }

    #[test]
    fn each_part_after_the_first_is_twice_the_one_before_up_to_a_bound() {
        let frames = all(&digits(4000, 300), Payloads::Plain);
        let sizes: Vec<usize> = frames[1..frames.len() - 2]
            .iter()
            .map(|f| match f {
                Frame::ContentPlain(raw) => raw.len(),
                other => panic!("{other:?}"),
            })
            .collect();
        assert!(sizes.len() > 4, "{sizes:?}");
        for (i, size) in sizes.into_iter().enumerate() {
            let due = (PART_BYTES << i).min(MAX_PART_BYTES);
            // It ends with the block that reaches it.
            assert!((due..due + 1024).contains(&size), "{size} for {due}");
        }
    }

    #[test]
    fn the_parts_are_the_document() {
        use rweb::doc::content::ContentReader;
        let doc = digits(400, 300);
        for payloads in [Payloads::Zstd, Payloads::Plain] {
            let frames = all(&doc, payloads);
            let raw: Vec<Vec<u8>> = frames
                .iter()
                .filter_map(|f| match f {
                    Frame::Content(c) => {
                        Some(zstd::bulk::decompress(&c.bytes, c.uncompressed_len as usize).unwrap())
                    }
                    Frame::ContentPlain(raw) => Some(raw.clone()),
                    _ => None,
                })
                .collect();
            assert_eq!(raw.len(), frames.len() - 1);
            let (mut reader, mut read) = ContentReader::first(&raw[0]).unwrap();
            for part in &raw[1..] {
                read.blocks.extend(reader.more(part).unwrap());
            }
            assert_eq!(read, doc);
        }
    }
}
