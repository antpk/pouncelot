//! # input_forwarder
//!
//! CH9329 USB-HID-to-KVM input forwarding for Project X.
//!
//! ## Modules
//! - `protocol` — CH9329 serial protocol constants and frame structure definitions
//! - `commands` — Command enum and crossbeam message types for worker-thread communication
//! - `worker` — Worker struct with serial port handling thread entry point
//! - `error` — Structured error types (KvmError)

pub mod protocol;
pub mod commands;
pub mod worker;
pub mod error;

// Re-export main public types at crate root for convenience
pub use commands::{Command, CH9329Message};
pub use error::KvmError;
pub use worker::{Worker, WorkerError};
