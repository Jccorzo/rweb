//! A page's boot data: the `<script type="application/json" id="rweb-boot">` element the server
//! writes into every page's HTML, read back strictly.
//!
//! It is the server's own output, but it arrives through the network and a page's markup, so it
//! is read as hostile: a bounded size, exactly the expected fields, a route that parses, entry
//! names that are identifiers, capability bits that exist and props in canonical base64url.
//! Anything else is a [`BootError`], and the shell leaves the page's HTML as it is.

use std::fmt;

use rweb_protocol::caps::CapabilityMask;
use rweb_protocol::route::RoutePattern;
use serde::Deserialize;

/// The most bytes the boot element's text may have (the props are most of it).
pub const MAX_BOOT_BYTES: usize = 4 << 20;
/// The most bytes a module or function name may have.
pub const MAX_NAME: usize = 256;

/// Why the boot data cannot start the page.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum BootError {
    /// It is larger than [`MAX_BOOT_BYTES`].
    TooLarge(usize),
    /// It is not the expected JSON object.
    Json(String),
    /// Its route does not parse.
    Route(String),
    /// Its entry module or function is not an identifier path.
    Entry(String),
    /// Its capability mask has bits no capability has.
    Capabilities(u32),
    /// Its props are not unpadded base64url.
    Props,
    /// The page's location is not a path its route matches.
    Location {
        /// The route.
        route: String,
        /// The location's path.
        path: String,
    },
}

impl fmt::Display for BootError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::TooLarge(n) => {
                write!(f, "the boot data is {n} bytes, more than {MAX_BOOT_BYTES}")
            }
            Self::Json(m) => write!(f, "the boot data is not valid: {m}"),
            Self::Route(m) => write!(f, "the boot data's route is not valid: {m}"),
            Self::Entry(m) => write!(f, "`{m}` is not a valid entry point name"),
            Self::Capabilities(bits) => {
                write!(f, "the boot data asks for unknown capabilities ({bits:#x})")
            }
            Self::Props => f.write_str("the boot data's props are not base64url"),
            Self::Location { route, path } => {
                write!(f, "the page at `{path}` is not on its route `{route}`")
            }
        }
    }
}

impl std::error::Error for BootError {}

/// A page's boot data, checked.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BootData {
    /// The route pattern the page answered (`/orders/{id}`).
    pub route: RoutePattern,
    /// The entry module.
    pub module: String,
    /// The entry function.
    pub function: String,
    /// The capabilities the page asks for (the code stream's route header is what the runtime
    /// grants from; this is what the HTML said, for the shell's own checks).
    pub capabilities: CapabilityMask,
    /// The props' postcard bytes.
    pub props: Vec<u8>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawBoot {
    route: String,
    entry: RawEntry,
    capabilities: u32,
    props: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawEntry {
    module: String,
    function: String,
}

impl BootData {
    /// Reads the boot element's text.
    pub fn parse(text: &str) -> Result<Self, BootError> {
        if text.len() > MAX_BOOT_BYTES {
            return Err(BootError::TooLarge(text.len()));
        }
        let raw: RawBoot =
            serde_json::from_str(text).map_err(|e| BootError::Json(e.to_string()))?;
        let route = RoutePattern::parse(&raw.route).map_err(|e| BootError::Route(e.to_string()))?;
        for name in [&raw.entry.module, &raw.entry.function] {
            if !is_name(name) {
                return Err(BootError::Entry(name.chars().take(MAX_NAME).collect()));
            }
        }
        let capabilities = CapabilityMask::from_bits(raw.capabilities)
            .map_err(|_| BootError::Capabilities(raw.capabilities))?;
        let props = rweb_protocol::base64::decode(&raw.props).ok_or(BootError::Props)?;
        Ok(Self {
            route,
            module: raw.entry.module,
            function: raw.entry.function,
            capabilities,
            props,
        })
    }

    /// Checks that `path` (the location's path, without query) is on the page's route: the
    /// boot data belongs to the document it is in, and a page moved by `history.pushState` or
    /// served under another path is not started from it.
    pub fn check_location(&self, path: &str) -> Result<(), BootError> {
        match self.route.matches(path) {
            Some(_) => Ok(()),
            None => Err(BootError::Location {
                route: self.route.as_str().to_owned(),
                path: path.chars().take(2048).collect(),
            }),
        }
    }
}

/// A module path (`orders` or `orders::detail`) or function name: ASCII identifiers.
fn is_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= MAX_NAME
        && name.split("::").all(|part| {
            let mut chars = part.chars();
            matches!(chars.next(), Some(c) if c.is_ascii_alphabetic() || c == '_')
                && chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    const GOOD: &str = r#"{"route":"/orders/{id}","entry":{"module":"orders","function":"order_detail"},"capabilities":0,"props":"AQ"}"#;

    #[test]
    fn the_servers_boot_data_reads_back() {
        let b = BootData::parse(GOOD).unwrap();
        assert_eq!(b.route.as_str(), "/orders/{id}");
        assert_eq!(
            (b.module.as_str(), b.function.as_str()),
            ("orders", "order_detail")
        );
        assert_eq!(b.capabilities, CapabilityMask::EMPTY);
        assert_eq!(b.props, [1]);
        b.check_location("/orders/7").unwrap();
        assert!(matches!(
            b.check_location("/orders/7/actions"),
            Err(BootError::Location { .. })
        ));
        assert!(b.check_location("/orders/").is_err());
        // The server escapes `<` and friends in JSON strings; they read back.
        let escaped = GOOD.replace("orders/{id}", "orders/{id}\\u003c");
        assert!(matches!(
            BootData::parse(&escaped),
            Err(BootError::Route(_))
        ));
    }

    type Expect = fn(&BootError) -> bool;

    #[test]
    fn hostile_boot_data_is_an_error_not_a_panic() {
        let cases: &[(&str, Expect)] = &[
            ("", |e| matches!(e, BootError::Json(_))),
            ("null", |e| matches!(e, BootError::Json(_))),
            ("[]", |e| matches!(e, BootError::Json(_))),
            ("{", |e| matches!(e, BootError::Json(_))),
            (r#"{"route":"/a"}"#, |e| matches!(e, BootError::Json(_))),
            (
                r#"{"route":"/a","entry":{"module":"m","function":"f"},"capabilities":0,"props":"","extra":1}"#,
                |e| matches!(e, BootError::Json(_)),
            ),
            (
                r#"{"route":"/a","entry":{"module":"m","function":"f"},"capabilities":-1,"props":""}"#,
                |e| matches!(e, BootError::Json(_)),
            ),
            (
                r#"{"route":"/a","entry":{"module":"m","function":"f"},"capabilities":4294967296,"props":""}"#,
                |e| matches!(e, BootError::Json(_)),
            ),
            (
                r#"{"route":"a","entry":{"module":"m","function":"f"},"capabilities":0,"props":""}"#,
                |e| matches!(e, BootError::Route(_)),
            ),
            (
                r#"{"route":"/_rweb/x","entry":{"module":"m","function":"f"},"capabilities":0,"props":""}"#,
                |e| matches!(e, BootError::Route(_)),
            ),
            (
                r#"{"route":"/a","entry":{"module":"","function":"f"},"capabilities":0,"props":""}"#,
                |e| matches!(e, BootError::Entry(_)),
            ),
            (
                r#"{"route":"/a","entry":{"module":"m","function":"f()"},"capabilities":0,"props":""}"#,
                |e| matches!(e, BootError::Entry(_)),
            ),
            (
                r#"{"route":"/a","entry":{"module":"a::","function":"f"},"capabilities":0,"props":""}"#,
                |e| matches!(e, BootError::Entry(_)),
            ),
            (
                r#"{"route":"/a","entry":{"module":"m","function":"1f"},"capabilities":0,"props":""}"#,
                |e| matches!(e, BootError::Entry(_)),
            ),
            (
                r#"{"route":"/a","entry":{"module":"m","function":"f"},"capabilities":4026531840,"props":""}"#,
                |e| matches!(e, BootError::Capabilities(0xf000_0000)),
            ),
            (
                r#"{"route":"/a","entry":{"module":"m","function":"f"},"capabilities":0,"props":"AQ=="}"#,
                |e| *e == BootError::Props,
            ),
            (
                r#"{"route":"/a","entry":{"module":"m","function":"f"},"capabilities":0,"props":"A"}"#,
                |e| *e == BootError::Props,
            ),
            (
                r#"{"route":"/a","entry":{"module":"m","function":"f"},"capabilities":0,"props":"A+"}"#,
                |e| *e == BootError::Props,
            ),
        ];
        for (text, ok) in cases {
            let err = BootData::parse(text).unwrap_err();
            assert!(ok(&err), "{text}: {err:?}");
            assert!(!err.to_string().is_empty());
        }
        let long = format!(
            r#"{{"route":"/a","entry":{{"module":"m","function":"{}"}},"capabilities":0,"props":""}}"#,
            "f".repeat(MAX_NAME + 1)
        );
        assert!(matches!(BootData::parse(&long), Err(BootError::Entry(_))));
        let huge = " ".repeat(MAX_BOOT_BYTES + 1);
        assert_eq!(
            BootData::parse(&huge),
            Err(BootError::TooLarge(MAX_BOOT_BYTES + 1))
        );
        let deep = "[".repeat(100_000);
        assert!(matches!(BootData::parse(&deep), Err(BootError::Json(_))));
    }

    #[test]
    fn module_paths_are_names() {
        let b = BootData::parse(
            r#"{"route":"/","entry":{"module":"app::orders","function":"_list"},"capabilities":1,"props":""}"#,
        )
        .unwrap();
        assert_eq!(b.module, "app::orders");
        assert!(b.props.is_empty());
        b.check_location("/").unwrap();
        assert!(b.check_location("").is_err());
    }
}
