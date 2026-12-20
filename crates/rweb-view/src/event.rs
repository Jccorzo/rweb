//! Events: what a reader sends back to the producer, as records of the same form as a batch's
//! (`tag, length, payload`), each payload starting with the node's id.

use crate::error::{Error, ErrorKind};
use crate::limits::Limits;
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
            Self::Unknown { tag, .. } => *tag,
        }
    }

    /// Its node.
    pub fn node(&self) -> NodeId {
        match self {
            Self::Click { node } | Self::Unknown { node, .. } => *node,
        }
    }

    /// Appends its record to `out`.
    pub fn encode_into(&self, out: &mut Vec<u8>) {
        let rest: &[u8] = match self {
            Self::Click { .. } => &[],
            Self::Unknown { payload, .. } => payload,
        };
        let node = self.node().get();
        put_uleb(out, self.tag());
        put_uleb(out, len_u32(uleb_len(node) + rest.len()));
        put_uleb(out, node);
        out.extend_from_slice(rest);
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

/// The events in `bytes`, with the batch limits (bytes, and records as operations).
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
        if !skippable(rec.tag) && rec.tag != event::CLICK {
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
            tag => Event::Unknown {
                tag,
                node,
                payload: p.rest().to_vec(),
            },
        });
    }
    Ok(out)
}
