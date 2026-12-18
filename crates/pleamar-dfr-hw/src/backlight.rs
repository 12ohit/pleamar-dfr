//! Linux `/sys/class/backlight` discovery, brightness/blanking control,
//! and OLED idle-dim / burn-in power management.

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
#[must_use]
pub fn discover_primary_backlight_dir(config: &BacklightConfig) -> Option<PathBuf> {
    let entries = std::fs::read_dir(&config.sysfs_root).ok()?;
    let mut dirs: Vec<PathBuf> = entries
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.join("max_brightness").is_file())
        .collect();
    dirs.sort();
    dirs.into_iter().find(|path| {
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

/// Linux `sysfs` backlight backend (`/sys/class/backlight/<dev>`).
#[derive(Debug, Clone)]
pub struct SysfsBacklightBackend {
    config: BacklightConfig,
    device_dir: PathBuf,
    max_brightness: u32,
    has_bl_power: bool,
    last_nonzero_brightness: f32,
}

impl SysfsBacklightBackend {
    /// Discovers and opens a Touch Bar sysfs backlight control directory.
    pub fn open(config: BacklightConfig) -> Result<Self> {
        let device_dir = discover_backlight_dir(&config)?;
        let max_brightness = read_sysfs_u32(&device_dir.join("max_brightness"))?.max(1);
        let has_bl_power = device_dir.join("bl_power").exists();
        let current = read_sysfs_u32(&device_dir.join("brightness")).unwrap_or(max_brightness);
        let norm = (current as f32 / max_brightness as f32).clamp(0.0, 1.0);
        Ok(Self {
            config,
            device_dir,
            max_brightness,
            has_bl_power,
            last_nonzero_brightness: if norm > 0.01 { norm } else { 1.0 },
        })
    }

    /// Returns the resolved sysfs backlight directory.
    #[must_use]
    pub fn device_dir(&self) -> &Path {
        &self.device_dir
    }

    /// Returns the raw hardware `max_brightness`.
    #[must_use]
    pub fn max_brightness(&self) -> u32 {
        self.max_brightness
    }

    /// Re-discovers and re-reads sysfs backlight limits after resume/hotplug.
    pub fn reopen(&mut self) -> Result<()> {
        *self = Self::open(self.config.clone())?;
        Ok(())
    }
}

impl BacklightBackend for SysfsBacklightBackend {
    fn brightness(&self) -> pleamar_dfr_hal::Result<f32> {
        let raw = read_sysfs_u32(&self.device_dir.join("brightness"))?;
        Ok((raw as f32 / self.max_brightness as f32).clamp(0.0, 1.0))
    }

    fn set_brightness(&mut self, level: f32) -> pleamar_dfr_hal::Result<()> {
        if !level.is_finite() || !(0.0..=1.0).contains(&level) {
            return Err(HalError::InvalidValue(format!(
                "brightness {level} must be within 0.0..=1.0"
            )));
        }
        if level > 0.01 {
            self.last_nonzero_brightness = level;
        }
        let raw = if level <= 0.01 {
            0
        } else {
            ((level * self.max_brightness as f32).round() as u32).clamp(1, self.max_brightness)
        };
        write_sysfs_u32(&self.device_dir.join("brightness"), raw)?;
        Ok(())
    }

    fn steps(&self) -> Option<u32> {
        Some(self.max_brightness)
    }

    fn is_blanked(&self) -> pleamar_dfr_hal::Result<bool> {
        if self.has_bl_power {
            let power = read_sysfs_u32(&self.device_dir.join("bl_power"))?;
            Ok(power != FB_BLANK_UNBLANK)
        } else {
            Ok(read_sysfs_u32(&self.device_dir.join("brightness"))? == 0)
        }
    }

    fn set_blanked(&mut self, blanked: bool) -> pleamar_dfr_hal::Result<()> {
        if self.has_bl_power {
            let val = if blanked {
                FB_BLANK_POWERDOWN
            } else {
                FB_BLANK_UNBLANK
            };
            write_sysfs_u32(&self.device_dir.join("bl_power"), val)?;
        }
        if blanked {
            write_sysfs_u32(&self.device_dir.join("brightness"), 0)?;
        } else if self.brightness()? == 0.0 {
            self.set_brightness(self.last_nonzero_brightness)?;
        }
        Ok(())
    }
}

fn read_sysfs_u32(path: &Path) -> Result<u32> {
    let text = std::fs::read_to_string(path)?;
    text.trim()
        .parse::<u32>()
        .map_err(|e| HwError::DeviceNotFound(format!("invalid integer in {}: {e}", path.display())))
}

fn write_sysfs_u32(path: &Path, val: u32) -> Result<()> {
    std::fs::write(path, format!("{val}\n"))?;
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
    pub fn new(config: OledPowerConfig, now: Instant) -> Self {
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

    /// Updates target active brightness (e.g. from user brightness slider).
    pub fn set_active_brightness(
        &mut self,
        level: f32,
        backend: &mut dyn BacklightBackend,
    ) -> pleamar_dfr_hal::Result<()> {
        let clamped = level.clamp(0.0, 1.0);
        self.config.active_brightness = clamped;
        if self.state == OledPowerState::Active {
            self.apply_brightness(clamped, backend)?;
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

    /// Advances idle dim/blank state machine and updates `backend` as needed.
    pub fn tick(
        &mut self,
        now: Instant,
        backend: &mut dyn BacklightBackend,
    ) -> pleamar_dfr_hal::Result<OledPowerState> {
        let idle = now.saturating_duration_since(self.last_activity);
        if idle >= self.config.blank_after {
            if self.state != OledPowerState::Blanked {
                backend.set_blanked(true)?;
                self.state = OledPowerState::Blanked;
                self.last_applied_brightness = 0.0;
            }
            return Ok(self.state);
        }

        if idle >= self.config.dim_after {
            let fade_elapsed = idle - self.config.dim_after;
            if self.config.fade_duration.is_zero() || fade_elapsed >= self.config.fade_duration {
                if self.state != OledPowerState::Dimmed {
                    self.state = OledPowerState::Dimmed;
                    self.apply_brightness(self.config.dim_brightness, backend)?;
                }
            } else {
                self.state = OledPowerState::Dimming;
                let t = (fade_elapsed.as_secs_f32() / self.config.fade_duration.as_secs_f32())
                    .clamp(0.0, 1.0);
                let target = self.config.active_brightness
                    + (self.config.dim_brightness - self.config.active_brightness) * t;
                self.apply_brightness(target, backend)?;
            }
            return Ok(self.state);
        }

        self.state = OledPowerState::Active;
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
