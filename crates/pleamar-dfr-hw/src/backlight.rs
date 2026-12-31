//! Linux `/sys/class/backlight` discovery, Touch Bar OLED brightness/blanking control,
//! primary laptop display backlight reading (for adaptive brightness), and OLED idle-dim management.

use crate::{HwError, Result};
use pleamar_dfr_hal::{BacklightBackend, HalError};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

const FB_BLANK_UNBLANK: u32 = 0;
const FB_BLANK_POWERDOWN: u32 = 4;

/// Configuration for [`SysfsBacklightBackend`].
#[derive(Debug, Clone)]
pub struct BacklightConfig {
    /// Root sysfs backlight directory (defaults to `/sys/class/backlight`).
    pub sysfs_root: PathBuf,
    /// Explicit backlight device directory; skips discovery when `Some`.
    pub device_override: Option<PathBuf>,
    /// Case-insensitive substrings identifying Touch Bar backlight sysfs nodes.
    pub name_patterns: Vec<String>,
}

impl Default for BacklightConfig {
    fn default() -> Self {
        Self {
            sysfs_root: PathBuf::from("/sys/class/backlight"),
            device_override: None,
            name_patterns: vec![
                "appletb".to_owned(),
                "touchbar".to_owned(),
                "dfr".to_owned(),
            ],
        }
    }
}

/// Discovers the primary laptop display backlight directory (excluding Touch Bar nodes),
/// used for optional adaptive brightness tracking.
///
/// Prefers native GPU `"raw"` backlights (e.g. `intel_backlight`, `amdgpu_bl0`,
/// `apple-panel-bl`) over `"platform"` (`gmux_backlight`) and `"firmware"` (`acpi_video0`).
#[must_use]
pub fn discover_primary_backlight_dir(config: &BacklightConfig) -> Option<PathBuf> {
    let entries = std::fs::read_dir(&config.sysfs_root).ok()?;
    let mut dirs: Vec<PathBuf> = entries
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.join("max_brightness").is_file())
        .filter(|path| {
            let name = path
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or("")
                .to_ascii_lowercase();
            !config
                .name_patterns
                .iter()
                .any(|pat| name.contains(&pat.to_ascii_lowercase()))
        })
        .collect();
    dirs.sort_by_key(|p| {
        let rank = match std::fs::read_to_string(p.join("type"))
            .ok()
            .as_deref()
            .map(str::trim)
        {
            Some("raw") => 0u8,
            Some("platform") => 1u8,
            Some("firmware") => 2u8,
            _ => 3u8,
        };
        (rank, p.clone())
    });
    dirs.into_iter().next()
}

/// Reads the normalized (`0.0..=1.0`) brightness level from a primary backlight directory.
#[must_use]
pub fn read_backlight_level(device_dir: &Path) -> Option<f32> {
    let cur = read_sysfs_u32(&device_dir.join("brightness")).ok()?;
    let max = read_sysfs_u32(&device_dir.join("max_brightness"))
        .ok()?
        .max(1);
    Some((cur as f32 / max as f32).clamp(0.0, 1.0))
}

/// Discovers a Touch Bar backlight directory under `config.sysfs_root`.
pub fn discover_backlight_dir(config: &BacklightConfig) -> Result<PathBuf> {
    if let Some(dir) = &config.device_override {
        if dir.join("max_brightness").is_file() {
            return Ok(dir.clone());
        }
        return Err(HwError::DeviceNotFound(format!(
            "backlight override missing max_brightness: {}",
            dir.display()
        )));
    }

    let entries = std::fs::read_dir(&config.sysfs_root).map_err(|e| {
        HwError::DeviceNotFound(format!("cannot read {}: {e}", config.sysfs_root.display()))
    })?;

    let mut dirs: Vec<PathBuf> = entries
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.join("max_brightness").is_file())
        .collect();
    dirs.sort();

    for path in dirs {
        let name = path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("")
            .to_ascii_lowercase();
        if config
            .name_patterns
            .iter()
            .any(|pat| name.contains(&pat.to_ascii_lowercase()))
        {
            return Ok(path);
        }
    }

    Err(HwError::DeviceNotFound(format!(
        "no Touch Bar backlight node found under {}",
        config.sysfs_root.display()
    )))
}

#[derive(Debug, Clone)]
struct SysfsBacklightActive {
    device_dir: PathBuf,
    max_brightness: u32,
    has_bl_power: bool,
    last_nonzero_brightness: f32,
}

/// Linux `sysfs` backlight backend (`/sys/class/backlight/<dev>`).
#[derive(Debug, Clone)]
pub struct SysfsBacklightBackend {
    config: BacklightConfig,
    active: Option<SysfsBacklightActive>,
}

impl SysfsBacklightBackend {
    /// Discovers and opens a Touch Bar sysfs backlight control directory.
    pub fn open(config: BacklightConfig) -> Result<Self> {
        let active = Self::open_active(&config)?;
        Ok(Self {
            config,
            active: Some(active),
        })
    }

    /// Creates a dormant [`SysfsBacklightBackend`] when the backlight sysfs node
    /// has not probed yet; call [`Self::reopen`] later.
    #[must_use]
    pub fn open_dormant(config: BacklightConfig) -> Self {
        Self {
            config,
            active: None,
        }
    }

    /// Opens the Touch Bar backlight node if present, or returns a dormant backend.
    #[must_use]
    pub fn open_or_dormant(config: BacklightConfig) -> Self {
        match Self::open(config.clone()) {
            Ok(backend) => backend,
            Err(_) => Self::open_dormant(config),
        }
    }

    /// Returns `true` if a sysfs backlight directory is currently attached.
    #[must_use]
    pub fn is_active(&self) -> bool {
        self.active.is_some()
    }

    /// Returns the resolved sysfs backlight directory when active.
    #[must_use]
    pub fn device_dir(&self) -> Option<&Path> {
        self.active.as_ref().map(|a| a.device_dir.as_path())
    }

    /// Returns the raw hardware `max_brightness` when active.
    #[must_use]
    pub fn max_brightness(&self) -> Option<u32> {
        self.active.as_ref().map(|a| a.max_brightness)
    }

    /// Releases cached backlight sysfs metadata cleanly before sleep or USB bus cycling.
    pub fn release_device(&mut self) {
        self.active = None;
    }

    /// Re-discovers and re-reads sysfs backlight limits after resume/hotplug.
    pub fn reopen(&mut self) -> Result<()> {
        self.active = None;
        let active = Self::open_active(&self.config)?;
        self.active = Some(active);
        Ok(())
    }

    fn open_active(config: &BacklightConfig) -> Result<SysfsBacklightActive> {
        let device_dir = discover_backlight_dir(config)?;
        let max_brightness = read_sysfs_u32(&device_dir.join("max_brightness"))?.max(1);
        let has_bl_power = device_dir.join("bl_power").exists();
        let current = read_sysfs_u32(&device_dir.join("brightness")).unwrap_or(max_brightness);
        let norm = (current as f32 / max_brightness as f32).clamp(0.0, 1.0);
        Ok(SysfsBacklightActive {
            device_dir,
            max_brightness,
            has_bl_power,
            last_nonzero_brightness: if norm > 0.01 { norm } else { 1.0 },
        })
    }

    fn map_sysfs_err(&mut self, err: HwError) -> HalError {
        if err.is_recoverable_disconnect() {
            self.active = None;
        }
        err.into()
    }
}

impl BacklightBackend for SysfsBacklightBackend {
    fn is_active(&self) -> bool {
        self.is_active()
    }

    fn release_device(&mut self) -> pleamar_dfr_hal::Result<()> {
        self.release_device();
        Ok(())
    }

    fn reopen(&mut self) -> pleamar_dfr_hal::Result<()> {
        self.reopen().map_err(HalError::from)
    }

    fn brightness(&self) -> pleamar_dfr_hal::Result<f32> {
        let Some(active) = self.active.as_ref() else {
            return Err(HalError::Disconnected(
                "backlight device is not attached".into(),
            ));
        };
        let raw = read_sysfs_u32(&active.device_dir.join("brightness"))?;
        Ok((raw as f32 / active.max_brightness as f32).clamp(0.0, 1.0))
    }

    fn set_brightness(&mut self, level: f32) -> pleamar_dfr_hal::Result<()> {
        if !level.is_finite() || !(0.0..=1.0).contains(&level) {
            return Err(HalError::InvalidValue(format!(
                "brightness {level} must be within 0.0..=1.0"
            )));
        }
        let Some(active) = self.active.as_mut() else {
            return Err(HalError::Disconnected(
                "backlight device is not attached".into(),
            ));
        };
        if level > 0.01 {
            active.last_nonzero_brightness = level;
        }
        let raw = if level <= 0.01 {
            0
        } else {
            ((level * active.max_brightness as f32).round() as u32).clamp(1, active.max_brightness)
        };
        let path = active.device_dir.join("brightness");
        if let Err(err) = write_sysfs_u32(&path, raw) {
            return Err(self.map_sysfs_err(err));
        }
        Ok(())
    }

    fn steps(&self) -> Option<u32> {
        self.active.as_ref().map(|a| a.max_brightness)
    }

    fn is_blanked(&self) -> pleamar_dfr_hal::Result<bool> {
        let Some(active) = self.active.as_ref() else {
            return Err(HalError::Disconnected(
                "backlight device is not attached".into(),
            ));
        };
        if active.has_bl_power {
            let power = read_sysfs_u32(&active.device_dir.join("bl_power"))?;
            Ok(power != FB_BLANK_UNBLANK)
        } else {
            Ok(read_sysfs_u32(&active.device_dir.join("brightness"))? == 0)
        }
    }

    fn set_blanked(&mut self, blanked: bool) -> pleamar_dfr_hal::Result<()> {
        let Some(active) = self.active.as_ref() else {
            return Err(HalError::Disconnected(
                "backlight device is not attached".into(),
            ));
        };
        let device_dir = active.device_dir.clone();
        let has_bl_power = active.has_bl_power;
        let last_nonzero = active.last_nonzero_brightness;

        if has_bl_power {
            let val = if blanked {
                FB_BLANK_POWERDOWN
            } else {
                FB_BLANK_UNBLANK
            };
            if let Err(err) = write_sysfs_u32(&device_dir.join("bl_power"), val) {
                return Err(self.map_sysfs_err(err));
            }
        }
        if blanked {
            if let Err(err) = write_sysfs_u32(&device_dir.join("brightness"), 0) {
                return Err(self.map_sysfs_err(err));
            }
        } else if self.brightness()? == 0.0 {
            self.set_brightness(last_nonzero)?;
        }
        Ok(())
    }
}

fn read_sysfs_u32(path: &Path) -> Result<u32> {
    let text = std::fs::read_to_string(path).map_err(|e| {
        if e.kind() == std::io::ErrorKind::NotFound {
            HwError::Disconnected(format!("sysfs node vanished: {}", path.display()))
        } else {
            HwError::from(e)
        }
    })?;
    text.trim()
        .parse::<u32>()
        .map_err(|e| HwError::DeviceNotFound(format!("invalid integer in {}: {e}", path.display())))
}

fn write_sysfs_u32(path: &Path, val: u32) -> Result<()> {
    std::fs::write(path, format!("{val}\n")).map_err(|e| {
        if e.kind() == std::io::ErrorKind::NotFound {
            HwError::Disconnected(format!("sysfs node vanished: {}", path.display()))
        } else {
            HwError::from(e)
        }
    })?;
    Ok(())
}

/// Configuration for [`OledPowerManager`].
#[derive(Debug, Clone)]
pub struct OledPowerConfig {
    /// Idle duration before dimming begins.
    pub dim_after: Duration,
    /// Duration of the smooth fade from `active_brightness` to `dim_brightness`.
    pub fade_duration: Duration,
    /// Total idle duration before blanking the OLED strip completely.
    pub blank_after: Duration,
    /// Target normalized brightness when dimmed.
    pub dim_brightness: f32,
    /// Target normalized brightness when active.
    pub active_brightness: f32,
}

impl Default for OledPowerConfig {
    fn default() -> Self {
        Self {
            dim_after: Duration::from_secs(45),
            fade_duration: Duration::from_millis(1500),
            blank_after: Duration::from_secs(60),
            dim_brightness: 0.15,
            active_brightness: 1.0,
        }
    }
}

/// Current OLED power state managed by [`OledPowerManager`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OledPowerState {
    Active,
    Dimming,
    Dimmed,
    Blanked,
}

/// Manages smooth OLED idle dimming, burn-in blanking, and instant activity wake.
#[derive(Debug)]
pub struct OledPowerManager {
    config: OledPowerConfig,
    last_activity: Instant,
    state: OledPowerState,
    last_applied_brightness: f32,
}

impl OledPowerManager {
    /// Creates a new [`OledPowerManager`] initialized as active at `now`.
    #[must_use]
    pub fn new(mut config: OledPowerConfig, now: Instant) -> Self {
        let defaults = OledPowerConfig::default();
        config.active_brightness = if config.active_brightness.is_finite() {
            config.active_brightness.clamp(0.0, 1.0)
        } else {
            defaults.active_brightness
        };
        config.dim_brightness = if config.dim_brightness.is_finite() {
            config.dim_brightness.clamp(0.0, 1.0)
        } else {
            defaults.dim_brightness
        };
        Self {
            last_applied_brightness: config.active_brightness,
            config,
            last_activity: now,
            state: OledPowerState::Active,
        }
    }

    /// Returns the current [`OledPowerState`].
    #[must_use]
    pub fn state(&self) -> OledPowerState {
        self.state
    }

    /// Returns how long until the OLED idle state machine next needs a [`Self::tick`]
    /// (e.g. start of dimming, ~60 Hz fade step while dimming, or blank deadline),
    /// or `None` when already blanked or no timers are active.
    #[must_use]
    pub fn next_tick_in(&self, now: Instant) -> Option<Duration> {
        let idle = now.saturating_duration_since(self.last_activity);
        if !self.config.blank_after.is_zero() && idle >= self.config.blank_after {
            return (self.state != OledPowerState::Blanked).then_some(Duration::ZERO);
        }

        if !self.config.dim_after.is_zero() {
            if idle < self.config.dim_after {
                let until_dim = self.config.dim_after - idle;
                return Some(if !self.config.blank_after.is_zero() {
                    until_dim.min(self.config.blank_after - idle)
                } else {
                    until_dim
                });
            }
            if !self.config.fade_duration.is_zero() {
                let fade_end = self.config.dim_after + self.config.fade_duration;
                if idle < fade_end {
                    let step = Duration::from_millis(16);
                    let until_fade_end = fade_end - idle;
                    let until_next = step.min(until_fade_end);
                    return Some(if !self.config.blank_after.is_zero() {
                        until_next.min(self.config.blank_after - idle)
                    } else {
                        until_next
                    });
                }
            }
            if self.state != OledPowerState::Dimmed {
                return Some(Duration::ZERO);
            }
        }

        if !self.config.blank_after.is_zero() {
            return Some(self.config.blank_after - idle);
        }
        if self.config.dim_after.is_zero() && self.state != OledPowerState::Active {
            return Some(Duration::ZERO);
        }
        None
    }

    /// Updates target active brightness (e.g. from user brightness slider).
    pub fn set_active_brightness(
        &mut self,
        level: f32,
        backend: &mut dyn BacklightBackend,
    ) -> pleamar_dfr_hal::Result<()> {
        if !level.is_finite() {
            return Err(HalError::InvalidValue(format!(
                "brightness {level} must be finite within 0.0..=1.0"
            )));
        }
        let clamped = level.clamp(0.0, 1.0);
        self.config.active_brightness = clamped;
        if self.state == OledPowerState::Active {
            self.apply_brightness(clamped, backend)?;
        }
        Ok(())
    }

    /// Explicitly blanks or unblanks the OLED while keeping internal power state in sync.
    pub fn set_blanked(
        &mut self,
        blanked: bool,
        now: Instant,
        backend: &mut dyn BacklightBackend,
    ) -> pleamar_dfr_hal::Result<()> {
        if blanked {
            backend.set_blanked(true)?;
            self.state = OledPowerState::Blanked;
            self.last_applied_brightness = 0.0;
        } else {
            self.last_activity = now;
            backend.set_blanked(false)?;
            self.state = OledPowerState::Active;
            self.apply_brightness(self.config.active_brightness, backend)?;
        }
        Ok(())
    }

    /// Records touch or keyboard activity and wakes the Touch Bar immediately.
    pub fn note_activity(
        &mut self,
        now: Instant,
        backend: &mut dyn BacklightBackend,
    ) -> pleamar_dfr_hal::Result<()> {
        self.last_activity = now;
        if self.state == OledPowerState::Blanked {
            backend.set_blanked(false)?;
        }
        if self.state != OledPowerState::Active {
            self.state = OledPowerState::Active;
            self.apply_brightness(self.config.active_brightness, backend)?;
        }
        Ok(())
    }

    /// Updates [`OledPowerConfig`] dynamically (for `ApplyConfig` / hot-reload) and
    /// immediately re-evaluates the idle state against `now`.
    pub fn update_config(
        &mut self,
        mut new_config: OledPowerConfig,
        preserve_active_brightness: bool,
        now: Instant,
        backend: &mut dyn BacklightBackend,
    ) -> pleamar_dfr_hal::Result<OledPowerState> {
        let defaults = OledPowerConfig::default();
        new_config.active_brightness = if new_config.active_brightness.is_finite() {
            new_config.active_brightness.clamp(0.0, 1.0)
        } else {
            defaults.active_brightness
        };
        new_config.dim_brightness = if new_config.dim_brightness.is_finite() {
            new_config.dim_brightness.clamp(0.0, 1.0)
        } else {
            defaults.dim_brightness
        };
        if preserve_active_brightness {
            new_config.active_brightness = self.config.active_brightness;
        }
        self.config = new_config;
        let state = self.tick(now, backend)?;
        if state == OledPowerState::Active {
            self.apply_brightness(self.config.active_brightness, backend)?;
        }
        Ok(state)
    }

    /// Advances idle dim/blank state machine and updates `backend` as needed.
    ///
    /// `Duration::ZERO` for `dim_after` or `blank_after` disables that stage.
    pub fn tick(
        &mut self,
        now: Instant,
        backend: &mut dyn BacklightBackend,
    ) -> pleamar_dfr_hal::Result<OledPowerState> {
        let idle = now.saturating_duration_since(self.last_activity);
        if !self.config.blank_after.is_zero() && idle >= self.config.blank_after {
            if self.state != OledPowerState::Blanked {
                backend.set_blanked(true)?;
                self.state = OledPowerState::Blanked;
                self.last_applied_brightness = 0.0;
            }
            return Ok(self.state);
        }

        if !self.config.dim_after.is_zero() && idle >= self.config.dim_after {
            if self.state == OledPowerState::Blanked {
                backend.set_blanked(false)?;
            }
            let eff_dim = self
                .config
                .dim_brightness
                .min(self.config.active_brightness);
            let fade_elapsed = idle - self.config.dim_after;
            if self.config.fade_duration.is_zero() || fade_elapsed >= self.config.fade_duration {
                self.state = OledPowerState::Dimmed;
                self.apply_brightness(eff_dim, backend)?;
            } else {
                self.state = OledPowerState::Dimming;
                let t = (fade_elapsed.as_secs_f32() / self.config.fade_duration.as_secs_f32())
                    .clamp(0.0, 1.0);
                let target =
                    self.config.active_brightness + (eff_dim - self.config.active_brightness) * t;
                self.apply_brightness(target, backend)?;
            }
            return Ok(self.state);
        }

        if self.state == OledPowerState::Blanked {
            backend.set_blanked(false)?;
        }
        if self.state != OledPowerState::Active {
            self.state = OledPowerState::Active;
            self.apply_brightness(self.config.active_brightness, backend)?;
        }
        Ok(self.state)
    }

    fn apply_brightness(
        &mut self,
        level: f32,
        backend: &mut dyn BacklightBackend,
    ) -> pleamar_dfr_hal::Result<()> {
        if (self.last_applied_brightness - level).abs() > 0.005 {
            backend.set_brightness(level)?;
            self.last_applied_brightness = level;
        }
        Ok(())
    }
}
