//! The URLs a page or document may lead to or load, defined once: which they are, and how one
//! is written.
//!
//! A URL is relative, or absolute with one of the schemes of the vocabulary's list
//! ([`URL_SCHEMES`]). Anything else (`javascript:`, `data:`, `file:` ...) is refused. There is
//! one list, for every reader of it: the values of `url` properties ([`Url`], checked where a
//! batch is read), the producers that write them, a document's links and images
//! ([`safe_url`]), and the producers in other languages, whose tables are generated from the
//! same file.
//!
//! A [`Url`] is text that means the same to every parser: only the characters a URL holds as
//! they are ([`URL_CHARACTERS`], ASCII letters and digits), so no space or control character
//! that a browser would drop from the middle of a scheme, no backslash it would read as `/`,
//! and nothing that could end an HTML attribute. It is never empty, and never starts with `//`
//! (another host, with no scheme said): what is not the page's own origin names its scheme.
//! Where a followed link may go is then the browser's rule, as for a document's link.

use std::fmt;

use crate::vocab::{URL_CHARACTERS, URL_SCHEMES};

/// A URL a page may lead to or load. There is no other way to make one than to check it, so
/// a property that holds one needs no check again.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Url(String);

/// Why text is not a [`Url`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UrlError {
    /// There is none.
    Empty,
    /// It holds a character a URL cannot hold as it is.
    Character(char),
    /// It has a scheme that is not one of the list.
    Scheme,
    /// It starts with `//`: another host, with no scheme.
    NoScheme,
}

impl fmt::Display for UrlError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Empty => f.write_str("it is empty"),
            Self::Character(c) => write!(f, "it holds {c:?}, which must be percent-encoded"),
            Self::Scheme => write!(
                f,
                "it is not relative and its scheme is none of {}",
                URL_SCHEMES.join(", ")
            ),
            Self::NoScheme => f.write_str("it names another host without a scheme"),
        }
    }
}

impl std::error::Error for UrlError {}

impl Url {
    /// `text`, if it is a URL as this module says, exactly as written.
    pub fn new(text: impl Into<String>) -> Result<Self, UrlError> {
        let text = text.into();
        if text.is_empty() {
            return Err(UrlError::Empty);
        }
        if let Some(c) = text.chars().find(|c| !url_char(*c)) {
            return Err(UrlError::Character(c));
        }
        if !scheme_allowed(&text) {
            return Err(UrlError::Scheme);
        }
        if text.starts_with("//") {
            return Err(UrlError::NoScheme);
        }
        Ok(Self(text))
    }

    /// `text` as an author writes it: what a URL cannot hold is encoded or dropped first, as
    /// [`safe_url`] does.
    pub fn written(text: &str) -> Result<Self, UrlError> {
        Self::new(safe_url(text).ok_or(UrlError::Scheme)?)
    }

    /// The URL.
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for Url {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// Characters a URL keeps as they are (RFC 3986's unreserved and reserved characters, and `%`).
fn url_char(c: char) -> bool {
    // They are all ASCII. To look for a character in a text brings what looks for a text in a text
    // into every guest, for those that are not.
    u8::try_from(c)
        .is_ok_and(|b| b.is_ascii_alphanumeric() || URL_CHARACTERS.as_bytes().contains(&b))
}

/// Whether `text` is relative or has a scheme of [`URL_SCHEMES`].
fn scheme_allowed(text: &str) -> bool {
    // A colon after the first of these is no scheme's. To cut the text there brings the message for
    // a cut inside a character into every guest, and all it takes to write one.
    let start = text.split(['/', '?', '#']).next().unwrap_or_default();
    match start.split_once(':') {
        Some((scheme, _)) => URL_SCHEMES.iter().any(|s| s.eq_ignore_ascii_case(scheme)),
        None => true,
    }
}

/// `url` made safe to follow from a page: relative, or with a scheme of [`URL_SCHEMES`].
/// Control characters and whitespace are removed first (browsers ignore them inside a scheme,
/// so `java\tscript:` is `javascript:`), and every character a URL cannot hold as is (quotes,
/// `<`, `>`, `\`, non-ASCII ...) is percent-encoded. `None` for any other scheme.
pub fn safe_url(url: &str) -> Option<String> {
    let cleaned: String = url
        .chars()
        .filter(|c| !c.is_control() && !c.is_whitespace())
        .collect();
    if !scheme_allowed(&cleaned) {
        return None;
    }
    let mut out = String::with_capacity(cleaned.len());
    for c in cleaned.chars() {
        if url_char(c) {
            out.push(c);
        } else {
            use fmt::Write as _;
            let mut buf = [0u8; 4];
            for b in c.encode_utf8(&mut buf).bytes() {
                let _ = write!(out, "%{b:02X}");
            }
        }
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_url_is_relative_or_of_a_listed_scheme_and_means_one_thing() {
        for good in [
            "/orders/1",
            "orders/1?q=1#top",
            "?page=2",
            "#top",
            "/a:b",
            "./a:b",
            "https://shop.test/a%20b",
            "HTTPS://shop.test",
            "http://127.0.0.1:3000/",
            "mailto:a@b.c",
        ] {
            let url = Url::new(good).unwrap_or_else(|e| panic!("{good}: {e}"));
            assert_eq!(url.as_str(), good);
            assert_eq!(safe_url(good).as_deref(), Some(good));
            assert_eq!(Url::written(good), Ok(url));
        }
        for (bad, why) in [
            ("", UrlError::Empty),
            ("javascript:alert(1)", UrlError::Scheme),
            ("JaVaScRiPt:alert(1)", UrlError::Scheme),
            ("data:text/html,x", UrlError::Scheme),
            ("vbscript:x", UrlError::Scheme),
            ("file:///etc/passwd", UrlError::Scheme),
            ("blob:https://shop.test/1", UrlError::Scheme),
            (":x", UrlError::Scheme),
            ("//evil.test/x", UrlError::NoScheme),
            ("java\tscript:alert(1)", UrlError::Character('\t')),
            (" javascript:alert(1)", UrlError::Character(' ')),
            ("\u{1}javascript:alert(1)", UrlError::Character('\u{1}')),
            ("/\\evil.test", UrlError::Character('\\')),
            ("/a\"b", UrlError::Character('"')),
            ("/<b>", UrlError::Character('<')),
            ("/é", UrlError::Character('é')),
        ] {
            assert_eq!(Url::new(bad), Err(why), "{bad:?}");
        }
    }

    #[test]
    fn what_an_author_writes_is_encoded_and_a_hidden_scheme_is_still_one() {
        let written = |s: &str| Url::written(s).map(|u| u.to_string());
        assert_eq!(written("/café menu"), Ok("/caf%C3%A9menu".into()));
        assert_eq!(written("/a\"<b>\\"), Ok("/a%22%3Cb%3E%5C".into()));
        assert_eq!(written("java\tscript:alert(1)"), Err(UrlError::Scheme));
        assert_eq!(written(" \n"), Err(UrlError::Empty));
        assert_eq!(written("\t//evil.test"), Err(UrlError::NoScheme));
    }
}
