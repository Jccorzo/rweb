//! The HTML of a long document, sent while it is written: the head and the first screen's blocks
//! go to the connection before the blocks after them are rendered. A document that fits in the
//! first flight is one text, with its length.

use std::convert::Infallible;
use std::pin::Pin;
use std::task::{Context, Poll};

use axum::body::Body;
use bytes::Bytes;
use rweb::doc::Document;

use crate::first_frame::FIRST_FLIGHT_BUDGET;
use crate::render::{self, HtmlPage};

/// About how many bytes each part after the first is: it ends with the block that reaches them.
const PART_BYTES: usize = 64 * 1024;

/// The body of `document`'s HTML at `page`, which has neither a first frame nor a shell.
pub(crate) fn body(document: Document, page: &HtmlPage<'_>) -> Body {
    let (first, next) = render::html_start(&document, page, FIRST_FLIGHT_BUDGET);
    match next {
        None => Body::from(first),
        Some(next) => Body::new(HtmlBody {
            document,
            next: Next::First {
                html: first.into(),
                next,
            },
        }),
    }
}

/// What a body sends next.
enum Next {
    /// The first part, and the block after it.
    First { html: Bytes, next: usize },
    /// Nothing yet: what was handed over is written to the connection first. Then the blocks
    /// from this one.
    Flush(usize),
    /// The blocks from this one.
    Blocks(usize),
    /// Nothing: everything was sent.
    Nothing,
}

struct HtmlBody {
    document: Document,
    next: Next,
}

impl http_body::Body for HtmlBody {
    type Data = Bytes;
    type Error = Infallible;

    fn poll_frame(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
    ) -> Poll<Option<Result<http_body::Frame<Bytes>, Infallible>>> {
        let html = match std::mem::replace(&mut self.next, Next::Nothing) {
            Next::First { html, next } => {
                self.next = Next::Flush(next);
                html
            }
            Next::Flush(next) => {
                self.next = Next::Blocks(next);
                cx.waker().wake_by_ref();
                return Poll::Pending;
            }
            Next::Blocks(from) => {
                let (html, next) = render::html_more(&self.document, from, PART_BYTES);
                self.next = next.map_or(Next::Nothing, Next::Blocks);
                html.into()
            }
            Next::Nothing => return Poll::Ready(None),
        };
        Poll::Ready(Some(Ok(http_body::Frame::data(html))))
    }

    fn is_end_stream(&self) -> bool {
        matches!(self.next, Next::Nothing)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use http_body::Body as _;
    use rweb::doc::DocBlock;
    use std::task::Waker;

    fn text(paragraphs: usize) -> Document {
        (0..paragraphs).fold(Document::new().title("Long"), |doc, i| {
            doc.block(DocBlock::text(format!(
                "Paragraph {i}. {}",
                "x".repeat(200)
            )))
        })
    }

    const PAGE: HtmlPage<'static> = HtmlPage {
        path: "/long",
        origin: None,
        shell: None,
        frame: None,
    };

    #[test]
    fn the_first_screen_is_on_its_way_before_the_rest_is_written() {
        let doc = text(2000);
        let mut sent = body(doc.clone(), &PAGE);
        let mut cx = Context::from_waker(Waker::noop());
        let mut poll = || {
            Pin::new(&mut sent)
                .poll_frame(&mut cx)
                .map(|f| f.map(|f| f.expect("a part").into_data().expect("data")))
        };
        let Poll::Ready(Some(first)) = poll() else {
            panic!("the first part is there at once");
        };
        assert!(first.len() >= FIRST_FLIGHT_BUDGET);
        assert!(first.len() < FIRST_FLIGHT_BUDGET + 1024);
        assert!(first.starts_with(b"<!DOCTYPE html>") && first.ends_with(b"</p>\n"));
        // The connection writes what it has when nothing more is there.
        assert_eq!(poll(), Poll::Pending);
        let mut html = first.to_vec();
        let mut parts = 1;
        while let Poll::Ready(Some(part)) = poll() {
            assert!(part.len() < 2 * PART_BYTES);
            html.extend_from_slice(&part);
            parts += 1;
        }
        assert!(parts > 3, "{parts}");
        assert_eq!(String::from_utf8(html).unwrap(), render::html(&doc, &PAGE));
    }

    #[test]
    fn a_short_text_is_one_part_with_its_length() {
        let doc = text(3);
        let whole = render::html(&doc, &PAGE);
        let sent = body(doc, &PAGE);
        assert_eq!(sent.size_hint().exact(), Some(whole.len() as u64));
    }
}
