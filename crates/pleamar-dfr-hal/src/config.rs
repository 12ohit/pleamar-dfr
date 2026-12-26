//! Shared TOML user/system configuration, validation, clamping, and atomic saving
//! for `pleamar-dfr` and `pleamar-dfrd`.

use std::collections::HashSet;
use std::fmt;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

/// System-wide configuration path read by both `pleamar-dfrd` (TTY/fallback) and `pleamar-dfr`.
pub const DEFAULT_SYSTEM_CONFIG_PATH: &str = "/etc/pleamar-dfr/config.toml";

/// Minimum allowed non-zero `dim_after_secs` value.
pub const MIN_DIM_AFTER_SECS: u64 = 5;
/// Maximum allowed `dim_after_secs` value (1 hour).
pub const MAX_DIM_AFTER_SECS: u64 = 3600;
/// Minimum allowed non-zero `blank_after_secs` value.
pub const MIN_BLANK_AFTER_SECS: u64 = 10;
/// Maximum allowed `blank_after_secs` value (2 hours).
pub const MAX_BLANK_AFTER_SECS: u64 = 7200;
/// Maximum allowed `fade_duration_ms` value (5 seconds).
pub const MAX_FADE_DURATION_MS: u64 = 5000;
/// Minimum allowed `dim_brightness` value (`> 0.01` off cutoff in `backlight.rs`).
pub const MIN_DIM_BRIGHTNESS: f32 = 0.02;
/// Maximum allowed `dim_brightness` value.
pub const MAX_DIM_BRIGHTNESS: f32 = 0.80;
/// Minimum allowed `active_brightness` and `min_adaptive_brightness` value.
pub const MIN_ACTIVE_BRIGHTNESS: f32 = 0.05;
/// Maximum allowed `active_brightness` and `min_adaptive_brightness` value.
pub const MAX_ACTIVE_BRIGHTNESS: f32 = 1.0;
/// Maximum allowed `pixel_shift.max_shift_x_px`.
pub const MAX_PIXEL_SHIFT_X: u16 = 8;
/// Maximum allowed `pixel_shift.max_shift_y_px`.
pub const MAX_PIXEL_SHIFT_Y: u16 = 4;
/// Minimum allowed `pixel_shift.step_interval_secs`.
pub const MIN_PIXEL_SHIFT_INTERVAL_SECS: u64 = 5;
/// Maximum allowed `pixel_shift.step_interval_secs`.
pub const MAX_PIXEL_SHIFT_INTERVAL_SECS: u64 = 3600;

/// OLED idle power, brightness, and wake configuration (`[oled]`).
#[derive(Debug, Clone, PartialEq)]
pub struct OledSettings {
    /// Idle seconds before dimming (`0` disables dimming; otherwise `5..=3600`).
    pub dim_after_secs: u64,
    /// Idle seconds before blanking (`0` disables auto-blank; otherwise `10..=7200`).
    pub blank_after_secs: u64,
    /// Smooth fade duration in milliseconds (`0..=5000`).
    pub fade_duration_ms: u64,
    /// Normalized dimmed brightness (`0.02..=0.80`).
    pub dim_brightness: f32,
    /// Normalized active brightness (`0.05..=1.0`); ceiling when adaptive brightness is enabled.
    pub active_brightness: f32,
    /// Scale active brightness dynamically with the primary display backlight.
    pub adaptive_brightness: bool,
    /// Minimum adaptive brightness floor (`0.05..=1.0`).
    pub min_adaptive_brightness: f32,
    /// Keep awake and wake on physical keyboard activity (including `KEY_FN`).
    pub wake_on_keyboard: bool,
    /// Keep awake and wake on mouse/trackpad pointer activity.
    pub wake_on_pointer: bool,
    /// Swallow the first tap that wakes a blanked OLED instead of forwarding it.
    pub suppress_wake_touch: bool,
}

impl Default for OledSettings {
    fn default() -> Self {
        Self {
            dim_after_secs: 45,
            blank_after_secs: 60,
            fade_duration_ms: 1500,
            dim_brightness: 0.15,
            active_brightness: 1.0,
            adaptive_brightness: true,
            min_adaptive_brightness: 0.25,
            wake_on_keyboard: true,
            wake_on_pointer: true,
            suppress_wake_touch: true,
        }
    }
}

/// OLED periodic pixel-shift configuration (`[pixel_shift]`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PixelShiftSettings {
    /// Enable periodic `±max_shift_x_px × ±max_shift_y_px` orbital shifting.
    pub enabled: bool,
    /// Maximum horizontal shift in logical pixels (`0..=8`).
    pub max_shift_x_px: u16,
    /// Maximum vertical shift in logical pixels (`0..=4`).
    pub max_shift_y_px: u16,
    /// Seconds between 1-pixel shifts (`5..=3600`).
    pub step_interval_secs: u64,
}

/// Unclipped logical safe area remaining under the active pixel-shift settings.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SafeArea {
    /// Horizontal margin inset from left and right edges in logical pixels.
    pub inset_x: u16,
    /// Vertical margin inset from top and bottom edges in logical pixels.
    pub inset_y: u16,
    /// Safe logical width (`logical_width.saturating_sub(2 * inset_x)`).
    pub width: u32,
    /// Safe logical height (`logical_height.saturating_sub(2 * inset_y)`).
    pub height: u32,
}

pub(crate) const fn compute_safe_insets(enabled: bool, max_x: u16, max_y: u16) -> (u16, u16) {
    if !enabled {
        return (0, 0);
    }
    let ix = if max_x > MAX_PIXEL_SHIFT_X {
        MAX_PIXEL_SHIFT_X
    } else {
        max_x
    };
    let iy = if max_y > MAX_PIXEL_SHIFT_Y {
        MAX_PIXEL_SHIFT_Y
    } else {
        max_y
    };
    (ix, iy)
}

pub(crate) const fn compute_safe_area(
    enabled: bool,
    max_x: u16,
    max_y: u16,
    logical_width: u32,
    logical_height: u32,
) -> SafeArea {
    let (inset_x, inset_y) = compute_safe_insets(enabled, max_x, max_y);
    SafeArea {
        inset_x,
        inset_y,
        width: logical_width.saturating_sub(2 * inset_x as u32),
        height: logical_height.saturating_sub(2 * inset_y as u32),
    }
}

impl PixelShiftSettings {
    /// Returns `(inset_x, inset_y)` in logical pixels that remain unclipped across
    /// the full orbital pixel-shift sweep (`(0, 0)` when disabled).
    #[must_use]
    pub const fn safe_insets(&self) -> (u16, u16) {
        compute_safe_insets(self.enabled, self.max_shift_x_px, self.max_shift_y_px)
    }

    /// Computes the unclipped logical [`SafeArea`] for a panel of `logical_width` × `logical_height`.
    #[must_use]
    pub const fn safe_area(&self, logical_width: u32, logical_height: u32) -> SafeArea {
        compute_safe_area(
            self.enabled,
            self.max_shift_x_px,
            self.max_shift_y_px,
            logical_width,
            logical_height,
        )
    }
}

impl Default for PixelShiftSettings {
    fn default() -> Self {
        Self {
            enabled: true,
            max_shift_x_px: 2,
            max_shift_y_px: 1,
            step_interval_secs: 60,
        }
    }
}

/// Complete user-customizable configuration shared between `pleamar-dfr` and `pleamar-dfrd`.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct UserConfig {
    pub oled: OledSettings,
    pub pixel_shift: PixelShiftSettings,
}

/// Error returned while parsing or saving `config.toml`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConfigError {
    pub line: Option<usize>,
    pub message: String,
}

impl ConfigError {
    fn new(message: impl Into<String>) -> Self {
        Self {
            line: None,
            message: message.into(),
        }
    }

    fn at_line(line: usize, message: impl Into<String>) -> Self {
        Self {
            line: Some(line),
            message: message.into(),
        }
    }
}

impl fmt::Display for ConfigError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.line {
            Some(line) => write!(f, "line {line}: {}", self.message),
            None => write!(f, "{}", self.message),
        }
    }
}

impl std::error::Error for ConfigError {}

impl UserConfig {
    /// Parses a complete TOML document on top of [`UserConfig::default`].
    pub fn from_toml_str(src: &str) -> Result<Self, ConfigError> {
        let mut cfg = Self::default();
        cfg.merge_toml_str(src)?;
        Ok(cfg)
    }

    /// Merges keys present in `src` onto `self`, returning a [`ConfigError`] on syntax,
    /// type, duplicate-key, or unknown-key errors.
    pub fn merge_toml_str(&mut self, src: &str) -> Result<(), ConfigError> {
        let mut section: Option<String> = None;
        let mut seen_keys: HashSet<(String, String)> = HashSet::new();

        for (idx, raw_line) in src.lines().enumerate() {
            let line_no = idx + 1;
            let stripped = strip_toml_comment(raw_line).trim();
            if stripped.is_empty() {
                continue;
            }
            if stripped.starts_with('[') {
                if !stripped.ends_with(']') || stripped.starts_with("[[") {
                    return Err(ConfigError::at_line(
                        line_no,
                        format!("invalid table header '{stripped}'"),
                    ));
                }
                let name = stripped[1..stripped.len() - 1].trim();
                match name {
                    "oled" | "pixel_shift" => section = Some(name.to_owned()),
                    other => {
                        return Err(ConfigError::at_line(
                            line_no,
                            format!("unknown config section '[{other}]'"),
                        ));
                    }
                }
                continue;
            }

            let Some((raw_key, raw_val)) = stripped.split_once('=') else {
                return Err(ConfigError::at_line(
                    line_no,
                    format!("expected 'key = value', got '{stripped}'"),
                ));
            };
            let key = raw_key.trim();
            let val = raw_val.trim();
            if key.is_empty() || val.is_empty() {
                return Err(ConfigError::at_line(
                    line_no,
                    format!("empty key or value in '{stripped}'"),
                ));
            }
            let Some(sec) = section.as_deref() else {
                return Err(ConfigError::at_line(
                    line_no,
                    format!("key '{key}' must be under [oled] or [pixel_shift]"),
                ));
            };
            if !seen_keys.insert((sec.to_owned(), key.to_owned())) {
                return Err(ConfigError::at_line(
                    line_no,
                    format!("duplicate key '{sec}.{key}'"),
                ));
            }
            self.set_field(sec, key, val)
                .map_err(|msg| ConfigError::at_line(line_no, msg))?;
        }
        Ok(())
    }

    /// Validates and clamps every field to safe hardware bounds, returning human-readable warnings.
    #[must_use]
    pub fn sanitized(&self) -> (Self, Vec<String>) {
        let mut out = self.clone();
        let mut warnings = Vec::new();

        if out.oled.dim_after_secs > 0 && out.oled.dim_after_secs < MIN_DIM_AFTER_SECS {
            warnings.push(format!(
                "oled.dim_after_secs={} clamped to minimum {MIN_DIM_AFTER_SECS}s (use 0 to disable dimming)",
                out.oled.dim_after_secs
            ));
            out.oled.dim_after_secs = MIN_DIM_AFTER_SECS;
        } else if out.oled.dim_after_secs > MAX_DIM_AFTER_SECS {
            warnings.push(format!(
                "oled.dim_after_secs={} clamped to maximum {MAX_DIM_AFTER_SECS}s",
                out.oled.dim_after_secs
            ));
            out.oled.dim_after_secs = MAX_DIM_AFTER_SECS;
        }

        if out.oled.blank_after_secs == 0 {
            warnings.push(
                "oled.blank_after_secs=0 disables OLED auto-blanking and increases burn-in risk"
                    .to_owned(),
            );
        } else if out.oled.blank_after_secs < MIN_BLANK_AFTER_SECS {
            warnings.push(format!(
                "oled.blank_after_secs={} clamped to minimum {MIN_BLANK_AFTER_SECS}s (use 0 to disable blanking)",
                out.oled.blank_after_secs
            ));
            out.oled.blank_after_secs = MIN_BLANK_AFTER_SECS;
        } else if out.oled.blank_after_secs > MAX_BLANK_AFTER_SECS {
            warnings.push(format!(
                "oled.blank_after_secs={} clamped to maximum {MAX_BLANK_AFTER_SECS}s",
                out.oled.blank_after_secs
            ));
            out.oled.blank_after_secs = MAX_BLANK_AFTER_SECS;
        }

        if out.oled.blank_after_secs > 0
            && out.oled.dim_after_secs > 0
            && out.oled.dim_after_secs >= out.oled.blank_after_secs
        {
            warnings.push(format!(
                "oled.dim_after_secs ({}) >= oled.blank_after_secs ({}); dimming will be skipped",
                out.oled.dim_after_secs, out.oled.blank_after_secs
            ));
        }

        if out.oled.fade_duration_ms > MAX_FADE_DURATION_MS {
            warnings.push(format!(
                "oled.fade_duration_ms={} clamped to maximum {MAX_FADE_DURATION_MS}ms",
                out.oled.fade_duration_ms
            ));
            out.oled.fade_duration_ms = MAX_FADE_DURATION_MS;
        }

        clamp_f32_field(
            "oled.dim_brightness",
            &mut out.oled.dim_brightness,
            MIN_DIM_BRIGHTNESS,
            MAX_DIM_BRIGHTNESS,
            OledSettings::default().dim_brightness,
            &mut warnings,
        );
        clamp_f32_field(
            "oled.active_brightness",
            &mut out.oled.active_brightness,
            MIN_ACTIVE_BRIGHTNESS,
            MAX_ACTIVE_BRIGHTNESS,
            OledSettings::default().active_brightness,
            &mut warnings,
        );
        clamp_f32_field(
            "oled.min_adaptive_brightness",
            &mut out.oled.min_adaptive_brightness,
            MIN_ACTIVE_BRIGHTNESS,
            MAX_ACTIVE_BRIGHTNESS,
            OledSettings::default().min_adaptive_brightness,
            &mut warnings,
        );

        if !out.pixel_shift.enabled {
            warnings.push(
                "pixel_shift.enabled=false disables OLED pixel shifting and increases burn-in risk"
                    .to_owned(),
            );
        }
        if out.pixel_shift.max_shift_x_px > MAX_PIXEL_SHIFT_X {
            warnings.push(format!(
                "pixel_shift.max_shift_x_px={} clamped to maximum {MAX_PIXEL_SHIFT_X}",
                out.pixel_shift.max_shift_x_px
            ));
            out.pixel_shift.max_shift_x_px = MAX_PIXEL_SHIFT_X;
        }
        if out.pixel_shift.max_shift_y_px > MAX_PIXEL_SHIFT_Y {
            warnings.push(format!(
                "pixel_shift.max_shift_y_px={} clamped to maximum {MAX_PIXEL_SHIFT_Y}",
                out.pixel_shift.max_shift_y_px
            ));
            out.pixel_shift.max_shift_y_px = MAX_PIXEL_SHIFT_Y;
        }
        if out.pixel_shift.step_interval_secs < MIN_PIXEL_SHIFT_INTERVAL_SECS {
            warnings.push(format!(
                "pixel_shift.step_interval_secs={} clamped to minimum {MIN_PIXEL_SHIFT_INTERVAL_SECS}s",
                out.pixel_shift.step_interval_secs
            ));
            out.pixel_shift.step_interval_secs = MIN_PIXEL_SHIFT_INTERVAL_SECS;
        } else if out.pixel_shift.step_interval_secs > MAX_PIXEL_SHIFT_INTERVAL_SECS {
            warnings.push(format!(
                "pixel_shift.step_interval_secs={} clamped to maximum {MAX_PIXEL_SHIFT_INTERVAL_SECS}s",
                out.pixel_shift.step_interval_secs
            ));
            out.pixel_shift.step_interval_secs = MAX_PIXEL_SHIFT_INTERVAL_SECS;
        }

        (out, warnings)
    }

    /// Reads a key using `section.key` syntax (e.g. `"oled.dim_after_secs"`).
    pub fn get_key(&self, dotted_key: &str) -> Result<String, ConfigError> {
        let (sec, key) = split_dotted_key(dotted_key)?;
        match (sec, key) {
            ("oled", "dim_after_secs") => Ok(self.oled.dim_after_secs.to_string()),
            ("oled", "blank_after_secs") => Ok(self.oled.blank_after_secs.to_string()),
            ("oled", "fade_duration_ms") => Ok(self.oled.fade_duration_ms.to_string()),
            ("oled", "dim_brightness") => Ok(format_f32(self.oled.dim_brightness)),
            ("oled", "active_brightness") => Ok(format_f32(self.oled.active_brightness)),
            ("oled", "adaptive_brightness") => Ok(self.oled.adaptive_brightness.to_string()),
            ("oled", "min_adaptive_brightness") => {
                Ok(format_f32(self.oled.min_adaptive_brightness))
            }
            ("oled", "wake_on_keyboard") => Ok(self.oled.wake_on_keyboard.to_string()),
            ("oled", "wake_on_pointer") => Ok(self.oled.wake_on_pointer.to_string()),
            ("oled", "suppress_wake_touch") => Ok(self.oled.suppress_wake_touch.to_string()),
            ("pixel_shift", "enabled") => Ok(self.pixel_shift.enabled.to_string()),
            ("pixel_shift", "max_shift_x_px") => Ok(self.pixel_shift.max_shift_x_px.to_string()),
            ("pixel_shift", "max_shift_y_px") => Ok(self.pixel_shift.max_shift_y_px.to_string()),
            ("pixel_shift", "step_interval_secs") => {
                Ok(self.pixel_shift.step_interval_secs.to_string())
            }
            _ => Err(ConfigError::new(format!(
                "unknown config key '{dotted_key}'"
            ))),
        }
    }

    /// Sets a key using `section.key` syntax and returns the normalized TOML value string.
    pub fn set_key(&mut self, dotted_key: &str, raw_value: &str) -> Result<String, ConfigError> {
        let (sec, key) = split_dotted_key(dotted_key)?;
        self.set_field(sec, key, raw_value.trim())
            .map_err(ConfigError::new)?;
        self.get_key(dotted_key)
    }

    /// Renders a commented TOML representation suitable for `--init-config`.
    #[must_use]
    pub fn to_toml_string(&self) -> String {
        format!(
            "# pleamar-dfr configuration\n\
             # Saved changes hot-reload automatically.\n\
             \n\
             [oled]\n\
             # Idle seconds before dimming (0 = disable dimming, or 5..=3600)\n\
             dim_after_secs = {}\n\
             # Idle seconds before blanking (0 = never auto-blank, or 10..=7200)\n\
             blank_after_secs = {}\n\
             # Smooth dim fade duration in milliseconds (0..=5000)\n\
             fade_duration_ms = {}\n\
             # Normalized OLED brightness when dimmed (0.02..=0.80)\n\
             dim_brightness = {}\n\
             # Active OLED brightness (0.05..=1.0; max ceiling when adaptive_brightness = true)\n\
             active_brightness = {}\n\
             # Scale OLED brightness dynamically with the primary laptop display\n\
             adaptive_brightness = {}\n\
             # Minimum adaptive OLED brightness floor (0.05..=1.0)\n\
             min_adaptive_brightness = {}\n\
             # Keep OLED awake and wake on physical keyboard activity (including Fn)\n\
             wake_on_keyboard = {}\n\
             # Keep OLED awake and wake on mouse or trackpad pointer activity\n\
             wake_on_pointer = {}\n\
             # Swallow the first tap that wakes a blanked OLED\n\
             suppress_wake_touch = {}\n\
             \n\
             [pixel_shift]\n\
             # Enable periodic orbital OLED pixel shifting\n\
             enabled = {}\n\
             # Maximum horizontal pixel shift (0..=8)\n\
             max_shift_x_px = {}\n\
             # Maximum vertical pixel shift (0..=4)\n\
             max_shift_y_px = {}\n\
             # Seconds between 1-pixel shifts (5..=3600)\n\
             step_interval_secs = {}\n",
            self.oled.dim_after_secs,
            self.oled.blank_after_secs,
            self.oled.fade_duration_ms,
            format_f32(self.oled.dim_brightness),
            format_f32(self.oled.active_brightness),
            self.oled.adaptive_brightness,
            format_f32(self.oled.min_adaptive_brightness),
            self.oled.wake_on_keyboard,
            self.oled.wake_on_pointer,
            self.oled.suppress_wake_touch,
            self.pixel_shift.enabled,
            self.pixel_shift.max_shift_x_px,
            self.pixel_shift.max_shift_y_px,
            self.pixel_shift.step_interval_secs,
        )
    }

    fn set_field(&mut self, sec: &str, key: &str, raw: &str) -> Result<(), String> {
        match (sec, key) {
            ("oled", "dim_after_secs") => {
                self.oled.dim_after_secs = parse_u64(key, raw)?;
            }
            ("oled", "blank_after_secs") => {
                self.oled.blank_after_secs = parse_u64(key, raw)?;
            }
            ("oled", "fade_duration_ms") => {
                self.oled.fade_duration_ms = parse_u64(key, raw)?;
            }
            ("oled", "dim_brightness") => {
                self.oled.dim_brightness = parse_finite_nonneg_f32(key, raw)?;
            }
            ("oled", "active_brightness") => {
                self.oled.active_brightness = parse_finite_nonneg_f32(key, raw)?;
            }
            ("oled", "adaptive_brightness") => {
                self.oled.adaptive_brightness = parse_bool(key, raw)?;
            }
            ("oled", "min_adaptive_brightness") => {
                self.oled.min_adaptive_brightness = parse_finite_nonneg_f32(key, raw)?;
            }
            ("oled", "wake_on_keyboard") => {
                self.oled.wake_on_keyboard = parse_bool(key, raw)?;
            }
            ("oled", "wake_on_pointer") => {
                self.oled.wake_on_pointer = parse_bool(key, raw)?;
            }
            ("oled", "suppress_wake_touch") => {
                self.oled.suppress_wake_touch = parse_bool(key, raw)?;
            }
            ("pixel_shift", "enabled") => {
                self.pixel_shift.enabled = parse_bool(key, raw)?;
            }
            ("pixel_shift", "max_shift_x_px") => {
                self.pixel_shift.max_shift_x_px = parse_u16(key, raw)?;
            }
            ("pixel_shift", "max_shift_y_px") => {
                self.pixel_shift.max_shift_y_px = parse_u16(key, raw)?;
            }
            ("pixel_shift", "step_interval_secs") => {
                self.pixel_shift.step_interval_secs = parse_u64(key, raw)?;
            }
            _ => return Err(format!("unknown config key '{sec}.{key}'")),
        }
        Ok(())
    }
}

/// Resolves the user config path (`$XDG_CONFIG_HOME/pleamar-dfr/config.toml` or `~/.config/pleamar-dfr/config.toml`).
#[must_use]
pub fn resolve_user_config_path() -> Option<PathBuf> {
    let config_root = std::env::var_os("XDG_CONFIG_HOME")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .or_else(|| {
            std::env::var_os("HOME")
                .filter(|v| !v.is_empty())
                .map(|h| PathBuf::from(h).join(".config"))
        })?;
    Some(config_root.join("pleamar-dfr").join("config.toml"))
}

/// Outcome of loading layered system + user TOML configuration.
#[derive(Debug, Clone, PartialEq)]
pub struct LoadedConfig {
    pub config: UserConfig,
    pub warnings: Vec<String>,
}

/// Loads `defaults -> system_path -> user_path` and validates/clamps the effective [`UserConfig`].
pub fn load_layered_config(
    system_path: Option<&Path>,
    user_path: Option<&Path>,
) -> Result<LoadedConfig, ConfigError> {
    let mut merged = UserConfig::default();
    for path in [system_path, user_path].into_iter().flatten() {
        if path.is_file() {
            let text = fs::read_to_string(path)
                .map_err(|e| ConfigError::new(format!("failed to read {}: {e}", path.display())))?;
            merged.merge_toml_str(&text).map_err(|err| ConfigError {
                line: err.line,
                message: format!("{}: {}", path.display(), err.message),
            })?;
        }
    }
    let (config, warnings) = merged.sanitized();
    Ok(LoadedConfig { config, warnings })
}

/// Atomically updates or creates `path`, setting `dotted_key = raw_value` while preserving
/// existing comments and formatting when possible. Returns the sanitized value and warnings.
pub fn update_config_file_key(
    path: &Path,
    dotted_key: &str,
    raw_value: &str,
) -> Result<(String, Vec<String>), ConfigError> {
    let existing = if path.exists() {
        fs::read_to_string(path)
            .map_err(|e| ConfigError::new(format!("failed to read {}: {e}", path.display())))?
    } else {
        UserConfig::default().to_toml_string()
    };

    let mut cfg = UserConfig::from_toml_str(&existing)?;
    let normalized_val = cfg.set_key(dotted_key, raw_value)?;
    let (sanitized, warnings) = cfg.sanitized();
    let final_val = sanitized.get_key(dotted_key)?;

    let (target_sec, target_key) = split_dotted_key(dotted_key)?;
    let _ = normalized_val;
    let updated_text = upsert_toml_line(&existing, target_sec, target_key, &final_val);
    // Verify the rewritten text still parses cleanly before replacing the file.
    let _ = UserConfig::from_toml_str(&updated_text)?;
    atomic_write_file(path, &updated_text)?;
    Ok((final_val, warnings))
}

static TMP_SEQ: AtomicU64 = AtomicU64::new(0);

/// Atomically writes `content` to `path` via an exclusively created sibling temporary file + rename.
pub fn atomic_write_file(path: &Path, content: &str) -> Result<(), ConfigError> {
    let parent = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    fs::create_dir_all(parent).map_err(|e| {
        ConfigError::new(format!(
            "failed to create directory {}: {e}",
            parent.display()
        ))
    })?;
    let file_name = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("config.toml");
    let pid = std::process::id();
    let (tmp_path, mut file) = loop {
        let seq = TMP_SEQ.fetch_add(1, Ordering::Relaxed);
        let candidate = parent.join(format!(".{file_name}.tmp.{pid}.{seq}"));
        match OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&candidate)
        {
            Ok(f) => break (candidate, f),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => {
                return Err(ConfigError::new(format!(
                    "failed to create {}: {e}",
                    candidate.display()
                )));
            }
        }
    };
    if let Err(err) = file
        .write_all(content.as_bytes())
        .and_then(|()| file.flush())
    {
        drop(file);
        let _ = fs::remove_file(&tmp_path);
        return Err(ConfigError::new(format!(
            "failed to write {}: {err}",
            tmp_path.display()
        )));
    }
    drop(file);
    if let Err(err) = fs::rename(&tmp_path, path) {
        let _ = fs::remove_file(&tmp_path);
        return Err(ConfigError::new(format!(
            "failed to replace {}: {err}",
            path.display()
        )));
    }
    Ok(())
}

fn upsert_toml_line(src: &str, target_sec: &str, target_key: &str, new_val: &str) -> String {
    let mut lines: Vec<String> = src.lines().map(ToOwned::to_owned).collect();
    let mut current_sec: Option<String> = None;
    let mut sec_insert_idx: Option<usize> = None;

    for (idx, line) in lines.iter_mut().enumerate() {
        let stripped = strip_toml_comment(line).trim().to_owned();
        if stripped.is_empty() {
            continue;
        }
        if stripped.starts_with('[') && stripped.ends_with(']') {
            let name = stripped[1..stripped.len() - 1].trim().to_owned();
            if name == target_sec {
                sec_insert_idx = Some(idx + 1);
            }
            current_sec = Some(name);
            continue;
        }
        if current_sec.as_deref() == Some(target_sec) {
            sec_insert_idx = Some(idx + 1);
            if let Some((raw_k, _)) = stripped.split_once('=')
                && raw_k.trim() == target_key
            {
                let comment = extract_trailing_comment(line);
                *line = match comment {
                    Some(c) => format!("{target_key} = {new_val} {c}"),
                    None => format!("{target_key} = {new_val}"),
                };
                return join_with_trailing_newline(&lines);
            }
        }
    }

    let entry = format!("{target_key} = {new_val}");
    if let Some(insert_at) = sec_insert_idx {
        lines.insert(insert_at, entry);
    } else {
        if !lines.is_empty() && !lines.last().is_some_and(String::is_empty) {
            lines.push(String::new());
        }
        lines.push(format!("[{target_sec}]"));
        lines.push(entry);
    }
    join_with_trailing_newline(&lines)
}

fn join_with_trailing_newline(lines: &[String]) -> String {
    let mut out = lines.join("\n");
    out.push('\n');
    out
}

fn strip_toml_comment(line: &str) -> &str {
    match find_comment_index(line) {
        Some(idx) => &line[..idx],
        None => line,
    }
}

fn extract_trailing_comment(line: &str) -> Option<&str> {
    find_comment_index(line).map(|idx| line[idx..].trim_end())
}

fn find_comment_index(line: &str) -> Option<usize> {
    let mut in_double = false;
    let mut in_single = false;
    let mut escaped = false;
    for (idx, ch) in line.char_indices() {
        if escaped {
            escaped = false;
            continue;
        }
        if in_double {
            match ch {
                '\\' => escaped = true,
                '"' => in_double = false,
                _ => {}
            }
            continue;
        }
        if in_single {
            if ch == '\'' {
                in_single = false;
            }
            continue;
        }
        match ch {
            '"' => in_double = true,
            '\'' => in_single = true,
            '#' => return Some(idx),
            _ => {}
        }
    }
    None
}

fn split_dotted_key(dotted: &str) -> Result<(&str, &str), ConfigError> {
    dotted.split_once('.').ok_or_else(|| {
        ConfigError::new(format!(
            "expected 'section.key' (e.g. 'oled.dim_after_secs'), got '{dotted}'"
        ))
    })
}

fn parse_u64(key: &str, raw: &str) -> Result<u64, String> {
    let clean = raw.replace('_', "");
    clean.parse::<u64>().map_err(|_| {
        format!("invalid integer for '{key}': '{raw}' (expected non-negative integer)")
    })
}

fn parse_u16(key: &str, raw: &str) -> Result<u16, String> {
    let clean = raw.replace('_', "");
    clean
        .parse::<u16>()
        .map_err(|_| format!("invalid integer for '{key}': '{raw}' (expected 0..=65535)"))
}

fn parse_finite_nonneg_f32(key: &str, raw: &str) -> Result<f32, String> {
    let clean = raw.replace('_', "");
    let v = clean
        .parse::<f32>()
        .map_err(|_| format!("invalid number for '{key}': '{raw}'"))?;
    if !v.is_finite() || v < 0.0 {
        return Err(format!(
            "invalid number for '{key}': '{raw}' (must be finite and >= 0)"
        ));
    }
    Ok(v)
}

fn parse_bool(key: &str, raw: &str) -> Result<bool, String> {
    match raw {
        "true" => Ok(true),
        "false" => Ok(false),
        _ => Err(format!(
            "invalid boolean for '{key}': '{raw}' (expected true or false)"
        )),
    }
}

fn clamp_f32_field(
    name: &str,
    val: &mut f32,
    min: f32,
    max: f32,
    fallback: f32,
    warnings: &mut Vec<String>,
) {
    if !val.is_finite() {
        warnings.push(format!("{name} was non-finite; reset to {fallback}"));
        *val = fallback;
    } else if *val < min {
        warnings.push(format!("{name}={} clamped to minimum {min}", *val));
        *val = min;
    } else if *val > max {
        warnings.push(format!("{name}={} clamped to maximum {max}", *val));
        *val = max;
    }
}

fn format_f32(v: f32) -> String {
    let s = format!("{v:.4}");
    let trimmed = s.trim_end_matches('0').trim_end_matches('.');
    if trimmed.contains('.') {
        trimmed.to_owned()
    } else {
        format!("{trimmed}.0")
    }
}
