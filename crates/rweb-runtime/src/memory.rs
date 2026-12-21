//! Per-tab memory accounting.
//!
//! A guest's own memory is bounded by its engine ([`crate::guest::GuestLimits`]). What a tab
//! holds besides is the runtime's: the page it shows (a data page's document or scene, or the
//! input and first frame of a page held for its guest), the data pages kept for back and
//! forward, and the answers fetched ahead of a navigation. [`MemoryUse`] counts those bytes for
//! one tab, and the GPU memory its 3D view holds (read from the GPU quota's ledger, the one
//! place that counts it); [`pressure`] is the one place that compares them with the tab's
//! [`MemoryLimits`]. Every count is computed from what the tab holds, never kept on the side,
//! so the accounting cannot drift from the contents.

use crate::limits::MemoryLimits;

/// The bytes one tab holds, by kind.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct MemoryUse {
    /// The page shown: a data page's encoded data, or a held page's input and first frame.
    pub page: usize,
    /// Data pages kept for back and forward.
    pub history: usize,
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
        self.page + self.history + self.ahead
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pressure_is_decided_against_both_bounds_and_leaves_the_gpu_out() {
        let limits = MemoryLimits::new(100, 200);
        let mut used = MemoryUse {
            page: 50,
            gpu: 1 << 30,
            ..Default::default()
        };
        assert_eq!(pressure(&used, &limits), Pressure::Normal);
        used.history = 60;
        assert_eq!(pressure(&used, &limits), Pressure::Soft);
        used.ahead = 100;
        assert_eq!(pressure(&used, &limits), Pressure::Hard);
        assert_eq!(used.total(), 210);
    }
}
