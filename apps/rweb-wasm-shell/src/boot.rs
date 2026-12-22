//! A page's boot data: the `<script type="application/json" id="rweb-boot">` element the server
//! writes into the HTML of an interactive page, read back strictly.
//!
//! It is the server's own output, but it arrives through the network and a page's markup, so it
//! is read as hostile: a bounded size, exactly the expected fields, a route that parses,
//! capability bits that exist, bytes in canonical base64url, and exactly one thing that runs the
//! page ([`BootRuns`]): its server, or a guest whose module hash is 64 lowercase hex digits,
//! whose module is no larger than a guest may be, built for the contract this shell implements
//! at a vocabulary level it reads. Anything else is a [`BootError`], and the shell leaves the
//! page's HTML as it is.

use std::fmt;

use rweb_host::guest::{GuestLimits, ModuleHash};
use rweb_protocol::caps::CapabilityMask;
use rweb_protocol::route::RoutePattern;
use serde::Deserialize;

/// The most bytes the boot element's text may have (the frame and the input are most of it).
pub const MAX_BOOT_BYTES: usize = 8 << 20;

/// Why the boot data cannot start the page.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum BootError {
    /// It is larger than [`MAX_BOOT_BYTES`].
    TooLarge(usize),
    /// It is not the expected JSON object.
    Json(String),
    /// Its route does not parse.
    Route(String),
    /// Its capability mask has bits no capability has.
    Capabilities(u32),
    /// Its frame is not unpadded base64url.
    Frame,
    /// It names nothing that runs the page, or two things that do.
    Runs,
    /// Its module hash is not 64 lowercase hex digits.
    Module,
    /// Its module is larger than a guest may be.
    Size(u64),
    /// Its module was built for another contract.
    Contract(u32),
    /// Its module needs a vocabulary level this shell does not read.
    Level(u32),
    /// Its input is not unpadded base64url.
    Input,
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
            Self::Capabilities(bits) => {
                write!(f, "the boot data asks for unknown capabilities ({bits:#x})")
            }
            Self::Frame => f.write_str("the boot data's frame is not base64url"),
            Self::Runs => f.write_str("the boot data does not name one thing that runs the page"),
            Self::Module => f.write_str("the boot data's module is not a module hash"),
            Self::Size(n) => write!(
                f,
                "the boot data's module is {n} bytes, more than a guest may be"
            ),
            Self::Contract(c) => write!(
                f,
                "the page's guest was built for contract {c}; this shell implements contract {}",
                rweb_view::guest::CONTRACT
            ),
            Self::Level(l) => write!(
                f,
                "the page's guest needs view vocabulary level {l}; this shell reads up to {}",
                rweb_view::vocab::LEVEL
            ),
            Self::Input => f.write_str("the boot data's input is not base64url"),
            Self::Location { route, path } => {
                write!(f, "the page at `{path}` is not on its route `{route}`")
            }
        }
    }
}

impl std::error::Error for BootError {}

/// The guest a page's boot data names.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BootGuest {
    /// The module's hash: its address is `/_rweb/guest/<hash>`.
    pub module: ModuleHash,
    /// The module's size in bytes.
    pub size: u32,
    /// The contract it was built for (this shell's, [`rweb_view::guest::CONTRACT`]).
    pub contract: u32,
    /// The view vocabulary level it needs (at most [`rweb_view::vocab::LEVEL`]).
    pub level: u32,
    /// The page's input bytes.
    pub input: Vec<u8>,
}

impl BootGuest {
    /// The module's address (`/_rweb/guest/<hash>`).
    pub fn path(&self) -> String {
        rweb_protocol::http::guest_path(&self.module.0)
    }

    fn check(g: RawGuest) -> Result<Self, BootError> {
        let module = parse_hash(&g.module).ok_or(BootError::Module)?;
        let size = u32::try_from(g.size)
            .ok()
            .filter(|s| *s as usize <= GuestLimits::DEFAULT.max_module_bytes)
            .ok_or(BootError::Size(g.size))?;
        if g.contract != rweb_view::guest::CONTRACT {
            return Err(BootError::Contract(g.contract));
        }
        if g.level > rweb_view::vocab::LEVEL {
            return Err(BootError::Level(g.level));
        }
        let input = rweb_protocol::base64::decode(&g.input).ok_or(BootError::Input)?;
        Ok(Self {
            module,
            size,
            contract: g.contract,
            level: g.level,
            input,
        })
    }
}

/// What runs a page.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum BootRuns {
    /// A guest module, in the browser.
    Guest(BootGuest),
    /// Its server. The page has no instance there yet: the request for its frame stream makes
    /// one and brings its name.
    Server,
}

/// A page's boot data, checked.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BootData {
    /// The route pattern the page answered (`/orders/{id}/actions`).
    pub route: RoutePattern,
    /// The capabilities the page asks for.
    pub capabilities: CapabilityMask,
    /// The first frame's snapshot bytes, which the server wrote `<main>` from (`None`: `<main>`
    /// holds the document).
    pub frame: Option<Vec<u8>>,
    /// What runs the page.
    pub runs: BootRuns,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawBoot {
    route: String,
    capabilities: u32,
    #[serde(default)]
    frame: Option<String>,
    /// The guest that runs the page, or else `runs`.
    #[serde(default)]
    guest: Option<RawGuest>,
    #[serde(default)]
    runs: Option<RawRuns>,
}

/// What runs a page that no guest runs.
#[derive(Deserialize)]
#[serde(rename_all = "lowercase")]
enum RawRuns {
    Server,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawGuest {
    module: String,
    size: u64,
    contract: u32,
    level: u32,
    input: String,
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
        let capabilities = CapabilityMask::from_bits(raw.capabilities)
            .map_err(|_| BootError::Capabilities(raw.capabilities))?;
        let frame = match raw.frame {
            None => None,
            Some(f) => Some(rweb_protocol::base64::decode(&f).ok_or(BootError::Frame)?),
        };
        let runs = match (raw.guest, raw.runs) {
            (Some(guest), None) => BootRuns::Guest(BootGuest::check(guest)?),
            (None, Some(RawRuns::Server)) => BootRuns::Server,
            (None, None) | (Some(_), Some(_)) => return Err(BootError::Runs),
        };
        Ok(Self {
            route,
            capabilities,
            frame,
            runs,
        })
    }

    /// The route parameters of `path` (the location's path, without query), in route order,
    /// as the path has them: the boot data belongs to the document it is in, and a page moved
    /// by `history.pushState` or served under another path is not started from it.
    pub fn params(&self, path: &str) -> Result<Vec<(String, String)>, BootError> {
        match self.route.matches(path) {
            Some(params) => Ok(params
                .iter()
                .map(|(k, v)| (k.to_owned(), v.to_owned()))
                .collect()),
            None => Err(BootError::Location {
                route: self.route.as_str().to_owned(),
                path: path.chars().take(2048).collect(),
            }),
        }
    }
}

/// A module hash: exactly 64 lowercase hex digits.
fn parse_hash(hex: &str) -> Option<ModuleHash> {
    let bytes = hex.as_bytes();
    if bytes.len() != 64 {
        return None;
    }
    let digit = |b: u8| match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        _ => None,
    };
    let mut out = [0u8; 32];
    for (i, pair) in bytes.chunks(2).enumerate() {
        out[i] = digit(pair[0])? << 4 | digit(pair[1])?;
    }
    Some(ModuleHash(out))
}

#[cfg(test)]
mod tests {
    use super::*;

    const HASH: &str = "7f9118011d82c4fd32e9b62a80cc565a2ce1f4d740d6ecf1b2ea4526111935d5";

    fn good() -> String {
        format!(
            r#"{{"route":"/orders/{{id}}/actions","capabilities":0,"frame":"AQ","guest":{{"module":"{HASH}","size":152243,"contract":{},"level":{},"input":"AgM"}}}}"#,
            rweb_view::guest::CONTRACT,
            rweb_view::vocab::LEVEL
        )
    }

    #[test]
    fn the_servers_boot_data_reads_back() {
        let b = BootData::parse(&good()).unwrap();
        assert_eq!(b.route.as_str(), "/orders/{id}/actions");
        assert_eq!(b.capabilities, CapabilityMask::EMPTY);
        assert_eq!(b.frame.as_deref(), Some(&[1][..]));
        let BootRuns::Guest(guest) = &b.runs else {
            panic!("{b:?}")
        };
        assert_eq!(guest.module.to_string(), HASH);
        assert_eq!(guest.path(), format!("/_rweb/guest/{HASH}"));
        assert_eq!(guest.size, 152243);
        assert_eq!(guest.input, [2, 3]);
        assert_eq!(
            b.params("/orders/7/actions").unwrap(),
            [("id".to_owned(), "7".to_owned())]
        );
        assert!(matches!(
            b.params("/orders/7"),
            Err(BootError::Location { .. })
        ));
        // Without a frame.
        let none = good().replace(r#""frame":"AQ","#, "");
        assert_eq!(BootData::parse(&none).unwrap().frame, None);
    }

    /// The boot data of a page that runs on its server.
    const SERVER: &str =
        r#"{"route":"/orders/{id}/actions","capabilities":0,"frame":"AQ","runs":"server"}"#;

    #[test]
    fn a_page_its_server_runs_names_no_guest() {
        let b = BootData::parse(SERVER).unwrap();
        assert_eq!(b.route.as_str(), "/orders/{id}/actions");
        assert_eq!(b.frame.as_deref(), Some(&[1][..]));
        assert_eq!(b.runs, BootRuns::Server);
        // Exactly one thing runs a page, and it is one this shell knows.
        let nothing = SERVER.replace(r#","runs":"server""#, "");
        assert_eq!(BootData::parse(&nothing), Err(BootError::Runs));
        let both = good().replace(r#""guest":"#, r#""runs":"server","guest":"#);
        assert_eq!(BootData::parse(&both), Err(BootError::Runs));
        for other in [r#""guest""#, r#""Server""#, r#"["server"]"#, "1"] {
            let text = SERVER.replace(r#""server""#, other);
            let found = BootData::parse(&text);
            assert!(
                matches!(found, Err(BootError::Json(_))),
                "{text}: {found:?}"
            );
        }
        // It carries no name of an instance: one in the HTML would be anybody's who reads it.
        let named = SERVER.replace(r#""runs":"#, r#""token":"t","runs":"#);
        assert!(matches!(BootData::parse(&named), Err(BootError::Json(_))));
    }

    type Expect = fn(&BootError) -> bool;

    #[test]
    fn hostile_boot_data_is_an_error_not_a_panic() {
        let g = good();
        let with = |from: &str, to: &str| {
            assert!(g.contains(from), "{from}");
            g.replace(from, to)
        };
        let upper = HASH.to_uppercase();
        let cases: Vec<(String, Expect)> = vec![
            (String::new(), |e| matches!(e, BootError::Json(_))),
            ("null".into(), |e| matches!(e, BootError::Json(_))),
            ("[]".into(), |e| matches!(e, BootError::Json(_))),
            ("{".into(), |e| matches!(e, BootError::Json(_))),
            // The old shape: no guest.
            (
                r#"{"route":"/a","entry":{"module":"m","function":"f"},"capabilities":0,"props":""}"#
                    .into(),
                |e| matches!(e, BootError::Json(_)),
            ),
            // Every field, missing or of another type, or one more.
            (with(r#""route":"/orders/{id}/actions","#, ""), |e| {
                matches!(e, BootError::Json(_))
            }),
            (with(r#""capabilities":0,"#, ""), |e| {
                matches!(e, BootError::Json(_))
            }),
            (with(r#""capabilities":0"#, r#""capabilities":-1"#), |e| {
                matches!(e, BootError::Json(_))
            }),
            (
                with(r#""capabilities":0"#, r#""capabilities":4294967296"#),
                |e| matches!(e, BootError::Json(_)),
            ),
            (
                with(r#""capabilities":0"#, r#""capabilities":2147483648"#),
                |e| matches!(e, BootError::Capabilities(_)),
            ),
            (with(r#""frame":"AQ""#, r#""frame":1"#), |e| {
                matches!(e, BootError::Json(_))
            }),
            (with(r#""frame":"AQ""#, r#""frame":"AQ==""#), |e| {
                *e == BootError::Frame
            }),
            (with(r#""frame":"AQ""#, r#""frame":"A+""#), |e| {
                *e == BootError::Frame
            }),
            (with(r#""route":"/orders"#, r#""route":"orders"#), |e| {
                matches!(e, BootError::Route(_))
            }),
            (with(&format!(r#""module":"{HASH}""#), r#""module":"ab""#), |e| {
                *e == BootError::Module
            }),
            (with(HASH, &upper), |e| *e == BootError::Module),
            (with(HASH, &format!("{}g", &HASH[..63])), |e| {
                *e == BootError::Module
            }),
            (with(HASH, &format!("{HASH}00")), |e| *e == BootError::Module),
            (with(r#""size":152243"#, r#""size":16777217"#), |e| {
                *e == BootError::Size(16777217)
            }),
            (with(r#""size":152243"#, r#""size":-1"#), |e| {
                matches!(e, BootError::Json(_))
            }),
            (with(r#""size":152243"#, r#""size":1.5"#), |e| {
                matches!(e, BootError::Json(_))
            }),
            (
                with(
                    &format!(r#""contract":{}"#, rweb_view::guest::CONTRACT),
                    r#""contract":2"#,
                ),
                |e| *e == BootError::Contract(2),
            ),
            (
                with(
                    &format!(r#""level":{}"#, rweb_view::vocab::LEVEL),
                    r#""level":4000"#,
                ),
                |e| *e == BootError::Level(4000),
            ),
            (with(r#""input":"AgM""#, r#""input":"AgM=""#), |e| {
                *e == BootError::Input
            }),
            (with(r#""input":"AgM""#, r#""input":null"#), |e| {
                matches!(e, BootError::Json(_))
            }),
            (with(r#","input":"AgM""#, ""), |e| {
                matches!(e, BootError::Json(_))
            }),
            (with(r#""input":"AgM""#, r#""input":"AgM","extra":1"#), |e| {
                matches!(e, BootError::Json(_))
            }),
            (with(r#""capabilities":0"#, r#""capabilities":0,"props":"""#), |e| {
                matches!(e, BootError::Json(_))
            }),
            (
                format!("{}{}", g, " ".repeat(MAX_BOOT_BYTES)),
                |e| matches!(e, BootError::TooLarge(_)),
            ),
        ];
        for (text, expect) in cases {
            let short: String = text.chars().take(200).collect();
            match BootData::parse(&text) {
                Ok(b) => panic!("accepted {short}: {b:?}"),
                Err(e) => assert!(expect(&e), "{short}: {e:?}"),
            }
        }
    }
}
