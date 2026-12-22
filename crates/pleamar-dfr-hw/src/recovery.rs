//! Suspend/resume (`PrepareForSleep`), USB/BCE hotplug recovery supervisor,
//! and pure-Rust Intel T2 (`05ac:8302`) USB configuration / `appletbdrm` recovery.

use crate::HwError;
use pleamar_dfr_hal::HalError;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

/// Current lifecycle state of the hardware backend stack.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HardwareState {
    /// DRM, evdev, and backlight handles are healthy.
    Healthy,
    /// System is currently suspended (`PrepareForSleep(true)`).
    Suspended,
    /// One or more hardware handles were lost and are waiting to re-acquire.
    Recovering { attempt: u32, next_retry: Instant },
    /// Recovery exhausted `max_attempts`.
    Failed,
}

/// Directive returned by [`RecoverySupervisor`] to the daemon event loop.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RecoveryAction {
    /// Hardware is healthy or system is asleep; no recovery action needed.
    None,
    /// Attempt to re-open/re-acquire hardware handles immediately.
    ReacquireNow,
    /// Wait until `Instant` before the next re-acquire attempt.
    WaitUntil(Instant),
}

/// Exponential-backoff settings for hardware re-acquisition.
#[derive(Debug, Clone)]
pub struct RecoveryConfig {
    /// Delay after the first failed re-acquire attempt.
    pub initial_backoff: Duration,
    /// Upper bound on backoff delay between attempts.
    pub max_backoff: Duration,
    /// Optional cap on consecutive failed re-acquire attempts (`None` = unlimited).
    pub max_attempts: Option<u32>,
}

impl Default for RecoveryConfig {
    fn default() -> Self {
        Self {
            initial_backoff: Duration::from_millis(100),
            max_backoff: Duration::from_secs(2),
            max_attempts: None,
        }
    }
}

/// Coordinates graceful teardown/re-acquisition across S3/s2idle sleep and
/// Intel T1/T2 USB/BCE disconnects.
#[derive(Debug)]
pub struct RecoverySupervisor {
    config: RecoveryConfig,
    state: HardwareState,
}

impl RecoverySupervisor {
    /// Creates a new supervisor starting in [`HardwareState::Healthy`].
    #[must_use]
    pub fn new(config: RecoveryConfig) -> Self {
        Self {
            config,
            state: HardwareState::Healthy,
        }
    }

    /// Creates a new supervisor starting in [`HardwareState::Recovering`] for
    /// dormant cold-boot hardware initialization.
    #[must_use]
    pub fn new_recovering(config: RecoveryConfig, now: Instant) -> Self {
        Self {
            config,
            state: HardwareState::Recovering {
                attempt: 0,
                next_retry: now,
            },
        }
    }

    /// Returns the current [`HardwareState`].
    #[must_use]
    pub fn state(&self) -> HardwareState {
        self.state
    }

    /// Handles `org.freedesktop.login1.Manager.PrepareForSleep(sleeping)` notifications.
    pub fn on_prepare_for_sleep(&mut self, sleeping: bool, now: Instant) -> RecoveryAction {
        if sleeping {
            self.state = HardwareState::Suspended;
            RecoveryAction::None
        } else {
            self.state = HardwareState::Recovering {
                attempt: 0,
                next_retry: now,
            };
            RecoveryAction::ReacquireNow
        }
    }

    /// Evaluates an operational hardware error and transitions into recovery if
    /// the error indicates hot-unplug or bus reset (`ENODEV`, `EIO`, `EPIPE`, etc.).
    pub fn on_hardware_error(&mut self, err: &HwError, now: Instant) -> RecoveryAction {
        if self.state == HardwareState::Suspended || !err.is_recoverable_disconnect() {
            return RecoveryAction::None;
        }
        self.state = HardwareState::Recovering {
            attempt: 0,
            next_retry: now,
        };
        RecoveryAction::ReacquireNow
    }

    /// Evaluates a HAL trait error and transitions into recovery on [`HalError::Disconnected`].
    pub fn on_hal_error(&mut self, err: &HalError, now: Instant) -> RecoveryAction {
        if self.state == HardwareState::Suspended || !matches!(err, HalError::Disconnected(_)) {
            return RecoveryAction::None;
        }
        self.state = HardwareState::Recovering {
            attempt: 0,
            next_retry: now,
        };
        RecoveryAction::ReacquireNow
    }

    /// Checks whether a scheduled recovery retry is due at `now`.
    pub fn poll_recovery(&mut self, now: Instant) -> RecoveryAction {
        match self.state {
            HardwareState::Recovering { next_retry, .. } => {
                if now >= next_retry {
                    RecoveryAction::ReacquireNow
                } else {
                    RecoveryAction::WaitUntil(next_retry)
                }
            }
            _ => RecoveryAction::None,
        }
    }

    /// Marks hardware handles as successfully re-acquired.
    pub fn mark_recovered(&mut self) {
        self.state = HardwareState::Healthy;
    }

    /// Records a failed re-acquisition attempt and schedules the next exponential backoff.
    pub fn mark_attempt_failed(&mut self, now: Instant) -> RecoveryAction {
        let next_attempt = match self.state {
            HardwareState::Recovering { attempt, .. } => attempt.saturating_add(1),
            _ => 1,
        };
        if let Some(max) = self.config.max_attempts
            && next_attempt >= max
        {
            self.state = HardwareState::Failed;
            return RecoveryAction::None;
        }
        let shift = next_attempt.saturating_sub(1).min(16);
        let factor = 1u32 << shift;
        let delay = self
            .config
            .initial_backoff
            .saturating_mul(factor)
            .min(self.config.max_backoff);
        let next_retry = now + delay;
        self.state = HardwareState::Recovering {
            attempt: next_attempt,
            next_retry,
        };
        RecoveryAction::WaitUntil(next_retry)
    }
}

/// Configuration for pure-Rust Intel T2 (`05ac:8302`) USB configuration and
/// `appletbdrm` driver recovery over sysfs.
#[derive(Debug, Clone)]
pub struct T2RecoveryConfig {
    /// Sysfs root listing USB devices (defaults to `/sys/bus/usb/devices`).
    pub usb_devices_root: PathBuf,
    /// Sysfs directory for the `appletbdrm` USB driver (defaults to `/sys/bus/usb/drivers/appletbdrm`).
    pub appletbdrm_driver_dir: PathBuf,
    /// USB vendor ID to match (lowercase hex, defaults to `"05ac"`).
    pub vendor_id: String,
    /// USB product ID to match (lowercase hex, defaults to `"8302"`).
    pub product_id: String,
    /// Settle delay between writing `"0"` and `"2"` to `bConfigurationValue`.
    pub config_settle_delay: Duration,
}

impl Default for T2RecoveryConfig {
    fn default() -> Self {
        Self {
            usb_devices_root: PathBuf::from("/sys/bus/usb/devices"),
            appletbdrm_driver_dir: PathBuf::from("/sys/bus/usb/drivers/appletbdrm"),
            vendor_id: "05ac".to_owned(),
            product_id: "8302".to_owned(),
            config_settle_delay: Duration::from_millis(50),
        }
    }
}

/// Result of inspecting/recovering the Intel T2 Touch Bar USB device (`05ac:8302`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum T2RecoveryOutcome {
    /// No matching `05ac:8302` device was found under `usb_devices_root`.
    NotPresent,
    /// Device is in configuration `2` and `appletbdrm` is already bound to its display interface.
    AlreadyBound {
        device_name: String,
        interface_name: Option<String>,
    },
    /// Recovery action(s) performed (`appletbdrm/bind` and/or `bConfigurationValue` `0 -> 2`).
    Recovered {
        device_name: String,
        previous_config: String,
        cycled_config: bool,
        bound_driver: bool,
    },
}

/// Inspects `/sys/bus/usb/devices/*` for the Intel T2 Touch Bar (`05ac:8302`) and,
/// if needed (or when `force_cycle` is `true`), binds `appletbdrm` or cycles
/// `bConfigurationValue` `0 -> 2` in pure Rust without external helper scripts.
pub fn recover_t2_touchbar(
    config: &T2RecoveryConfig,
    force_cycle: bool,
) -> std::io::Result<T2RecoveryOutcome> {
    let Some(dev_path) = find_usb_device(config)? else {
        return Ok(T2RecoveryOutcome::NotPresent);
    };
    let device_name = dev_path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("")
        .to_owned();

    let config_file = dev_path.join("bConfigurationValue");
    let previous_config = std::fs::read_to_string(&config_file)
        .unwrap_or_default()
        .trim()
        .to_owned();

    let display_iface = find_display_interface(&config.usb_devices_root, &dev_path, &device_name);
    let iface_name = display_iface
        .as_ref()
        .and_then(|p| p.file_name())
        .and_then(|n| n.to_str())
        .map(str::to_owned);

    let already_bound = display_iface.as_deref().is_some_and(|iface| {
        is_appletbdrm_bound(iface, iface_name.as_deref(), &config.appletbdrm_driver_dir)
    });

    if !force_cycle && previous_config == "2" && already_bound {
        return Ok(T2RecoveryOutcome::AlreadyBound {
            device_name,
            interface_name: iface_name,
        });
    }

    // Attempt direct `appletbdrm/bind` first when already in config 2 and not forcing a USB cycle.
    if !force_cycle
        && previous_config == "2"
        && let Some(name) = iface_name.as_deref()
    {
        let bind_path = config.appletbdrm_driver_dir.join("bind");
        if bind_path.exists() && std::fs::write(&bind_path, format!("{name}\n")).is_ok() {
            let now_bound = display_iface.as_deref().is_some_and(|iface| {
                is_appletbdrm_bound(iface, Some(name), &config.appletbdrm_driver_dir)
            });
            if now_bound {
                return Ok(T2RecoveryOutcome::Recovered {
                    device_name,
                    previous_config,
                    cycled_config: false,
                    bound_driver: true,
                });
            }
        }
    }

    // Cycle `bConfigurationValue` 0 -> 2 so the kernel re-enumerates configuration 2
    // interfaces (`bInterfaceClass == "10"`) and re-probes `appletbdrm` + HID children.
    let mut cycled_config = false;
    if config_file.exists() {
        std::fs::write(&config_file, "0\n")?;
        if !config.config_settle_delay.is_zero() {
            std::thread::sleep(config.config_settle_delay);
        }
        std::fs::write(&config_file, "2\n")?;
        cycled_config = true;
    }

    let post_iface = find_display_interface(&config.usb_devices_root, &dev_path, &device_name);
    let post_iface_name = post_iface
        .as_ref()
        .and_then(|p| p.file_name())
        .and_then(|n| n.to_str())
        .map(str::to_owned);
    let mut bound_driver = post_iface.as_deref().is_some_and(|iface| {
        is_appletbdrm_bound(
            iface,
            post_iface_name.as_deref(),
            &config.appletbdrm_driver_dir,
        )
    });

    if !bound_driver && let Some(name) = post_iface_name.as_deref() {
        let bind_path = config.appletbdrm_driver_dir.join("bind");
        if bind_path.exists() && std::fs::write(&bind_path, format!("{name}\n")).is_ok() {
            bound_driver = post_iface.as_deref().is_some_and(|iface| {
                is_appletbdrm_bound(iface, Some(name), &config.appletbdrm_driver_dir)
            });
        }
    }

    Ok(T2RecoveryOutcome::Recovered {
        device_name,
        previous_config,
        cycled_config,
        bound_driver,
    })
}

fn find_usb_device(config: &T2RecoveryConfig) -> std::io::Result<Option<PathBuf>> {
    let entries = match std::fs::read_dir(&config.usb_devices_root) {
        Ok(e) => e,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e),
    };
    let mut paths: Vec<PathBuf> = entries
        .flatten()
        .map(|e| e.path())
        .filter(|p| {
            p.file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|name| !name.contains(':'))
        })
        .collect();
    paths.sort();

    for dev in paths {
        let Ok(vid) = std::fs::read_to_string(dev.join("idVendor")) else {
            continue;
        };
        let Ok(pid) = std::fs::read_to_string(dev.join("idProduct")) else {
            continue;
        };
        if vid.trim().eq_ignore_ascii_case(&config.vendor_id)
            && pid.trim().eq_ignore_ascii_case(&config.product_id)
        {
            return Ok(Some(dev));
        }
    }
    Ok(None)
}

fn find_display_interface(
    usb_devices_root: &Path,
    dev_path: &Path,
    device_name: &str,
) -> Option<PathBuf> {
    let mut ifaces: Vec<PathBuf> = Vec::new();
    let prefix = format!("{device_name}:");

    for dir in [dev_path, usb_devices_root] {
        if let Ok(entries) = std::fs::read_dir(dir) {
            for entry in entries.flatten() {
                let p = entry.path();
                if let Some(name) = p.file_name().and_then(|n| n.to_str())
                    && name.starts_with(&prefix)
                    && !ifaces
                        .iter()
                        .any(|e| e.file_name().and_then(|n| n.to_str()) == Some(name))
                {
                    ifaces.push(p);
                }
            }
        }
    }
    ifaces.sort();

    // Class 0x10 ("10") is the Touch Bar DRM display interface.
    for iface in &ifaces {
        if let Ok(cls) = std::fs::read_to_string(iface.join("bInterfaceClass"))
            && cls.trim().eq_ignore_ascii_case("10")
        {
            return Some(iface.clone());
        }
    }

    ifaces.into_iter().find(|iface| {
        iface
            .file_name()
            .and_then(|n| n.to_str())
            .is_some_and(|n| n.ends_with(".1"))
    })
}

fn is_appletbdrm_bound(
    iface_path: &Path,
    iface_name: Option<&str>,
    appletbdrm_driver_dir: &Path,
) -> bool {
    let driver_link = iface_path.join("driver");
    if let Ok(target) =
        std::fs::canonicalize(&driver_link).or_else(|_| std::fs::read_link(&driver_link))
        && target
            .file_name()
            .and_then(|n| n.to_str())
            .is_some_and(|n| n == "appletbdrm")
    {
        return true;
    }
    iface_name.is_some_and(|name| appletbdrm_driver_dir.join(name).exists())
}
