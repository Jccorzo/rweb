//! What the runtime keeps of the guest modules it ran: [`kept::ModuleKeep`] holds them per
//! origin, in memory and over [`modules::ModuleStore`], which keeps their bytes on disk by hash.

#[cfg(not(target_arch = "wasm32"))]
mod files;
pub mod kept;
#[cfg(not(target_arch = "wasm32"))]
pub mod modules;

#[cfg(not(target_arch = "wasm32"))]
pub use files::{MAX_SWEPT, OLD_LAYOUT, partition_name, sweep_old_layout};
