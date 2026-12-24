//! Every bound the runtime enforces, in one value.
//!
//! All network input and every guest is hostile: each byte count and item count that a server
//! or a page could grow has a bound here. [`RuntimeLimits::DEFAULT`] is what a
//! browser uses unless its embedder says otherwise; `docs/RUNTIME.md` lists the values.

use rweb_protocol::FrameLimits;

/// The bytes one tab may hold before the runtime trims it, and before it gives up on the page.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct MemoryLimits {
    /// Above this many accounted bytes the tab is trimmed: the answers it fetched ahead are
    /// dropped, then the data pages of its history entries (they are fetched again on back and
    /// forward).
    pub soft_bytes: usize,
    /// Above this many accounted bytes, after trimming, the page fails with an out-of-memory
    /// error page.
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
    /// The frame decoder's bounds for page streams.
    pub frames: FrameLimits,
    /// Largest server function response body.
    pub max_rpc_response_bytes: usize,
    /// Most history entries a tab keeps.
    pub max_history: usize,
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
    /// Largest image file a page may load (as sent). What its pixels take is charged to
    /// [`RuntimeLimits::gpu_budget_bytes`] before it is decoded.
    pub max_image_bytes: usize,
    /// The bounds of guest pages (see [`crate::guest`]).
    pub guest: crate::guest::GuestLimits,
    /// The bounds of fetching pages ahead of a navigation (see [`crate::ahead`]).
    pub ahead: crate::ahead::AheadLimits,
    /// The longest an answer of a page driven by its server is waited for, with the embedder's
    /// timer ([`crate::Runtime::set_timer`]): from the sending of its request, and again from each
    /// output that took a turn ([`rweb_host::server_page::ANSWER_TIME`]); past it the answer is lost
    /// (asked for once more, then the page stops). A server ends its answers well before (a few
    /// seconds).
    pub server_answer_time: std::time::Duration,
    /// The most outputs in one answer of a page driven by its server.
    pub max_answer_outputs: usize,
}

impl RuntimeLimits {
    /// The defaults: the protocol's [`FrameLimits::DEFAULT`], 16 MiB server function
    /// responses, 50 history entries, a 1 MiB key-value store per origin, a 64 KiB console per
    /// tab, [`MemoryLimits::DEFAULT`], 64 MiB of GPU memory per origin, 32 MiB model files,
    /// 8 MiB image files, [`crate::guest::GuestLimits::DEFAULT`], [`crate::ahead::AheadLimits::DEFAULT`], and
    /// answers of pages driven by their server waited for 30 seconds, of at most 64 outputs.
    pub const DEFAULT: Self = Self {
        frames: FrameLimits::DEFAULT,
        max_rpc_response_bytes: 16 * 1024 * 1024,
        max_history: 50,
        max_kv_bytes: 1024 * 1024,
        max_console_bytes: 64 * 1024,
        memory: MemoryLimits::DEFAULT,
        gpu_budget_bytes: rweb_3d::quota::DEFAULT_BUDGET_BYTES,
        max_model_bytes: rweb_3d::loader::GltfLimits::DEFAULT.max_file_bytes,
        max_image_bytes: 8 * 1024 * 1024,
        guest: crate::guest::GuestLimits::DEFAULT,
        ahead: crate::ahead::AheadLimits::DEFAULT,
        server_answer_time: rweb_host::server_page::ANSWER_TIME,
        max_answer_outputs: rweb_view::guest::answer::AnswerLimits::DEFAULT.max_outputs,
    };

    /// With different frame decoder bounds.
    #[must_use]
    pub const fn with_frames(mut self, frames: FrameLimits) -> Self {
        self.frames = frames;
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

    /// With a different time bound on answers of pages driven by their server.
    #[must_use]
    pub const fn with_server_answer_time(mut self, d: std::time::Duration) -> Self {
        self.server_answer_time = d;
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
