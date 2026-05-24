//! Windowing configuration types — re-exported from the canonical crate.
//!
//! These are type aliases so existing code using `windowing::config::*` continues to work.

pub use project_x_config::{
    Edge, InputConfig, MonitorInfo, NumericKeyConfig, PulseConfig, CyclingConfig,
    EdgeDetectionConfig, WindowConfig,
};
