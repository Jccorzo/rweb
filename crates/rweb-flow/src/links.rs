//! The links of a document as places in its text: what the keyboard goes through.
//!
//! A link is where its text is, a [`DocLink`]: a block and a byte range of the block's flattened
//! text ([`crate::flat`]). All that is of one link and stands together in a segment is one, whatever
//! its styles: a link with a bold word in it is one place to go to. White space it begins or ends with
//! is not of it: where a line is wrapped there, a space alone would be on the line before. A link whose
//! text is nothing else is none, for there is nothing to see or to say of it.
//!
//! The next link from a place is looked for block by block and ends at the first one. A block without
//! links is passed over without a look at its text, and none is laid out for it.

use core::ops::Range;

use crate::flat::{DocIndex, FlatBlock};
use crate::selection::DocPos;

/// A link of a document: where its text is.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct DocLink {
    /// The block.
    pub block: usize,
    /// The bytes of the block's flattened text.
    pub range: Range<u32>,
}

impl FlatBlock {
    /// The bytes of each link in segment `segment`, in order. See the documentation of
    /// [`crate::links`] for what is one.
    pub fn links_in(&self, segment: usize) -> Vec<Range<u32>> {
        let Some(seg) = self.segments.get(segment) else {
            return Vec::new();
        };
        let mut found: Vec<(u32, Range<u32>)> = Vec::new();
        let mut at = seg.range.start;
        for run in &seg.runs {
            let bytes = at..at + run.len;
            at = bytes.end;
            let Some(link) = run.link else { continue };
            match found.last_mut() {
                Some((same, all)) if *same == link && all.end == bytes.start => all.end = bytes.end,
                _ => found.push((link, bytes)),
            }
        }
        let found = found.into_iter().map(|(_, bytes)| {
            let text = &self.text[bytes.start as usize..bytes.end as usize];
            let start = bytes.end - text.trim_start().len() as u32;
            start..start + text.trim().len() as u32
        });
        found.filter(|bytes| !bytes.is_empty()).collect()
    }

    /// The first link that begins at byte `offset` or after it.
    fn link_from(&self, offset: u32) -> Option<Range<u32>> {
        // The targets of its links and images: without one there is no link.
        if self.links.is_empty() {
            return None;
        }
        (self.segment_at(offset)?..self.segments.len()).find_map(|segment| {
            let mut links = self.links_in(segment).into_iter();
            links.find(|r| r.start >= offset)
        })
    }

    /// The last link that begins before byte `offset`.
    fn link_before(&self, offset: u32) -> Option<Range<u32>> {
        if self.links.is_empty() {
            return None;
        }
        (0..=self.segment_at(offset)?).rev().find_map(|segment| {
            let mut links = self.links_in(segment).into_iter();
            links.rfind(|r| r.start < offset)
        })
    }
}

impl DocIndex {
    /// The first link that begins at `from` or after it.
    pub fn link_from(&self, from: DocPos) -> Option<DocLink> {
        let blocks = self.blocks.iter().enumerate().skip(from.block);
        let mut links = blocks.filter_map(|(block, text)| {
            let offset = if block == from.block { from.offset } else { 0 };
            let range = text.link_from(offset)?;
            Some(DocLink { block, range })
        });
        links.next()
    }

    /// The last link that begins before `before`.
    pub fn link_before(&self, before: DocPos) -> Option<DocLink> {
        let up_to = self.len().min(before.block.saturating_add(1));
        let blocks = self.blocks[..up_to].iter().enumerate().rev();
        let mut links = blocks.filter_map(|(block, text)| {
            let in_it = block == before.block;
            let range = text.link_before(if in_it { before.offset } else { u32::MAX })?;
            Some(DocLink { block, range })
        });
        links.next()
    }

    /// The text of `link`: empty if there is no such link.
    pub fn link_text(&self, link: &DocLink) -> &str {
        let text = self.blocks.get(link.block).map(|b| b.text.as_str());
        let bytes = link.range.start as usize..link.range.end as usize;
        text.and_then(|text| text.get(bytes)).unwrap_or_default()
    }

    /// Where `link` leads, as written in the document.
    pub fn link_target(&self, link: &DocLink) -> Option<&str> {
        self.blocks.get(link.block)?.link_at(link.range.start)
    }
}
