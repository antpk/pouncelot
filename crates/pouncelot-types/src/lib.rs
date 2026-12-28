//! # pouncelot-types
//!
//! Shared types for the Pouncelot zero-copy video pipeline.
//!
//! ## Modules
//! - `frame` — BufferPool and FrameHandle for zero-copy frame management

pub mod frame;

pub use frame::{BufferPool, FrameHandle, PoolBuffer};
