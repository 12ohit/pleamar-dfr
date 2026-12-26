//! Offscreen `wgpu` renderer and Pleamar (`.plm`, Luau, spring physics) scene
//! host with frame rotation, readback, and touch/key bridging.

pub mod host;

pub use host::{
    ActionEvent, DfrPlatform, OffscreenFrames, SceneSummary, parse_action_value, parse_watch_line,
    print_grammar, print_upstream_docs, rotate_dirty_rect, run_scene, safe_area_facts,
    validate_scene,
};

use pleamar_dfr_hal::{HalError, PixelShiftSettings, TouchbarVariant};
use std::fmt;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::time::Duration;

/// Polled source of external hardware `Fn` key state changes (`Some(true/false)` when changed).
pub type FnStateSource = Arc<dyn Fn() -> Option<bool> + Send + Sync>;

/// Polled source of live `[pixel_shift]` config updates (`Some(settings)` when changed).
pub type PixelShiftSource = Arc<dyn Fn() -> Option<PixelShiftSettings> + Send + Sync>;

/// Configuration for running a `.plm` scene on an offscreen `DisplayBackend`.
#[derive(Clone)]
pub struct RenderConfig {
    /// Path to the `.plm` scene file (adjacent `.luau` and imports hot-reload automatically).
    pub scene_path: PathBuf,
    /// Target frame cadence in Hz (`1..=240`, default `60`).
    pub fps: u32,
    /// Snap springs immediately without motion when `true`.
    pub reduced_motion: bool,
    /// Run the scene without system permissions (useful for untrusted previews).
    pub no_permissions: bool,
    /// Optional duration after which the Pleamar runtime exits cleanly.
    pub seconds: Option<f64>,
    /// Optional name for Pleamar's command socket (`--answer-as`).
    pub answer_as: Option<String>,
    /// Prefix of facts/texts watched for outbound key/control actions (default `"dfr_"`).
    pub action_prefix: String,
    /// Touch polling interval when using a [`pleamar_dfr_hal::TouchInputBackend`].
    pub touch_poll_interval: Duration,
    /// Optional hardware `Fn` key change watcher updating `fact fn_held` in Pleamar.
    pub fn_state_source: Option<FnStateSource>,
    /// Optional runtime Touch Bar hardware variant (updating `fact touchbar_variant` and
    /// `fact has_physical_esc` in Pleamar). When `None`, inferred from display geometry.
    pub touchbar_variant: Option<TouchbarVariant>,
    /// Initial `[pixel_shift]` settings used to compute `fact pixel_shift_enabled`,
    /// `fact safe_inset_x`, `fact safe_inset_y`, `fact safe_width`, and `fact safe_height`.
    pub pixel_shift: PixelShiftSettings,
    /// Optional polled source of live `[pixel_shift]` config updates.
    pub pixel_shift_source: Option<PixelShiftSource>,
}

impl fmt::Debug for RenderConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RenderConfig")
            .field("scene_path", &self.scene_path)
            .field("fps", &self.fps)
            .field("reduced_motion", &self.reduced_motion)
            .field("no_permissions", &self.no_permissions)
            .field("seconds", &self.seconds)
            .field("answer_as", &self.answer_as)
            .field("action_prefix", &self.action_prefix)
            .field("touch_poll_interval", &self.touch_poll_interval)
            .field("has_fn_state_source", &self.fn_state_source.is_some())
            .field("touchbar_variant", &self.touchbar_variant)
            .field("pixel_shift", &self.pixel_shift)
            .field("has_pixel_shift_source", &self.pixel_shift_source.is_some())
            .finish()
    }
}

impl RenderConfig {
    /// Creates a [`RenderConfig`] for `scene_path` with sensible Touch Bar defaults.
    #[must_use]
    pub fn new(scene_path: impl Into<PathBuf>) -> Self {
        Self {
            scene_path: scene_path.into(),
            fps: 60,
            reduced_motion: false,
            no_permissions: false,
            seconds: None,
            answer_as: None,
            action_prefix: "dfr_".to_owned(),
            touch_poll_interval: Duration::from_millis(4),
            fn_state_source: None,
            touchbar_variant: None,
            pixel_shift: PixelShiftSettings::default(),
            pixel_shift_source: None,
        }
    }
}

/// Shared shutdown signal that stops the platform touch-poll loop cleanly.
#[derive(Debug, Clone, Default)]
pub struct RenderShutdown {
    stop: Arc<AtomicBool>,
}

impl RenderShutdown {
    /// Creates a new shutdown token.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Requests the render host to stop and flush.
    pub fn trigger(&self) {
        self.stop.store(true, std::sync::atomic::Ordering::Release);
    }

    /// Returns `true` once shutdown has been requested.
    #[must_use]
    pub fn is_triggered(&self) -> bool {
        self.stop.load(std::sync::atomic::Ordering::Acquire)
    }
}

/// Errors produced by the Pleamar offscreen renderer host.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RenderError {
    /// Scene compilation or validation failed.
    Scene(String),
    /// HAL display, touch, or key operation failed.
    Hal(HalError),
    /// Invalid configuration.
    Config(String),
}

impl fmt::Display for RenderError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Scene(msg) => write!(f, "scene error: {msg}"),
            Self::Hal(err) => write!(f, "{err}"),
            Self::Config(msg) => write!(f, "render config error: {msg}"),
        }
    }
}

impl std::error::Error for RenderError {}

impl From<HalError> for RenderError {
    fn from(err: HalError) -> Self {
        Self::Hal(err)
    }
}

/// Convenience result alias for renderer operations.
pub type Result<T> = std::result::Result<T, RenderError>;
