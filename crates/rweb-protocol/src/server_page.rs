//! Server-driven pages: a page whose logic stays on its server (`docs/PROTOCOL.md`,
//! "Server-driven pages").
//!
//! Its frame stream is the route header, the first frame, then a `SERVER_PAGE` frame
//! ([`crate::payload::ServerPage`]) naming the page's instance on the server by a
//! [`PageToken`]. The client sends the page's input records (`docs/GUEST.md`) up in a `POST` to
//! [`PAGE_PATH`], one request at a time, numbered from 1 ([`HEADER_SEQ`]); the answer is a
//! stream of the page's output records ([`MEDIA_OUTPUT`]). A token the server does not know is
//! answered [`STATUS_UNKNOWN_PAGE`]. A `POST` with [`HEADER_LEAVE`] and no body tells the
//! server the page was left.
//!
//! A page that draws by itself when something changes on the server says so in its answers. The
//! client then leaves a `POST` with [`HEADER_WAIT`], [`HEADER_TAKEN`] and no body with the server,
//! which answers it once the page has drawn.
//!
//! The answer's records are written and read by `rweb_view::guest::answer`.

use core::fmt;

/// The path of every events request and of a leave (both `POST`). It names no page: the page is
/// the token in [`HEADER_PAGE`], so the token never appears in a URL.
pub const PAGE_PATH: &str = "/_rweb/page";

/// The request header carrying the page's token.
pub const HEADER_PAGE: &str = "x-rweb-page";

/// The request header carrying the events request's sequence number: decimal, from 1, one more
/// for each new request; a retry carries the number of the request it repeats.
pub const HEADER_SEQ: &str = "x-rweb-seq";

/// The request header of a leave: `1`. A leave carries the token and no sequence number or
/// body; it is answered `204` (or [`STATUS_UNKNOWN_PAGE`]).
pub const HEADER_LEAVE: &str = "x-rweb-leave";

/// The request header of a held request, which the server answers once the page has drawn: the
/// number of the client's last events request, as [`parse_seq`] reads it. Such a request carries the
/// token, [`HEADER_TAKEN`], and no sequence number or body.
pub const HEADER_WAIT: &str = "x-rweb-wait";

/// The request header that says how many outputs of the page the client has applied since its last
/// events request ([`parse_taken`]): on every held request, and on the events request after one.
pub const HEADER_TAKEN: &str = "x-rweb-taken";

/// The media type of an events request's body: input records (`docs/GUEST.md`).
pub const MEDIA_INPUT: &str = "application/x-rweb-input";

/// The media type of an events answer's body: answer records
/// (`rweb_view::guest::answer`).
pub const MEDIA_OUTPUT: &str = "application/x-rweb-output";

/// The status of an events request (or a leave) whose token the server does not know: the
/// instance ended, expired or never existed. Its body is a short plain text. The client loads
/// the page again, once per navigation.
pub const STATUS_UNKNOWN_PAGE: u16 = 410;

/// The status of an events request the server refuses outright: no token, a token from
/// another site, a cross-origin request. Nothing of any page is in its answer.
pub const STATUS_REFUSED: u16 = 403;

/// The status of an events request whose sequence number is older than the instance's last:
/// nothing changed.
pub const STATUS_OLD_SEQ: u16 = 409;

/// The largest sequence number; a page that would need a larger one ends.
pub const MAX_SEQ: u64 = u32::MAX as u64;

/// The most events one request carries, in however many records: every server takes as many, and
/// may refuse more. What is over it goes with the request after.
pub const MAX_REQUEST_EVENTS: usize = 2048;

/// Where an interactive page's logic runs (`#[page(.., runs = ..)]`, or the server's
/// configuration for its route).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum Runs {
    /// In the browser, as the app's guest module (the default).
    #[default]
    Guest,
    /// On the server: the browser gets the first frame, sends the page's events up and draws
    /// what the server answers.
    Server,
}

/// The name of a page's instance on its server: opaque to the client, which sends it back
/// as it came. Between 1 and [`PageToken::MAX_LEN`] ASCII letters, digits, `-` and `_` (so
/// it is a valid header value as it is). A server makes it from at least 128 bits of the
/// operating system's randomness; it is the only name of the instance, so whoever holds it
/// drives the page. Its `Debug` form never shows it.
#[derive(Clone, PartialEq, Eq, Hash)]
pub struct PageToken(String);

impl PageToken {
    /// The longest token.
    pub const MAX_LEN: usize = 128;

    /// `text` as a token, if it is one.
    pub fn parse(text: &str) -> Option<Self> {
        let ok = !text.is_empty()
            && text.len() <= Self::MAX_LEN
            && text
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_');
        ok.then(|| Self(text.to_owned()))
    }

    /// The token as it is sent.
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Debug for PageToken {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("PageToken(..)")
    }
}

/// The sequence number in an [`HEADER_SEQ`] value: decimal digits only, from 1 to
/// [`MAX_SEQ`], no sign, no leading zero.
pub fn parse_seq(value: &str) -> Option<u64> {
    if value.is_empty() || value.len() > 10 || value.starts_with('0') {
        return None;
    }
    if !value.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    value.parse().ok().filter(|n| (1..=MAX_SEQ).contains(n))
}

/// The number of outputs in a [`HEADER_TAKEN`] value: written as a sequence number is, or `0`.
pub fn parse_taken(value: &str) -> Option<u64> {
    if value == "0" {
        Some(0)
    } else {
        parse_seq(value)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tokens_are_bounded_and_of_one_alphabet_and_never_shown() {
        assert!(PageToken::parse("abc-DEF_019").is_some());
        assert!(PageToken::parse(&"a".repeat(PageToken::MAX_LEN)).is_some());
        for bad in [
            "",
            "a b",
            "a/b",
            "é",
            "a=",
            &"a".repeat(PageToken::MAX_LEN + 1),
        ] {
            assert!(PageToken::parse(bad).is_none(), "{bad:?}");
        }
        let t = PageToken::parse("secret").unwrap();
        assert_eq!(format!("{t:?}"), "PageToken(..)");
    }

    #[test]
    fn sequence_numbers_are_canonical_decimals_from_one() {
        assert_eq!(parse_seq("1"), Some(1));
        assert_eq!(parse_seq("4294967295"), Some(MAX_SEQ));
        for bad in [
            "",
            "0",
            "01",
            "+1",
            "-1",
            "1 ",
            "4294967296",
            "99999999999",
            "x",
        ] {
            assert_eq!(parse_seq(bad), None, "{bad:?}");
        }
    }

    #[test]
    fn a_number_of_outputs_is_a_canonical_decimal_from_zero() {
        assert_eq!(parse_taken("0"), Some(0));
        assert_eq!(parse_taken("12"), Some(12));
        assert_eq!(parse_taken("4294967295"), Some(MAX_SEQ));
        for bad in ["", "00", "01", "+0", "-1", " 0", "4294967296", "x"] {
            assert_eq!(parse_taken(bad), None, "{bad:?}");
        }
    }
}
