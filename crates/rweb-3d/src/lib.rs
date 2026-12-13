//! The rweb 3D view.
//!
//! The core has no GPU, no window and no clock, and builds for `wasm32-unknown-unknown`:
//!
//! - [`wgsl_guard`]: the gate for untrusted WGSL shaders;
//! - [`quota`]: GPU memory accounting per origin, asked before anything is created on a GPU;
//! - [`camera`]: camera matrices from scene descriptions, and the orbit controller;
//! - [`bvh`]: bounding volume hierarchies and ray hits, for picking;
//! - [`loader`]: glTF loading with explicit limits, for hostile files;
//! - [`loading`]: the per-model loading state machine;
//! - [`draw`]: scene cleaning, draw lists and picking;
//! - [`view`]: a view's whole state, and when it needs a frame;
//! - [`glb`]: a small `.glb` writer for models built in code.
//!
//! The `wgpu` feature adds the renderer ([`gpu`]); the `gpui` feature adds the GPUI element
//! (`gpui::Scene3dView`). See `docs/THREE_D.md` in the repository for the design.
#![forbid(unsafe_code)]
#![deny(missing_docs)]

pub mod bvh;
pub mod camera;
pub mod draw;
pub mod glb;
pub mod loader;
pub mod loading;
pub mod quota;
pub mod view;
pub mod wgsl_guard;

#[cfg(feature = "wgpu")]
pub mod gpu;

#[cfg(feature = "gpui")]
pub mod gpui;
