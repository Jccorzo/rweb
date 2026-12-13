//! Route patterns such as `/orders/{id}`: one parser, used by the `#[page]` macro at compile
//! time and by the server at run time, so both accept exactly the same patterns.
//!
//! Grammar:
//!
//! ```text
//! pattern  = "/" | ("/" segment)+
//! segment  = literal | "{" ident "}" | "{*" ident "}"      ; "{*name}" only as the last segment
//! literal  = 1*( ALPHA | DIGIT | "-" | "." | "_" | "~" )
//! ident    = (ALPHA | "_") *(ALPHA | DIGIT | "_")          ; ASCII, not "_" alone
//! ```
//!
//! No empty segments (`//`), no trailing `/` (except the root pattern `/`), no parameter mixed
//! with literal text in one segment, no parameter name twice, and nothing under `/_rweb/`,
//! which the protocol reserves.

use core::fmt;

use crate::http::PATH_PREFIX;

/// One segment of a [`RoutePattern`].
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Segment {
    /// Text that must match exactly (case-sensitive).
    Literal(String),
    /// `{name}`: one non-empty path segment, captured.
    Param(String),
    /// `{*name}`: the rest of the path (one or more segments), captured; last segment only.
    CatchAll(String),
}

/// What is wrong with a route pattern.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RouteErrorKind {
    /// The pattern does not start with `/`.
    MissingLeadingSlash,
    /// Two `/` in a row, or a trailing `/`.
    EmptySegment,
    /// A character not allowed in a literal segment.
    BadLiteralChar(char),
    /// A `{` or `}` that does not wrap a whole segment.
    MixedSegment,
    /// The name inside `{..}` is not an ASCII identifier.
    BadParamName(String),
    /// The same parameter name appears twice.
    DuplicateParam(String),
    /// `{*name}` before the last segment.
    CatchAllNotLast(String),
    /// The pattern is under `/_rweb/`.
    Reserved,
}

/// A route pattern error with the byte offset in the pattern where it was found.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RouteError {
    /// Byte offset into the pattern.
    pub offset: usize,
    /// What is wrong.
    pub kind: RouteErrorKind,
}

impl fmt::Display for RouteError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match &self.kind {
            RouteErrorKind::MissingLeadingSlash => f.write_str("a route starts with `/`"),
            RouteErrorKind::EmptySegment => {
                f.write_str("empty path segment (`//` or a trailing `/`)")
            }
            RouteErrorKind::BadLiteralChar(c) => write!(
                f,
                "`{c}` is not allowed in a route; literal segments use ASCII letters, digits, `-`, `.`, `_` and `~`"
            ),
            RouteErrorKind::MixedSegment => f.write_str(
                "a parameter must be a whole segment: `/{id}`, not `/item-{id}` or `/{id`",
            ),
            RouteErrorKind::BadParamName(name) => write!(
                f,
                "`{name}` is not a valid parameter name; use an ASCII Rust identifier"
            ),
            RouteErrorKind::DuplicateParam(name) => {
                write!(f, "parameter `{name}` appears twice in the route")
            }
            RouteErrorKind::CatchAllNotLast(name) => {
                write!(f, "`{{*{name}}}` must be the last segment of the route")
            }
            RouteErrorKind::Reserved => write!(f, "routes under `{PATH_PREFIX}` are reserved"),
        }?;
        write!(f, " (at byte {})", self.offset)
    }
}

impl std::error::Error for RouteError {}

/// A parsed, valid route pattern.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct RoutePattern {
    source: String,
    segments: Vec<Segment>,
}

/// The parameters captured by matching a path, in route order. Values are the raw path text
/// (still percent-encoded); decoding is the caller's.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RouteParams(Vec<(String, String)>);

impl RouteParams {
    /// The value of parameter `name`.
    pub fn get(&self, name: &str) -> Option<&str> {
        self.0
            .iter()
            .find(|(n, _)| n == name)
            .map(|(_, v)| v.as_str())
    }

    /// `(name, value)` pairs in route order.
    pub fn iter(&self) -> impl Iterator<Item = (&str, &str)> {
        self.0.iter().map(|(n, v)| (n.as_str(), v.as_str()))
    }

    /// Number of parameters.
    pub fn len(&self) -> usize {
        self.0.len()
    }

    /// Whether there are none.
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
}

impl FromIterator<(String, String)> for RouteParams {
    fn from_iter<I: IntoIterator<Item = (String, String)>>(iter: I) -> Self {
        Self(iter.into_iter().collect())
    }
}

fn is_ident(name: &str) -> bool {
    let mut bytes = name.bytes();
    matches!(bytes.next(), Some(b) if b.is_ascii_alphabetic() || b == b'_')
        && name != "_"
        && bytes.all(|b| b.is_ascii_alphanumeric() || b == b'_')
}

fn is_literal_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.' | b'_' | b'~')
}

impl RoutePattern {
    /// Parses and validates a pattern.
    pub fn parse(source: &str) -> Result<Self, RouteError> {
        let err = |offset, kind| Err(RouteError { offset, kind });
        if !source.starts_with('/') {
            return err(0, RouteErrorKind::MissingLeadingSlash);
        }
        if source.starts_with(PATH_PREFIX) || source == PATH_PREFIX.trim_end_matches('/') {
            return err(0, RouteErrorKind::Reserved);
        }
        let mut segments = Vec::new();
        if source == "/" {
            return Ok(Self {
                source: source.to_owned(),
                segments,
            });
        }
        let mut offset = 1;
        let parts: Vec<&str> = source[1..].split('/').collect();
        for (index, part) in parts.iter().enumerate() {
            let last = index + 1 == parts.len();
            if part.is_empty() {
                return err(offset, RouteErrorKind::EmptySegment);
            }
            if let Some(inner) = part.strip_prefix('{').and_then(|p| p.strip_suffix('}')) {
                let (catch_all, name) = match inner.strip_prefix('*') {
                    Some(name) => (true, name),
                    None => (false, inner),
                };
                if !is_ident(name) {
                    return err(offset, RouteErrorKind::BadParamName(name.to_owned()));
                }
                if segments
                    .iter()
                    .any(|s| matches!(s, Segment::Param(n) | Segment::CatchAll(n) if n == name))
                {
                    return err(offset, RouteErrorKind::DuplicateParam(name.to_owned()));
                }
                if catch_all && !last {
                    return err(offset, RouteErrorKind::CatchAllNotLast(name.to_owned()));
                }
                segments.push(if catch_all {
                    Segment::CatchAll(name.to_owned())
                } else {
                    Segment::Param(name.to_owned())
                });
            } else {
                if let Some(at) = part.find(['{', '}']) {
                    return err(offset + at, RouteErrorKind::MixedSegment);
                }
                if let Some((at, c)) = part
                    .char_indices()
                    .find(|(_, c)| u8::try_from(*c).map_or(true, |b| !is_literal_byte(b)))
                {
                    return err(offset + at, RouteErrorKind::BadLiteralChar(c));
                }
                segments.push(Segment::Literal((*part).to_owned()));
            }
            offset += part.len() + 1;
        }
        Ok(Self {
            source: source.to_owned(),
            segments,
        })
    }

    /// The pattern as written.
    pub fn as_str(&self) -> &str {
        &self.source
    }

    /// The segments, in order.
    pub fn segments(&self) -> &[Segment] {
        &self.segments
    }

    /// The parameter names (including a catch-all), in route order.
    pub fn param_names(&self) -> impl Iterator<Item = &str> {
        self.segments.iter().filter_map(|s| match s {
            Segment::Param(n) | Segment::CatchAll(n) => Some(n.as_str()),
            Segment::Literal(_) => None,
        })
    }

    /// Matches a request path (without query string). `None` when it does not match; trailing
    /// slashes and empty segments never match.
    pub fn matches(&self, path: &str) -> Option<RouteParams> {
        let rest = path.strip_prefix('/')?;
        if self.segments.is_empty() {
            return rest.is_empty().then(RouteParams::default);
        }
        let mut params = Vec::new();
        let mut parts = rest.split('/');
        for segment in &self.segments {
            match segment {
                Segment::Literal(lit) => {
                    if parts.next()? != lit {
                        return None;
                    }
                }
                Segment::Param(name) => {
                    let value = parts.next().filter(|v| !v.is_empty())?;
                    params.push((name.clone(), value.to_owned()));
                }
                Segment::CatchAll(name) => {
                    let remaining: Vec<&str> = parts.by_ref().collect();
                    if remaining.is_empty() || remaining.iter().any(|p| p.is_empty()) {
                        return None;
                    }
                    params.push((name.clone(), remaining.join("/")));
                }
            }
        }
        parts.next().is_none().then_some(RouteParams(params))
    }
}

impl fmt::Display for RoutePattern {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.source)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn kind(source: &str) -> RouteErrorKind {
        RoutePattern::parse(source).unwrap_err().kind
    }

    #[test]
    fn parses_valid_patterns() {
        let p = RoutePattern::parse("/orders/{id}/lines/{line_no}").unwrap();
        assert_eq!(
            p.segments(),
            [
                Segment::Literal("orders".into()),
                Segment::Param("id".into()),
                Segment::Literal("lines".into()),
                Segment::Param("line_no".into()),
            ]
        );
        assert_eq!(p.param_names().collect::<Vec<_>>(), ["id", "line_no"]);
        assert!(RoutePattern::parse("/").unwrap().segments().is_empty());
        assert!(RoutePattern::parse("/docs/{*path}").is_ok());
        assert!(RoutePattern::parse("/a-b.c_d~e").is_ok());
    }

    #[test]
    fn rejects_bad_patterns_with_offsets() {
        assert_eq!(kind("orders"), RouteErrorKind::MissingLeadingSlash);
        assert_eq!(
            RoutePattern::parse("/a//b").unwrap_err(),
            RouteError {
                offset: 3,
                kind: RouteErrorKind::EmptySegment
            }
        );
        assert_eq!(kind("/a/"), RouteErrorKind::EmptySegment);
        assert_eq!(
            RoutePattern::parse("/a/{id}/{id}").unwrap_err(),
            RouteError {
                offset: 8,
                kind: RouteErrorKind::DuplicateParam("id".into())
            }
        );
        assert_eq!(
            kind("/a/{id}/{*id}"),
            RouteErrorKind::DuplicateParam("id".into())
        );
        assert_eq!(
            RoutePattern::parse("/item-{id}").unwrap_err(),
            RouteError {
                offset: 6,
                kind: RouteErrorKind::MixedSegment
            }
        );
        assert_eq!(kind("/{id"), RouteErrorKind::MixedSegment);
        assert_eq!(kind("/{1d}"), RouteErrorKind::BadParamName("1d".into()));
        assert_eq!(kind("/{}"), RouteErrorKind::BadParamName(String::new()));
        assert_eq!(kind("/{_}"), RouteErrorKind::BadParamName("_".into()));
        assert_eq!(
            kind("/{*rest}/x"),
            RouteErrorKind::CatchAllNotLast("rest".into())
        );
        assert_eq!(
            RoutePattern::parse("/a b").unwrap_err(),
            RouteError {
                offset: 2,
                kind: RouteErrorKind::BadLiteralChar(' ')
            }
        );
        assert_eq!(kind("/caf\u{e9}"), RouteErrorKind::BadLiteralChar('\u{e9}'));
        assert_eq!(kind("/_rweb/sym"), RouteErrorKind::Reserved);
        assert_eq!(kind("/_rweb"), RouteErrorKind::Reserved);
    }

    #[test]
    fn matches_paths() {
        let p = RoutePattern::parse("/orders/{id}").unwrap();
        let params = p.matches("/orders/42").unwrap();
        assert_eq!(params.get("id"), Some("42"));
        assert_eq!(params.len(), 1);
        assert!(p.matches("/orders/").is_none());
        assert!(p.matches("/orders/42/").is_none());
        assert!(p.matches("/orders/42/x").is_none());
        assert!(p.matches("/Orders/42").is_none());
        assert!(p.matches("orders/42").is_none());

        let root = RoutePattern::parse("/").unwrap();
        assert!(root.matches("/").unwrap().is_empty());
        assert!(root.matches("/a").is_none());

        let docs = RoutePattern::parse("/docs/{*path}").unwrap();
        assert_eq!(
            docs.matches("/docs/a/b/c").unwrap().get("path"),
            Some("a/b/c")
        );
        assert!(docs.matches("/docs").is_none());
        assert!(docs.matches("/docs/a//b").is_none());
    }
}
