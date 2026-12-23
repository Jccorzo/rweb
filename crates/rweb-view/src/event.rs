//! Events: what a reader sends back to the producer, as records of the same form as a batch's
//! (`tag, length, payload`), each payload starting with the node's id: a timer's, which is about
//! no node, with the timer's number in its place.

use std::num::NonZeroU32;

use crate::control::{ControlValue, Field};
use crate::error::{Error, ErrorKind};
use crate::limits::Limits;
use crate::list::RowRange;
use crate::op::NodeId;
use crate::vocab::event;
use crate::wire::{Reader, len_u32, put_uleb, skippable, uleb_len};

/// One event.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Event {
    /// The node was clicked or activated.
    Click {
        /// The node.
        node: NodeId,
    },
    /// A text input's value, sent as its report mode says.
    Value {
        /// The text input.
        node: NodeId,
        /// Its edit count when the value was read.
        edits: u32,
        /// Its value.
        value: String,
    },
    /// The user changed a checkbox, switch, radio group or select.
    Change {
        /// The control.
        node: NodeId,
        /// Its edit count after the change.
        edits: u32,
        /// Its new state.
        value: ControlValue,
    },
    /// The user submitted a form.
    Submit {
        /// The form.
        node: NodeId,
        /// Every named control in it, in tree order.
        fields: Vec<Field>,
    },
    /// A list needs other rows than it holds, for where the user scrolled to.
    Viewport {
        /// The list.
        node: NodeId,
        /// The rows it should hold.
        rows: RowRange,
    },
    /// The time of a timer the page started came ([`crate::guest::Command::StartTimer`]).
    Timer {
        /// The timer: the number of the request that started it.
        timer: NonZeroU32,
    },
    /// An event this reader does not know whose tag says it may be skipped: kept, and for the
    /// receiver to ignore.
    Unknown {
        /// Its tag (odd).
        tag: u32,
        /// The node.
        node: NodeId,
        /// The rest of its payload.
        payload: Vec<u8>,
    },
}

impl Event {
    /// Its record tag.
    pub fn tag(&self) -> u32 {
        match self {
            Self::Click { .. } => event::CLICK,
            Self::Value { .. } => event::VALUE,
            Self::Change { .. } => event::CHANGE,
            Self::Submit { .. } => event::SUBMIT,
            Self::Viewport { .. } => event::VIEWPORT,
            Self::Timer { .. } => event::TIMER,
            Self::Unknown { tag, .. } => *tag,
        }
    }

    /// Its node: `None` for a timer, which is the page's.
    pub fn node(&self) -> Option<NodeId> {
        match self {
            Self::Click { node }
            | Self::Value { node, .. }
            | Self::Change { node, .. }
            | Self::Submit { node, .. }
            | Self::Viewport { node, .. }
            | Self::Unknown { node, .. } => Some(*node),
            Self::Timer { .. } => None,
        }
    }

    /// The integer its payload starts with.
    fn about(&self) -> u32 {
        match self {
            Self::Click { node }
            | Self::Value { node, .. }
            | Self::Change { node, .. }
            | Self::Submit { node, .. }
            | Self::Viewport { node, .. }
            | Self::Unknown { node, .. } => node.get(),
            Self::Timer { timer } => timer.get(),
        }
    }

    /// The bytes of its payload after the integer it starts with.
    fn rest(&self) -> Vec<u8> {
        let mut out = Vec::new();
        match self {
            Self::Click { .. } | Self::Timer { .. } => {}
            Self::Value { edits, value, .. } => {
                put_uleb(&mut out, *edits);
                out.extend_from_slice(value.as_bytes());
            }
            Self::Change { edits, value, .. } => {
                put_uleb(&mut out, *edits);
                value.encode_into(&mut out);
            }
            Self::Submit { fields, .. } => {
                put_uleb(&mut out, len_u32(fields.len()));
                for f in fields {
                    f.encode_into(&mut out);
                }
            }
            Self::Viewport { rows, .. } => {
                put_uleb(&mut out, rows.first);
                put_uleb(&mut out, rows.last);
            }
            Self::Unknown { payload, .. } => out.extend_from_slice(payload),
        }
        out
    }

    /// The length of its payload: what [`Limits::max_submit_bytes`] bounds for a submit.
    pub fn payload_len(&self) -> usize {
        uleb_len(self.about()) + self.rest().len()
    }

    /// Appends its record to `out`.
    pub fn encode_into(&self, out: &mut Vec<u8>) {
        let rest = self.rest();
        let about = self.about();
        put_uleb(out, self.tag());
        put_uleb(out, len_u32(uleb_len(about) + rest.len()));
        put_uleb(out, about);
        out.extend_from_slice(&rest);
    }
}

/// The bytes of `events`, in order.
pub fn encode_events(events: &[Event]) -> Vec<u8> {
    let mut out = Vec::new();
    for e in events {
        e.encode_into(&mut out);
    }
    out
}

/// The events in `bytes`, with the batch limits (bytes, and records as operations) and the
/// bounds on forms: a value within [`Limits::max_input_bytes`], names and chosen values within
/// [`Limits::max_value_bytes`], a submit within [`Limits::max_submit_bytes`] and
/// [`Limits::max_form_controls`] fields. A viewport's rows are any two numbers: whether its list
/// has them is [`crate::control::taken`]'s to say.
pub fn decode_events(bytes: &[u8], limits: &Limits) -> Result<Vec<Event>, Error> {
    if bytes.len() > limits.max_batch_bytes {
        return Err(Error {
            offset: 0,
            kind: ErrorKind::BatchTooLarge {
                bytes: bytes.len(),
                limit: limits.max_batch_bytes,
            },
        });
    }
    let mut r = Reader::new(bytes, 0);
    let mut out = Vec::new();
    while !r.is_empty() {
        if out.len() >= limits.max_ops {
            return Err(r.error(ErrorKind::TooManyOps {
                limit: limits.max_ops,
            }));
        }
        let rec = r.record()?;
        let mut p = rec.payload;
        let known = matches!(
            rec.tag,
            event::CLICK
                | event::VALUE
                | event::CHANGE
                | event::SUBMIT
                | event::VIEWPORT
                | event::TIMER
        );
        if !skippable(rec.tag) && !known {
            return Err(Error {
                offset: rec.offset,
                kind: ErrorKind::UnknownRecord { tag: rec.tag },
            });
        }
        let at = p.offset();
        let node = NodeId::new(p.uleb()?).ok_or(Error {
            offset: at,
            kind: ErrorKind::ZeroId,
        })?;
        out.push(match rec.tag {
            event::CLICK => {
                if !p.is_empty() {
                    return Err(p.error(ErrorKind::TrailingBytes));
                }
                Event::Click { node }
            }
            event::VALUE => {
                let edits = p.uleb()?;
                let value = string(&mut p, None, limits.max_input_bytes, true)?;
                Event::Value { node, edits, value }
            }
            event::CHANGE => {
                let edits = p.uleb()?;
                let value = ControlValue::decode(&mut p, limits)?;
                if !p.is_empty() {
                    return Err(p.error(ErrorKind::TrailingBytes));
                }
                Event::Change { node, edits, value }
            }
            event::SUBMIT => {
                let len = rec.payload.clone().rest().len();
                if len > limits.max_submit_bytes {
                    return Err(Error {
                        offset: rec.offset,
                        kind: ErrorKind::SubmitTooLarge {
                            bytes: len,
                            limit: limits.max_submit_bytes,
                        },
                    });
                }
                let at = p.offset();
                let count = p.uleb()? as usize;
                if count > limits.max_form_controls {
                    return Err(Error {
                        offset: at,
                        kind: ErrorKind::TooManyControls {
                            form: node,
                            limit: limits.max_form_controls,
                        },
                    });
                }
                let mut fields = Vec::with_capacity(count.min(p.clone().rest().len()));
                for _ in 0..count {
                    fields.push(Field::decode(&mut p, limits)?);
                }
                if !p.is_empty() {
                    return Err(p.error(ErrorKind::TrailingBytes));
                }
                Event::Submit { node, fields }
            }
            event::VIEWPORT => {
                let (first, last) = (p.uleb()?, p.uleb()?);
                if !p.is_empty() {
                    return Err(p.error(ErrorKind::TrailingBytes));
                }
                Event::Viewport {
                    node,
                    rows: RowRange { first, last },
                }
            }
            event::TIMER => {
                if !p.is_empty() {
                    return Err(p.error(ErrorKind::TrailingBytes));
                }
                Event::Timer {
                    timer: node.number(),
                }
            }
            tag => Event::Unknown {
                tag,
                node,
                payload: p.rest().to_vec(),
            },
        });
    }
    Ok(out)
}

/// A string: `Some(len)` bytes, or the rest when `None`; at most `limit` bytes. `input` says
/// which error a long one is: a text input's value, or another string.
pub(crate) fn string(
    p: &mut Reader<'_>,
    len: Option<usize>,
    limit: usize,
    input: bool,
) -> Result<String, Error> {
    let at = p.offset();
    let n = len.unwrap_or_else(|| p.clone().rest().len());
    if n > limit {
        return Err(Error {
            offset: at,
            kind: if input {
                ErrorKind::InputTooLong { bytes: n, limit }
            } else {
                ErrorKind::ValueTooLong { bytes: n, limit }
            },
        });
    }
    let bytes = p.take(n)?;
    std::str::from_utf8(bytes)
        .map(str::to_owned)
        .map_err(|_| Error {
            offset: at,
            kind: ErrorKind::InvalidUtf8,
        })
}
