//! Hardware abstraction layer (`DisplayBackend`, `TouchInputBackend`,
//! `BacklightBackend`, `KeyEmitter`), coordinate/pixel transforms, and a
//! desktop preview simulator for hardware-free Touch Bar development.

pub mod config;
pub mod geometry;
pub mod pixel_shift;
pub mod png;
pub mod simulator;
pub mod traits;

pub use config::{
    ConfigError, DEFAULT_SYSTEM_CONFIG_PATH, LoadedConfig, OledSettings, PixelShiftSettings,
    SafeArea, UserConfig, atomic_write_file, load_layered_config, resolve_user_config_path,
    update_config_file_key,
};

pub use geometry::{
    DisplayGeometry, Orientation, PixelFormat, TouchbarVariant, convert_pixel,
    map_logical_to_physical_norm, map_physical_to_logical, map_physical_to_logical_norm,
    transform_frame, transform_frame_to_vec,
};
pub use pixel_shift::{PixelShiftConfig, PixelShiftManager, apply_pixel_shift};
pub use simulator::{LoggedKeyEvent, SimulatorBackend, SimulatorConfig, render_default_test_strip};
pub use traits::{
    BacklightBackend, DisplayBackend, FrameSlice, KeyAction, KeyCode, KeyEmitter, TouchEvent,
    TouchInputBackend, TouchPhase,
};

use std::fmt;

/// Unified error type returned by HAL backends and frame/coordinate helpers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HalError {
    /// Input buffer or target buffer dimensions/size do not match expected geometry.
    InvalidBufferSize { expected: usize, actual: usize },
    /// Frame dimensions do not match the configured display geometry.
    DimensionMismatch {
        expected: (u32, u32),
        actual: (u32, u32),
    },
    /// Brightness or normalized coordinate was out of valid range or non-finite.
    InvalidValue(String),
    /// Device or hardware link disconnected, suspended, or hot-unplugged.
    Disconnected(String),
    /// Underlying I/O or backend failure.
    Io(String),
}

impl fmt::Display for HalError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidBufferSize { expected, actual } => {
                write!(
                    f,
                    "invalid buffer size: expected {expected} bytes, got {actual}"
                )
            }
            Self::DimensionMismatch { expected, actual } => {
                write!(
                    f,
                    "dimension mismatch: expected {}x{}, got {}x{}",
                    expected.0, expected.1, actual.0, actual.1
                )
            }
            Self::InvalidValue(msg) => write!(f, "invalid value: {msg}"),
            Self::Disconnected(msg) => write!(f, "hal device disconnected: {msg}"),
            Self::Io(msg) => write!(f, "hal I/O error: {msg}"),
        }
    }
}

impl std::error::Error for HalError {}

impl From<std::io::Error> for HalError {
    fn from(err: std::io::Error) -> Self {
        Self::Io(err.to_string())
    }
}

/// Convenience result alias for HAL operations.
pub type Result<T> = std::result::Result<T, HalError>;
