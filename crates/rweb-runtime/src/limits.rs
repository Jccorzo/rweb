//! Every bound the runtime enforces, in one value.
//!
//! All network input and all page code is hostile: each byte count, item count and step count
//! that a server or a page could grow has a bound here. [`RuntimeLimits::DEFAULT`] is what a
//! browser uses unless its embedder says otherwise; `docs/RUNTIME.md` lists the values.

use hot_ui::{EvalLimits, WireLimits};
use rweb_protocol::FrameLimits;

/// The bytes one tab may hold before the runtime trims it, and before it gives up on the page.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct MemoryLimits {
    /// Above this many accounted bytes the tab is trimmed: compiled code and props of history
    /// entries are dropped (they are fetched again on back and forward), then the origin's
    /// symbol cache is shrunk to the pages that are live.
    pub soft_bytes: usize,
    /// Above this many accounted bytes, after trimming, the page fails with an out-of-memory
    /// error page. Each interpreted run's heap bound is also at most what is left under it.
    pub hard_bytes: usize,
}

impl MemoryLimits {
    /// 48 MiB soft, 96 MiB hard.
    pub const DEFAULT: Self = Self {
        soft_bytes: 48 * 1024 * 1024,
        hard_bytes: 96 * 1024 * 1024,
    };

    /// With these two bounds. A soft bound above the hard one is lowered to it.
    pub const fn new(soft_bytes: usize, hard_bytes: usize) -> Self {
        let soft_bytes = if soft_bytes > hard_bytes {
            hard_bytes
        } else {
            soft_bytes
        };
        Self {
            soft_bytes,
            hard_bytes,
        }
    }
}

impl Default for MemoryLimits {
    fn default() -> Self {
        Self::DEFAULT
    }
}

/// The runtime's bounds. Start from [`RuntimeLimits::DEFAULT`] and change fields with the
/// `with_*` methods; fields may be added in later versions.
#[derive(Clone, Copy, Debug)]
#[non_exhaustive]
pub struct RuntimeLimits {
    /// The interpreter's bounds for one render pass, one event callback and one async step:
    /// instructions, call depth, collection and string sizes, and heap bytes (lowered further
    /// to what the tab's hard memory bound leaves); and its bounds on tasks, which every
    /// backend's tasks meet where they are made: live tasks per page
    /// ([`EvalLimits::max_live_tasks`]) and tasks spawned one from another without waiting
    /// for the host ([`EvalLimits::max_task_chain`]).
    pub eval: EvalLimits,
    /// The frame decoder's bounds for page streams and conflict streams.
    pub frames: FrameLimits,
    /// The bounds for decoding props and server function results into interpreter values.
    pub wire: WireLimits,
    /// Most items one load may fetch from the symbol endpoint.
    pub max_symbol_fetches: usize,
    /// Largest item source the symbol endpoint may send.
    pub max_symbol_bytes: usize,
    /// Largest server function response body (a `200` or an error body).
    pub max_rpc_response_bytes: usize,
    /// Most history entries a tab keeps.
    pub max_history: usize,
    /// Bytes of item sources an origin's symbol cache keeps.
    pub cache_budget_bytes: usize,
    /// Bytes of keys and values an origin's key-value store keeps.
    pub max_kv_bytes: usize,
    /// Bytes of printed text a tab's console keeps (see [`crate::console`]); the oldest lines
    /// go first.
    pub max_console_bytes: usize,
    /// Per-tab memory bounds.
    pub memory: MemoryLimits,
    /// Bytes of GPU memory (textures, buffers, render targets) all tabs of one origin may
    /// hold at once.
    pub gpu_budget_bytes: u64,
    /// Largest 3D model file a page may load.
    pub max_model_bytes: usize,
    /// The bounds of guest pages (see [`crate::guest`]).
    pub guest: crate::guest::GuestLimits,
    /// The bounds of fetching pages ahead of a navigation (see [`crate::ahead`]).
    pub ahead: crate::ahead::AheadLimits,
}

impl RuntimeLimits {
    /// The defaults: hot-ui's [`EvalLimits::DEFAULT`] with at most 64 live tasks per page (and
    /// its chains of at most 10,000 busy spawns), the protocol's [`FrameLimits::DEFAULT`],
    /// hot-ui's [`WireLimits::DEFAULT`], 256 symbol fetches of at most 1 MiB each, 16 MiB server
    /// function responses, 50 history entries, a 32 MiB symbol cache and a 1 MiB key-value
    /// store per origin, a 64 KiB console per tab, [`MemoryLimits::DEFAULT`], 64 MiB of GPU
    /// memory per origin, 32 MiB model files, [`crate::guest::GuestLimits::DEFAULT`] and
    /// [`crate::ahead::AheadLimits::DEFAULT`].
    pub const DEFAULT: Self = Self {
        eval: EvalLimits::DEFAULT.with_max_live_tasks(64),
        frames: FrameLimits::DEFAULT,
        wire: WireLimits::DEFAULT,
        max_symbol_fetches: 256,
        max_symbol_bytes: 1024 * 1024,
        max_rpc_response_bytes: 16 * 1024 * 1024,
        max_history: 50,
        cache_budget_bytes: 32 * 1024 * 1024,
        max_kv_bytes: 1024 * 1024,
        max_console_bytes: 64 * 1024,
        memory: MemoryLimits::DEFAULT,
        gpu_budget_bytes: rweb_3d::quota::DEFAULT_BUDGET_BYTES,
        max_model_bytes: rweb_3d::loader::GltfLimits::DEFAULT.max_file_bytes,
        guest: crate::guest::GuestLimits::DEFAULT,
        ahead: crate::ahead::AheadLimits::DEFAULT,
    };

    /// With different interpreter bounds.
    #[must_use]
    pub const fn with_eval(mut self, eval: EvalLimits) -> Self {
        self.eval = eval;
        self
    }

    /// With different frame decoder bounds.
    #[must_use]
    pub const fn with_frames(mut self, frames: FrameLimits) -> Self {
        self.frames = frames;
        self
    }

    /// With different value decoding bounds.
    #[must_use]
    pub const fn with_wire(mut self, wire: WireLimits) -> Self {
        self.wire = wire;
        self
    }

    /// With a different bound on symbol fetches per load.
    #[must_use]
    pub const fn with_max_symbol_fetches(mut self, n: usize) -> Self {
        self.max_symbol_fetches = n;
        self
    }

    /// With a different bound on one fetched item's size.
    #[must_use]
    pub const fn with_max_symbol_bytes(mut self, n: usize) -> Self {
        self.max_symbol_bytes = n;
        self
    }

    /// With a different bound on server function response bodies.
    #[must_use]
    pub const fn with_max_rpc_response_bytes(mut self, n: usize) -> Self {
        self.max_rpc_response_bytes = n;
        self
    }

    /// With a different bound on history entries.
    #[must_use]
    pub const fn with_max_history(mut self, n: usize) -> Self {
        self.max_history = n;
        self
    }

    /// With a different symbol cache budget per origin.
    #[must_use]
    pub const fn with_cache_budget_bytes(mut self, n: usize) -> Self {
        self.cache_budget_bytes = n;
        self
    }

    /// With a different key-value store bound per origin.
    #[must_use]
    pub const fn with_max_kv_bytes(mut self, n: usize) -> Self {
        self.max_kv_bytes = n;
        self
    }

    /// With a different console bound per tab.
    #[must_use]
    pub const fn with_max_console_bytes(mut self, n: usize) -> Self {
        self.max_console_bytes = n;
        self
    }

    /// With different per-tab memory bounds.
    #[must_use]
    pub const fn with_memory(mut self, memory: MemoryLimits) -> Self {
        self.memory = memory;
        self
    }

    /// With a different GPU memory budget per origin.
    #[must_use]
    pub const fn with_gpu_budget_bytes(mut self, n: u64) -> Self {
        self.gpu_budget_bytes = n;
        self
    }

    /// With a different model file bound.
    #[must_use]
    pub const fn with_max_model_bytes(mut self, n: usize) -> Self {
        self.max_model_bytes = n;
        self
    }

    /// With different bounds on fetching ahead.
    #[must_use]
    pub const fn with_ahead(mut self, ahead: crate::ahead::AheadLimits) -> Self {
        self.ahead = ahead;
        self
    }
}

impl Default for RuntimeLimits {
    fn default() -> Self {
        Self::DEFAULT
    }
}
