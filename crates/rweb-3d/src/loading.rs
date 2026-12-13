//! Loading the models a scene names: one state machine per model source, one place deciding
//! its moves, and a generation guard against late results.
//!
//! ```text
//!   want(src) ──▶ Fetching ── bytes ──▶ Loaded (geometry drawable) ── pump ─▶ … ── all images
//!                    │                     │ images pending                     decoded: ready
//!                    └── error ──▶ Failed ◀┘ (a load error; image failures only
//!                                                 drop that image)
//!   not wanted any more: the slot is dropped (its GPU reservations are released)
//! ```
//!
//! [`ModelStore`] holds a slot per source string. [`ModelStore::want`] is told the sources the
//! scene names now: new ones start fetching (the store returns [`FetchRequest`]s for the
//! embedder, which fetches; the store never does), unchanged ones are kept as they are (so a
//! new scene with the same models reloads nothing), and the rest are dropped. Each fetch
//! carries a [`Generation`]; [`ModelStore::deliver`] applies a result only if its slot still
//! exists and is still waiting for that generation, so a model that was removed or replaced
//! while it loaded never receives the late bytes.
//!
//! "Progressive": once the bytes are in, the geometry is loaded at once and the model is
//! drawable; its images decode one per [`ModelStore::pump`] (the embedder pumps between
//! frames), and materials use their factors until their textures are in.

use std::collections::BTreeMap;

use crate::loader::{self, GltfLimits, LoadError, ModelData};
use crate::quota::GpuAccount;

/// Which fetch a result belongs to.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Generation(pub u64);

/// A fetch the embedder should make: the source string as the scene wrote it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FetchRequest {
    /// The model's source.
    pub src: String,
    /// The generation to deliver the result with.
    pub generation: Generation,
}

/// Where one model is.
#[derive(Debug)]
pub enum SlotState {
    /// Waiting for the embedder's bytes.
    Fetching,
    /// Geometry loaded; images may still be pending.
    Loaded(ModelData),
    /// It will not load.
    Failed(LoadError),
}

/// A slot's state, summarized.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Phase {
    /// Waiting for bytes.
    Fetching,
    /// Drawable, images still decoding.
    Geometry {
        /// Images left.
        pending_images: usize,
    },
    /// Everything loaded.
    Ready,
    /// Failed.
    Failed,
}

/// What [`ModelStore::deliver`] did with a result.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Delivered {
    /// The slot took it (and is now loaded or failed).
    Applied,
    /// The slot is gone, or waits for another generation: the result was dropped.
    Stale,
}

#[derive(Debug)]
struct Slot {
    generation: Generation,
    state: SlotState,
}

/// Every model a view is showing or loading. See the module documentation.
#[derive(Debug)]
pub struct ModelStore {
    slots: BTreeMap<String, Slot>,
    next: u64,
    limits: GltfLimits,
    account: GpuAccount,
}

impl ModelStore {
    /// An empty store whose models are charged to `account`.
    pub fn new(account: GpuAccount, limits: GltfLimits) -> Self {
        Self {
            slots: BTreeMap::new(),
            next: 0,
            limits,
            account,
        }
    }

    /// The account models are charged to.
    pub fn account(&self) -> &GpuAccount {
        &self.account
    }

    /// The limits models are loaded with.
    pub fn limits(&self) -> &GltfLimits {
        &self.limits
    }

    fn generation(&mut self) -> Generation {
        self.next += 1;
        Generation(self.next)
    }

    /// The scene names exactly `srcs` now. Returns the fetches to make for the new ones.
    pub fn want<'a>(&mut self, srcs: impl IntoIterator<Item = &'a str>) -> Vec<FetchRequest> {
        let wanted: std::collections::BTreeSet<&str> = srcs.into_iter().collect();
        self.slots.retain(|src, _| wanted.contains(src.as_str()));
        let mut out = Vec::new();
        for src in wanted {
            if !self.slots.contains_key(src) {
                let generation = self.generation();
                self.slots.insert(
                    src.to_owned(),
                    Slot {
                        generation,
                        state: SlotState::Fetching,
                    },
                );
                out.push(FetchRequest {
                    src: src.to_owned(),
                    generation,
                });
            }
        }
        out
    }

    /// Starts every model over (after the device was lost, say): each slot fetches again
    /// under a new generation.
    pub fn restart_all(&mut self) -> Vec<FetchRequest> {
        let srcs: Vec<String> = self.slots.keys().cloned().collect();
        let mut out = Vec::new();
        for src in srcs {
            let generation = self.generation();
            self.slots.insert(
                src.clone(),
                Slot {
                    generation,
                    state: SlotState::Fetching,
                },
            );
            out.push(FetchRequest { src, generation });
        }
        out
    }

    /// The transition for a fetch result. See [`Delivered`].
    pub fn deliver(
        &mut self,
        src: &str,
        generation: Generation,
        result: Result<Vec<u8>, String>,
    ) -> Delivered {
        let Some(slot) = self.slots.get_mut(src) else {
            return Delivered::Stale;
        };
        if slot.generation != generation || !matches!(slot.state, SlotState::Fetching) {
            return Delivered::Stale;
        }
        slot.state = match result {
            Err(e) => SlotState::Failed(LoadError::Fetch(e)),
            Ok(bytes) => match loader::load(&bytes, &self.limits, &self.account) {
                Ok(m) => SlotState::Loaded(m),
                Err(e) => SlotState::Failed(e),
            },
        };
        Delivered::Applied
    }

    /// Decodes one pending image of some loaded model. Returns whether any remain.
    pub fn pump(&mut self) -> bool {
        let limits = self.limits;
        let mut decoded = false;
        for slot in self.slots.values_mut() {
            if let SlotState::Loaded(m) = &mut slot.state {
                if !decoded && m.decode_next_image(&limits, &self.account) {
                    decoded = true;
                }
                if decoded && m.pending_images() > 0 {
                    return true;
                }
            }
        }
        self.pending_images() > 0
    }

    /// Images still to decode, over every model.
    pub fn pending_images(&self) -> usize {
        self.slots
            .values()
            .map(|s| match &s.state {
                SlotState::Loaded(m) => m.pending_images(),
                _ => 0,
            })
            .sum()
    }

    /// Where the model from `src` is.
    pub fn phase(&self, src: &str) -> Option<Phase> {
        self.slots.get(src).map(|s| match &s.state {
            SlotState::Fetching => Phase::Fetching,
            SlotState::Loaded(m) => match m.pending_images() {
                0 => Phase::Ready,
                n => Phase::Geometry { pending_images: n },
            },
            SlotState::Failed(_) => Phase::Failed,
        })
    }

    /// The generation a slot waits for or was loaded under.
    pub fn generation_of(&self, src: &str) -> Option<Generation> {
        self.slots.get(src).map(|s| s.generation)
    }

    /// The loaded model from `src`.
    pub fn model(&self, src: &str) -> Option<&ModelData> {
        match &self.slots.get(src)?.state {
            SlotState::Loaded(m) => Some(m),
            _ => None,
        }
    }

    /// Every loaded model, mutably (for uploading).
    pub fn models_mut(&mut self) -> impl Iterator<Item = (&str, &mut ModelData)> {
        self.slots
            .iter_mut()
            .filter_map(|(k, s)| match &mut s.state {
                SlotState::Loaded(m) => Some((k.as_str(), m)),
                _ => None,
            })
    }

    /// The error of a failed model.
    pub fn error(&self, src: &str) -> Option<&LoadError> {
        match &self.slots.get(src)?.state {
            SlotState::Failed(e) => Some(e),
            _ => None,
        }
    }

    /// Every slot's source and phase.
    pub fn phases(&self) -> Vec<(String, Phase)> {
        self.slots
            .keys()
            .filter_map(|k| self.phase(k).map(|p| (k.clone(), p)))
            .collect()
    }
}
