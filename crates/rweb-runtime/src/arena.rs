//! Per-tab memory accounting.
//!
//! The interpreter bounds the heap of each run itself ([`hot_ui::EvalLimits::max_heap_bytes`]).
//! What outlives a run is the runtime's: compiled module sources, decoded props, the pages
//! kept for back and forward, the origin's symbol cache, and the answers fetched ahead of a
//! navigation that the tab holds. [`MemoryUse`] counts those bytes
//! for one tab, and the GPU memory its 3D view holds (read from the GPU quota's ledger, the
//! one place that counts it); [`pressure`] is the one place that compares them with the tab's
//! [`MemoryLimits`]. Every count is computed from what the tab holds, never kept on the side,
//! so the accounting cannot drift from the contents.

use hot_ui::HotVal;

use crate::limits::MemoryLimits;

/// The bytes one tab holds, by kind.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct MemoryUse {
    /// Module sources of the page shown (and of a page loading).
    pub code: usize,
    /// Decoded props of the page shown.
    pub props: usize,
    /// Module sources and props of pages kept for back and forward.
    pub history: usize,
    /// The origin's symbol cache.
    pub cache: usize,
    /// Answers fetched ahead of a navigation and held (see [`crate::ahead`]): the first thing
    /// dropped when the tab is over its soft bound.
    pub ahead: usize,
    /// GPU memory: the 3D view's models, textures and frames. Bounded on its own by the
    /// origin's GPU budget (the quota ledger refuses before anything is created), so it is not
    /// part of [`MemoryUse::total`] or of [`pressure`].
    pub gpu: usize,
}

impl MemoryUse {
    /// The CPU-side bytes: everything but [`MemoryUse::gpu`].
    pub fn total(&self) -> usize {
        self.code + self.props + self.history + self.cache + self.ahead
    }
}

/// Where a tab stands against its bounds.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Pressure {
    /// Under the soft bound.
    Normal,
    /// Over the soft bound: trim.
    Soft,
    /// Over the hard bound: the page cannot stay.
    Hard,
}

/// The tab's pressure for `used`.
pub fn pressure(used: &MemoryUse, limits: &MemoryLimits) -> Pressure {
    let total = used.total();
    if total > limits.hard_bytes {
        Pressure::Hard
    } else if total > limits.soft_bytes {
        Pressure::Soft
    } else {
        Pressure::Normal
    }
}

/// The heap bound for one run: the configured bound, or what is left under the hard bound if
/// that is less (at least 64 KiB, so a run that fails says why).
pub fn run_heap_bound(used: &MemoryUse, limits: &MemoryLimits, configured: usize) -> usize {
    let left = limits.hard_bytes.saturating_sub(used.total());
    configured.min(left).max(64 * 1024)
}

/// An estimate of the bytes `v` holds: its payload plus a fixed cost per value.
pub fn value_bytes(v: &HotVal) -> usize {
    const SLOT: usize = 32;
    SLOT + match v {
        HotVal::Str(s) => s.len(),
        HotVal::List(items) => items.iter().map(value_bytes).sum(),
        HotVal::Tuple(items) => items.iter().map(value_bytes).sum(),
        HotVal::Opt(Some(inner)) => value_bytes(inner),
        HotVal::Struct(s) => s.fields.iter().map(|(n, v)| n.len() + value_bytes(v)).sum(),
        HotVal::Enum { fields, .. } => match fields {
            hot_ui::EnumFields::Unit => 0,
            hot_ui::EnumFields::Tuple(items) => items.iter().map(value_bytes).sum(),
            hot_ui::EnumFields::Named(items) => {
                items.iter().map(|(n, v)| n.len() + value_bytes(v)).sum()
            }
        },
        _ => 0,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pressure_is_decided_against_both_bounds() {
        let limits = MemoryLimits::new(100, 200);
        let mut used = MemoryUse {
            code: 50,
            ..Default::default()
        };
        assert_eq!(pressure(&used, &limits), Pressure::Normal);
        used.history = 60;
        assert_eq!(pressure(&used, &limits), Pressure::Soft);
        used.cache = 100;
        assert_eq!(pressure(&used, &limits), Pressure::Hard);
        assert_eq!(run_heap_bound(&used, &limits, 1 << 30), 64 * 1024);
        let used = MemoryUse::default();
        assert_eq!(
            run_heap_bound(&used, &MemoryLimits::new(1 << 20, 1 << 30), 1 << 20),
            1 << 20
        );
    }

    #[test]
    fn value_bytes_counts_nested_payloads() {
        let small = value_bytes(&HotVal::str("ab"));
        let list = value_bytes(&HotVal::list(vec![HotVal::str("ab"), HotVal::str("ab")]));
        assert_eq!(list, 32 + 2 * small);
    }
}
