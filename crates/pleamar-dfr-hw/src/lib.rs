//! Linux hardware backends for MacBook Touch Bar display (`DRM/KMS` dumb buffers),
//! multitouch input (`evdev`), `sysfs` backlight & OLED burn-in management,
//! `/dev/uinput` virtual keyboard emission, and suspend/resume recovery.

pub mod backlight;
pub mod drm;
pub mod evdev;
pub mod ioctl;
pub mod keyboard;
pub mod recovery;
pub mod uinput;

pub use backlight::{
    OledPowerConfig, OledPowerManager, OledPowerState, SysfsBacklightBackend,
    discover_primary_backlight_dir, read_backlight_level,
};
pub use drm::{
    DrmConfig, DrmDisplayBackend, DrmModeInfo, infer_orientation, is_touchbar_drm_driver,
};
pub use evdev::{
    AbsAxisBounds, EvdevConfig, EvdevTouchBackend, MtStateMachine, infer_touch_orientation,
    matches_touchbar_input,
};
pub use keyboard::{
    KeyboardActivity, KeyboardMonitor, KeyboardStateTracker, VariantSource, detect_physical_esc,
    detect_physical_esc_in, detect_touchbar_variant, detect_touchbar_variant_for_dmi,
    detect_touchbar_variant_for_dt_compatible, detect_touchbar_variant_in,
    detect_touchbar_variant_in_with_source, detect_touchbar_variant_with_source,
    detect_usb_touchbar_id_in, has_physical_esc_for_dmi, has_physical_esc_for_dt_compatible,
    matches_keyboard_input, matches_pointer_input, resolve_has_physical_esc,
    resolve_touchbar_variant, resolve_touchbar_variant_with_source,
};
pub use recovery::{
    HardwareState, RecoveryAction, RecoveryConfig, RecoverySupervisor, T2RecoveryConfig,
    T2RecoveryOutcome, recover_t2_touchbar,
};
pub use uinput::{UinputKeyEmitter, build_key_sequence, key_code_to_linux};

use pleamar_dfr_hal::HalError;
use std::fmt;

/// Unified error type for Linux hardware backend operations.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HwError {
    /// No matching Touch Bar DRM, evdev, or backlight device was found.
    DeviceNotFound(String),
    /// Kernel returned an error indicating device removal, suspend, or bus reset.
    Disconnected(String),
    /// Underlying HAL error.
    Hal(HalError),
    /// OS / ioctl error with errno context.
    Os {
        op: &'static str,
        errno: i32,
        msg: String,
    },
}

impl HwError {
    /// Constructs an OS error from `std::io::Error::last_os_error()`.
    #[must_use]
    pub fn last_os(op: &'static str) -> Self {
        let err = std::io::Error::last_os_error();
        let errno = err.raw_os_error().unwrap_or(0);
        if matches!(
            errno,
            libc::ENODEV | libc::ENXIO | libc::EIO | libc::ESHUTDOWN
        ) {
            return Self::Disconnected(format!("{op}: {err}"));
        }
        Self::Os {
            op,
            errno,
            msg: err.to_string(),
        }
    }

    /// Returns `true` if this error likely indicates USB/BCE suspend or device hot-unplug.
    #[must_use]
    pub fn is_recoverable_disconnect(&self) -> bool {
        matches!(self, Self::Disconnected(_))
            || matches!(
                self,
                Self::Os { errno, .. }
                    if matches!(*errno, libc::ENODEV | libc::ENXIO | libc::EIO | libc::ESHUTDOWN | libc::EPIPE)
            )
    }
}

impl fmt::Display for HwError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::DeviceNotFound(msg) => write!(f, "hardware device not found: {msg}"),
            Self::Disconnected(msg) => write!(f, "hardware disconnected: {msg}"),
            Self::Hal(err) => write!(f, "{err}"),
            Self::Os { op, errno, msg } => write!(f, "{op} failed (errno {errno}): {msg}"),
        }
    }
}

impl std::error::Error for HwError {}

impl From<HwError> for HalError {
    fn from(err: HwError) -> Self {
        match err {
            HwError::Disconnected(msg) => Self::Disconnected(msg),
            other if other.is_recoverable_disconnect() => Self::Disconnected(other.to_string()),
            other => Self::Io(other.to_string()),
        }
    }
}

impl From<std::io::Error> for HwError {
    fn from(err: std::io::Error) -> Self {
        let errno = err.raw_os_error().unwrap_or(0);
        if matches!(
            errno,
            libc::ENODEV | libc::ENXIO | libc::EIO | libc::ESHUTDOWN
        ) {
            Self::Disconnected(err.to_string())
        } else {
            Self::Os {
                op: "io",
                errno,
                msg: err.to_string(),
            }
        }
    }
}

/// Convenience result alias for hardware operations.
pub type Result<T> = std::result::Result<T, HwError>;
