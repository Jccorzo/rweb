//! What a page leaves the one that is loaded again at its address: why it was, and what the user
//! had entered. The two are different documents, so the state of the tab's history entry holds it
//! in between, as one text ([`crate::Platform::keep`]): written right before the page is loaded
//! again, never when it is left, and taken away by the next shell that starts there, whatever
//! becomes of it, or by the loader when none can. A load that brings something else leaves it to
//! no other visit: it goes with its entry, which the browser clears when the address leads
//! elsewhere.
//!
//! Any script of the page's origin can write there. What is read is therefore checked as
//! anything that comes from outside is: its size, then its form, then the snapshot in it, within
//! the view format's limits, by the reader every snapshot goes through. A script that put
//! something else there can fill in a form of its own page with it, as it could without the
//! shell.

use std::fmt;

use rweb_host::guest::{loaded_again, started_again};
use rweb_protocol::base64;
use rweb_view::control::Restarted;
use rweb_view::{Controls, Left, Limits, Tree};

/// The most bytes what the user entered may take, as [`Controls::entered`] writes it: about what
/// one form can submit.
pub const MAX_ENTERED_BYTES: usize = 1 << 20;

/// The longest address a page is loaded again at.
pub const MAX_ADDRESS_BYTES: usize = 8 << 10;

/// The most bytes of the whole text.
const MAX_TEXT_BYTES: usize = MAX_ENTERED_BYTES.div_ceil(3) * 4 + MAX_ADDRESS_BYTES + 16;

/// What the page before leaves the one that is loaded again.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Handover {
    /// The address both are at: its path and query.
    pub address: String,
    /// The server that ran the page no longer had it. Otherwise the page was loaded again for
    /// another reason: it was left and shown again, or its code was older than its server's.
    pub gone: bool,
    /// What the user had entered in it, if anything ([`Controls::entered`]).
    pub entered: Option<Vec<u8>>,
}

/// Why a text is not a [`Handover`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HandoverError {
    /// It is larger than one can be.
    TooLarge(usize),
    /// It is not written as one.
    Form,
}

impl fmt::Display for HandoverError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::TooLarge(n) => write!(f, "it is {n} bytes, more than {MAX_TEXT_BYTES}"),
            Self::Form => f.write_str("it is not written as the shell writes it"),
        }
    }
}

impl std::error::Error for HandoverError {}

const GONE: &str = "gone";
const AGAIN: &str = "again";

impl Handover {
    /// It as a text: the reason, the address, and what was entered in base64url, each on a line.
    /// `None` when it is larger than [`MAX_ENTERED_BYTES`] and [`MAX_ADDRESS_BYTES`] allow:
    /// nothing is cut.
    pub fn write(&self) -> Option<String> {
        let entered = self.entered.as_deref().unwrap_or_default();
        let fits = entered.len() <= MAX_ENTERED_BYTES && self.address.len() <= MAX_ADDRESS_BYTES;
        let why = if self.gone { GONE } else { AGAIN };
        fits.then(|| format!("{why}\n{}\n{}", self.address, base64::encode(entered)))
    }

    /// Reads such a text.
    pub fn read(text: &str) -> Result<Self, HandoverError> {
        if text.len() > MAX_TEXT_BYTES {
            return Err(HandoverError::TooLarge(text.len()));
        }
        let mut lines = text.splitn(3, '\n');
        let (Some(why), Some(address), Some(entered)) = (lines.next(), lines.next(), lines.next())
        else {
            return Err(HandoverError::Form);
        };
        let gone = match why {
            GONE => true,
            AGAIN => false,
            _ => return Err(HandoverError::Form),
        };
        let entered = base64::decode(entered).ok_or(HandoverError::Form)?;
        Ok(Self {
            address: address.to_owned(),
            gone,
            entered: (!entered.is_empty()).then_some(entered),
        })
    }
}

/// What a page that was loaded again has of the one before, in the shell's state.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Again {
    /// As [`Handover::gone`]. Such a page is not loaded again for that reason: once per
    /// navigation.
    pub gone: bool,
    /// What the user had entered.
    pub entered: Entered,
}

/// Where what the user had entered in the page before is.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Entered {
    /// As it was handed over ([`Handover::entered`]): this page shows no frame yet that it could
    /// be put in.
    Waits(Vec<u8>),
    /// In this page's controls, but for these, which have no place in it.
    Placed(Vec<Left>),
}

impl From<Handover> for Again {
    fn from(left: Handover) -> Self {
        let nothing = || Entered::Placed(Vec::new());
        Self {
            gone: left.gone,
            entered: left.entered.map_or_else(nothing, Entered::Waits),
        }
    }
}

impl Again {
    /// What the user had entered that is in no control of this page.
    pub fn left(&self) -> Vec<Left> {
        match &self.entered {
            Entered::Placed(left) => left.clone(),
            Entered::Waits(entered) => place(entered, &Tree::new()).left,
        }
    }

    /// What the page says of what it has no place for, if there is any.
    pub fn lost(&self) -> Option<String> {
        let some = !self.left().is_empty();
        some.then(|| self.notice()).flatten()
    }

    /// What the page says of it, if it has something to say.
    pub fn notice(&self) -> Option<String> {
        let left = self.left();
        if self.gone {
            Some(started_again(&left))
        } else {
            (!left.is_empty()).then(|| loaded_again(&left))
        }
    }
}

/// The controls of `frame`, the first one a page that was loaded again shows, with what the user
/// had `entered` in the page before ([`Controls::restarted_from`]). What is no snapshot is
/// nothing they entered.
pub fn place(entered: &[u8], frame: &Tree) -> Restarted {
    Controls::restarted_from(entered, frame, &Limits::DEFAULT)
        .unwrap_or_else(|_| Controls::waiting().restarted(&Tree::new(), frame))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_handover_is_read_as_it_was_written() {
        for (gone, entered) in [
            (true, None),
            (false, Some(b"\x00\xffentered\n".to_vec())),
            (true, Some(vec![7; MAX_ENTERED_BYTES])),
        ] {
            let left = Handover {
                address: "/orders/1/delivery?x=%0A".into(),
                gone,
                entered,
            };
            assert_eq!(Handover::read(&left.write().unwrap()), Ok(left));
        }
    }

    #[test]
    fn what_is_over_its_bounds_is_not_written_and_not_read() {
        let of = |address: usize, entered: usize| Handover {
            address: "a".repeat(address),
            gone: true,
            entered: Some(vec![1; entered]),
        };
        assert!(of(MAX_ADDRESS_BYTES, MAX_ENTERED_BYTES).write().is_some());
        assert_eq!(of(1, MAX_ENTERED_BYTES + 1).write(), None);
        assert_eq!(of(MAX_ADDRESS_BYTES + 1, 1).write(), None);
        let long = "x".repeat(MAX_TEXT_BYTES + 1);
        let refused = HandoverError::TooLarge(long.len());
        assert_eq!(Handover::read(&long), Err(refused));
    }

    #[test]
    fn a_text_that_is_no_handover_is_refused() {
        for text in [
            "",
            "1",
            "gone",
            "gone\n/a",
            "Gone\n/a\n",
            "gone \n/a\n",
            "gone\n/a\nAA==",
            "gone\n/a\nAA\n",
            "again\n/a\n!",
        ] {
            assert_eq!(Handover::read(text), Err(HandoverError::Form), "{text:?}");
        }
    }

    #[test]
    fn what_is_no_snapshot_is_nothing_the_user_entered() {
        let again = Again {
            gone: false,
            entered: Entered::Waits(b"no snapshot".to_vec()),
        };
        assert_eq!((again.left(), again.notice()), (vec![], None));
    }
}
