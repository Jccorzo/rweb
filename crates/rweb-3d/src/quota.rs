//! GPU memory accounting: a budget per origin, asked before anything is created on a GPU.
//!
//! [`VramLedger`] is the one place that decides whether GPU memory may be allocated: every
//! texture, buffer and render target of every 3D view of an origin is a [`Reservation`] in its
//! origin's ledger, and the ledger refuses a reservation that would take the origin over its
//! budget (64 MiB by default) with [`QuotaError::Exceeded`]. A reservation is made **before**
//! the resource exists and released when it is dropped, so the ledger's count is exactly what
//! is alive; nothing else keeps a count.
//!
//! The renderer never creates GPU resources directly: it goes through a [`QuotaAllocator`],
//! which reserves first and only then asks its [`GpuBackend`] (wgpu in the renderer,
//! [`FakeGpu`] in tests) to create the resource. A refused allocation creates nothing.
//!
//! Sizes are computed from the description ([`GpuAlloc::bytes`]): textures by format, size,
//! layers, mip chain and sample count; buffers by their length. Arithmetic is checked: a
//! description whose size overflows is refused like one over budget.
//!
//! Each holder of reservations is an owner ([`OwnerId`], a browser tab in rweb); the ledger
//! reports bytes per owner, which the runtime adds to the tab's memory use. Closing an
//! [`GpuAccount`] refuses its later reservations; its live ones are released as the resources
//! holding them are dropped.

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::fmt;
use std::rc::Rc;

/// The default budget per origin: 64 MiB.
pub const DEFAULT_BUDGET_BYTES: u64 = 64 * 1024 * 1024;

/// A texture format, as far as its size goes.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum TextureFormat {
    /// One 8-bit channel.
    R8Unorm,
    /// Two 8-bit channels.
    Rg8Unorm,
    /// RGBA, 8 bits each, linear.
    Rgba8Unorm,
    /// RGBA, 8 bits each, sRGB-encoded.
    Rgba8UnormSrgb,
    /// BGRA, 8 bits each, linear.
    Bgra8Unorm,
    /// BGRA, 8 bits each, sRGB-encoded.
    Bgra8UnormSrgb,
    /// RGBA, 16-bit floats.
    Rgba16Float,
    /// RGBA, 32-bit floats.
    Rgba32Float,
    /// 32-bit float depth.
    Depth32Float,
}

impl TextureFormat {
    /// Bytes per texel.
    pub const fn bytes_per_texel(self) -> u64 {
        match self {
            Self::R8Unorm => 1,
            Self::Rg8Unorm => 2,
            Self::Rgba8Unorm
            | Self::Rgba8UnormSrgb
            | Self::Bgra8Unorm
            | Self::Bgra8UnormSrgb
            | Self::Depth32Float => 4,
            Self::Rgba16Float => 8,
            Self::Rgba32Float => 16,
        }
    }
}

/// What a buffer is for.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum BufferKind {
    /// Vertex attributes.
    Vertex,
    /// Indices.
    Index,
    /// Uniforms.
    Uniform,
    /// Storage.
    Storage,
    /// Per-instance data.
    Instance,
    /// A frame copied back to the CPU.
    Readback,
}

/// How a texture is used.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum TextureUse {
    /// Sampled by shaders, written by uploads (model textures).
    Sampled,
    /// A color render target that is also copied out (resolve targets).
    RenderTarget,
    /// A multisampled color render target (resolved, never sampled).
    MultisampleTarget,
    /// A depth buffer.
    Depth,
}

/// One GPU allocation, described.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum GpuAlloc {
    /// A texture.
    Texture {
        /// Its format.
        format: TextureFormat,
        /// Width in texels.
        width: u32,
        /// Height in texels.
        height: u32,
        /// Array layers (1 for a plain 2D texture).
        layers: u32,
        /// Mip levels (1 for none).
        mip_levels: u32,
        /// Samples per texel (1, or 4 for MSAA).
        samples: u32,
        /// How it is used.
        usage: TextureUse,
    },
    /// A buffer.
    Buffer {
        /// What it is for.
        kind: BufferKind,
        /// Its length.
        bytes: u64,
    },
}

impl GpuAlloc {
    /// A plain 2D texture with one layer, one mip and one sample.
    pub const fn texture_2d(
        format: TextureFormat,
        width: u32,
        height: u32,
        usage: TextureUse,
    ) -> Self {
        Self::Texture {
            format,
            width,
            height,
            layers: 1,
            mip_levels: 1,
            samples: 1,
            usage,
        }
    }

    /// A buffer.
    pub const fn buffer(kind: BufferKind, bytes: u64) -> Self {
        Self::Buffer { kind, bytes }
    }

    /// The bytes it takes: for textures the sum over its mip chain (each level half the size
    /// of the one above, at least 1×1) times layers times samples. `None` if that overflows,
    /// or for a texture with a zero dimension, layer, mip or sample count.
    pub fn bytes(&self) -> Option<u64> {
        match *self {
            Self::Buffer { bytes, .. } => Some(bytes),
            Self::Texture {
                format,
                width,
                height,
                layers,
                mip_levels,
                samples,
                ..
            } => {
                if width == 0 || height == 0 || layers == 0 || mip_levels == 0 || samples == 0 {
                    return None;
                }
                if mip_levels > 32 {
                    return None;
                }
                let (mut w, mut h) = (u64::from(width), u64::from(height));
                let mut texels = 0u64;
                for _ in 0..mip_levels {
                    texels = texels.checked_add(w.checked_mul(h)?)?;
                    w = (w / 2).max(1);
                    h = (h / 2).max(1);
                }
                texels
                    .checked_mul(format.bytes_per_texel())?
                    .checked_mul(u64::from(layers))?
                    .checked_mul(u64::from(samples))
            }
        }
    }
}

/// Who holds reservations: a tab, or any other unit that is released as a whole.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct OwnerId(pub u64);

/// Why an allocation was refused. Nothing was created on the GPU.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum QuotaError {
    /// It would take the origin over its budget.
    Exceeded {
        /// What was asked for.
        requested: u64,
        /// What the origin already holds.
        used: u64,
        /// The origin's budget.
        budget: u64,
    },
    /// Its size cannot be computed (zero dimensions, or it overflows).
    BadSize(GpuAlloc),
    /// The account was closed (its tab closed).
    Closed,
}

impl fmt::Display for QuotaError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Exceeded {
                requested,
                used,
                budget,
            } => write!(
                f,
                "GPU memory quota exceeded: {} requested with {} of {} in use",
                mib(*requested),
                mib(*used),
                mib(*budget)
            ),
            Self::BadSize(a) => write!(f, "a GPU allocation of no computable size: {a:?}"),
            Self::Closed => f.write_str("the page's GPU memory was released (the tab closed)"),
        }
    }
}

impl std::error::Error for QuotaError {}

fn mib(b: u64) -> String {
    format!("{:.1} MiB", b as f64 / (1024.0 * 1024.0))
}

#[derive(Clone, Copy, Debug)]
struct Entry {
    owner: OwnerId,
    bytes: u64,
}

/// One origin's GPU memory: the budget, and every live reservation. See the module
/// documentation.
#[derive(Debug)]
pub struct VramLedger {
    budget: u64,
    used: u64,
    live: BTreeMap<u64, Entry>,
    by_owner: BTreeMap<OwnerId, u64>,
    closed: Vec<OwnerId>,
    next: u64,
    refused: u64,
}

impl VramLedger {
    /// A ledger with `budget` bytes, shared.
    pub fn new(budget: u64) -> Rc<RefCell<Self>> {
        Rc::new(RefCell::new(Self {
            budget,
            used: 0,
            live: BTreeMap::new(),
            by_owner: BTreeMap::new(),
            closed: Vec::new(),
            next: 0,
            refused: 0,
        }))
    }

    /// The budget.
    pub fn budget(&self) -> u64 {
        self.budget
    }

    /// Bytes reserved now.
    pub fn used(&self) -> u64 {
        self.used
    }

    /// Bytes `owner` holds now.
    pub fn owner_bytes(&self, owner: OwnerId) -> u64 {
        self.by_owner.get(&owner).copied().unwrap_or(0)
    }

    /// Live reservations.
    pub fn reservations(&self) -> usize {
        self.live.len()
    }

    /// Allocations refused so far.
    pub fn refused(&self) -> u64 {
        self.refused
    }

    /// The decision: reserves `alloc` for `owner`, or refuses it.
    fn reserve(&mut self, owner: OwnerId, alloc: &GpuAlloc) -> Result<u64, QuotaError> {
        if self.closed.contains(&owner) {
            self.refused += 1;
            return Err(QuotaError::Closed);
        }
        let Some(bytes) = alloc.bytes() else {
            self.refused += 1;
            return Err(QuotaError::BadSize(*alloc));
        };
        let after = self.used.checked_add(bytes);
        if after.is_none_or(|a| a > self.budget) {
            self.refused += 1;
            return Err(QuotaError::Exceeded {
                requested: bytes,
                used: self.used,
                budget: self.budget,
            });
        }
        self.used += bytes;
        *self.by_owner.entry(owner).or_insert(0) += bytes;
        self.next += 1;
        self.live.insert(self.next, Entry { owner, bytes });
        Ok(self.next)
    }

    fn release(&mut self, id: u64) {
        if let Some(e) = self.live.remove(&id) {
            self.used -= e.bytes;
            if let Some(b) = self.by_owner.get_mut(&e.owner) {
                *b -= e.bytes;
                if *b == 0 {
                    self.by_owner.remove(&e.owner);
                }
            }
        }
    }

    /// An account for `owner` on `ledger`.
    pub fn account(ledger: &Rc<RefCell<Self>>, owner: OwnerId) -> GpuAccount {
        ledger.borrow_mut().closed.retain(|o| *o != owner);
        GpuAccount {
            ledger: ledger.clone(),
            owner,
        }
    }
}

/// What one owner reserves through. Cheap to clone; every clone is the same account.
#[derive(Clone)]
pub struct GpuAccount {
    ledger: Rc<RefCell<VramLedger>>,
    owner: OwnerId,
}

impl fmt::Debug for GpuAccount {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("GpuAccount")
            .field("owner", &self.owner)
            .field("bytes", &self.bytes())
            .finish()
    }
}

impl GpuAccount {
    /// A standalone account with its own ledger of `budget` bytes (tests, tools, embedders
    /// without a runtime).
    pub fn standalone(budget: u64) -> Self {
        VramLedger::account(&VramLedger::new(budget), OwnerId(0))
    }

    /// Reserves `alloc`, or says why not. Nothing is created.
    pub fn reserve(&self, alloc: GpuAlloc) -> Result<Reservation, QuotaError> {
        let id = self.ledger.borrow_mut().reserve(self.owner, &alloc)?;
        let bytes = alloc.bytes().unwrap_or(0);
        Ok(Reservation {
            ledger: self.ledger.clone(),
            id,
            bytes,
            alloc,
        })
    }

    /// Whether `alloc` would be granted now (nothing is reserved).
    pub fn would_fit(&self, alloc: &GpuAlloc) -> bool {
        let l = self.ledger.borrow();
        !l.closed.contains(&self.owner)
            && alloc
                .bytes()
                .and_then(|b| l.used.checked_add(b))
                .is_some_and(|a| a <= l.budget)
    }

    /// Bytes this account holds.
    pub fn bytes(&self) -> u64 {
        self.ledger.borrow().owner_bytes(self.owner)
    }

    /// The owner.
    pub fn owner(&self) -> OwnerId {
        self.owner
    }

    /// The ledger.
    pub fn ledger(&self) -> &Rc<RefCell<VramLedger>> {
        &self.ledger
    }

    /// Refuses this owner's later reservations. Live ones stay until dropped.
    pub fn close(&self) {
        let mut l = self.ledger.borrow_mut();
        if !l.closed.contains(&self.owner) {
            l.closed.push(self.owner);
        }
    }
}

/// Bytes held in a ledger; released when dropped.
pub struct Reservation {
    ledger: Rc<RefCell<VramLedger>>,
    id: u64,
    bytes: u64,
    alloc: GpuAlloc,
}

impl fmt::Debug for Reservation {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Reservation")
            .field("bytes", &self.bytes)
            .field("alloc", &self.alloc)
            .finish()
    }
}

impl Reservation {
    /// The bytes held.
    pub fn bytes(&self) -> u64 {
        self.bytes
    }

    /// What was reserved.
    pub fn alloc(&self) -> &GpuAlloc {
        &self.alloc
    }
}

impl Drop for Reservation {
    fn drop(&mut self) {
        // A ledger borrowed elsewhere at drop time would be a bug in this module: every
        // borrow here is short and does not call out.
        if let Ok(mut l) = self.ledger.try_borrow_mut() {
            l.release(self.id);
        }
    }
}

/// What creates GPU resources: the renderer's device, or a fake in tests.
pub trait GpuBackend {
    /// A buffer.
    type Buffer;
    /// A texture.
    type Texture;

    /// Creates a buffer of `alloc` (a [`GpuAlloc::Buffer`]).
    fn create_buffer(&mut self, alloc: &GpuAlloc, label: &str) -> Self::Buffer;
    /// Creates a texture of `alloc` (a [`GpuAlloc::Texture`]).
    fn create_texture(&mut self, alloc: &GpuAlloc, label: &str) -> Self::Texture;
}

/// A GPU resource and the reservation that pays for it, dropped together.
#[derive(Debug)]
pub struct Accounted<T> {
    resource: T,
    reservation: Reservation,
}

impl<T> Accounted<T> {
    /// The resource.
    pub fn get(&self) -> &T {
        &self.resource
    }

    /// The bytes it holds in the ledger.
    pub fn bytes(&self) -> u64 {
        self.reservation.bytes()
    }

    /// Its description.
    pub fn alloc(&self) -> &GpuAlloc {
        self.reservation.alloc()
    }
}

impl<T> std::ops::Deref for Accounted<T> {
    type Target = T;
    fn deref(&self) -> &T {
        &self.resource
    }
}

/// The only way the renderer creates GPU resources: reserve, then create.
pub struct QuotaAllocator<B: GpuBackend> {
    backend: B,
    account: GpuAccount,
}

impl<B: GpuBackend> fmt::Debug for QuotaAllocator<B> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("QuotaAllocator")
            .field("account", &self.account)
            .finish_non_exhaustive()
    }
}

impl<B: GpuBackend> QuotaAllocator<B> {
    /// Allocations on `backend`, charged to `account`.
    pub fn new(backend: B, account: GpuAccount) -> Self {
        Self { backend, account }
    }

    /// The account.
    pub fn account(&self) -> &GpuAccount {
        &self.account
    }

    /// The backend.
    pub fn backend(&self) -> &B {
        &self.backend
    }

    /// The backend, mutably.
    pub fn backend_mut(&mut self) -> &mut B {
        &mut self.backend
    }

    /// A buffer, if the quota allows it.
    pub fn buffer(
        &mut self,
        kind: BufferKind,
        bytes: u64,
        label: &str,
    ) -> Result<Accounted<B::Buffer>, QuotaError> {
        let alloc = GpuAlloc::buffer(kind, bytes);
        let reservation = self.account.reserve(alloc)?;
        Ok(Accounted {
            resource: self.backend.create_buffer(&alloc, label),
            reservation,
        })
    }

    /// A texture, if the quota allows it.
    pub fn texture(
        &mut self,
        alloc: GpuAlloc,
        label: &str,
    ) -> Result<Accounted<B::Texture>, QuotaError> {
        let reservation = self.account.reserve(alloc)?;
        Ok(Accounted {
            resource: self.backend.create_texture(&alloc, label),
            reservation,
        })
    }

    /// Creates a resource for a reservation made earlier (a decoded model's data is reserved
    /// when it is decoded, before it is kept).
    pub fn texture_reserved(
        &mut self,
        reservation: Reservation,
        label: &str,
    ) -> Accounted<B::Texture> {
        let alloc = *reservation.alloc();
        Accounted {
            resource: self.backend.create_texture(&alloc, label),
            reservation,
        }
    }

    /// Creates a buffer for a reservation made earlier.
    pub fn buffer_reserved(
        &mut self,
        reservation: Reservation,
        label: &str,
    ) -> Accounted<B::Buffer> {
        let alloc = *reservation.alloc();
        Accounted {
            resource: self.backend.create_buffer(&alloc, label),
            reservation,
        }
    }
}

/// A GPU that only counts: for tests of everything above the device.
#[derive(Debug, Default)]
pub struct FakeGpu {
    /// Buffers created.
    pub buffers_created: usize,
    /// Textures created.
    pub textures_created: usize,
    /// Every allocation, in order.
    pub log: Vec<(GpuAlloc, String)>,
}

/// A fake resource: which allocation it was.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FakeResource(pub usize);

impl GpuBackend for FakeGpu {
    type Buffer = FakeResource;
    type Texture = FakeResource;

    fn create_buffer(&mut self, alloc: &GpuAlloc, label: &str) -> FakeResource {
        self.buffers_created += 1;
        self.log.push((*alloc, label.to_owned()));
        FakeResource(self.log.len() - 1)
    }

    fn create_texture(&mut self, alloc: &GpuAlloc, label: &str) -> FakeResource {
        self.textures_created += 1;
        self.log.push((*alloc, label.to_owned()));
        FakeResource(self.log.len() - 1)
    }
}
