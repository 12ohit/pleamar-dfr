//! Desktop preview simulator implementing all four HAL traits for
//! hardware-free development, PNG snapshot verification, and scripted input.

use crate::geometry::{
    DisplayGeometry, Orientation, PixelFormat, map_physical_to_logical_norm, transform_frame,
};
use crate::png::write_rgba_png;
use crate::traits::{
    BacklightBackend, DisplayBackend, FrameSlice, KeyAction, KeyCode, KeyEmitter, TouchEvent,
    TouchInputBackend, TouchPhase,
};
use crate::{HalError, Result};
use std::collections::VecDeque;
use std::path::{Path, PathBuf};

/// Configuration for [`SimulatorBackend`].
#[derive(Debug, Clone)]
pub struct SimulatorConfig {
    /// Logical and physical geometry simulated by this backend.
    pub geometry: DisplayGeometry,
    /// Optional PNG path written on [`DisplayBackend::flush`] (or every frame if `auto_snapshot`).
    pub snapshot_path: Option<PathBuf>,
    /// When `true` and `snapshot_path` is set, writes a PNG after every `present_frame`.
    pub auto_snapshot: bool,
    /// Initial normalized backlight brightness (`0.0..=1.0`).
    pub initial_brightness: f32,
    /// Logs touch, backlight, and key events to stdout when `true`.
    pub verbose: bool,
}

impl Default for SimulatorConfig {
    fn default() -> Self {
        Self {
            geometry: DisplayGeometry {
                logical_width: 2170,
                logical_height: 60,
                native_orientation: Orientation::Deg0,
                pixel_format: PixelFormat::Rgba8888,
            },
            snapshot_path: None,
            auto_snapshot: false,
            initial_brightness: 1.0,
            verbose: false,
        }
    }
}

/// Recorded key event emitted through [`SimulatorBackend`] via [`KeyEmitter`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LoggedKeyEvent {
    pub key: KeyCode,
    pub action: KeyAction,
}

/// In-memory + PNG snapshot simulator implementing [`DisplayBackend`],
/// [`TouchInputBackend`], [`BacklightBackend`], and [`KeyEmitter`].
#[derive(Debug)]
pub struct SimulatorBackend {
    config: SimulatorConfig,
    logical_rgba: Vec<u8>,
    frame_count: u64,
    last_dirty_rect: Option<[u32; 4]>,
    touch_queue: VecDeque<TouchEvent>,
    brightness: f32,
    blanked: bool,
    backlight_log: Vec<(f32, bool)>,
    key_log: Vec<LoggedKeyEvent>,
}

impl SimulatorBackend {
    /// Creates a new [`SimulatorBackend`] from `config`.
    pub fn new(config: SimulatorConfig) -> Result<Self> {
        if !config.initial_brightness.is_finite()
            || !(0.0..=1.0).contains(&config.initial_brightness)
        {
            return Err(HalError::InvalidValue(format!(
                "initial_brightness {} must be within 0.0..=1.0",
                config.initial_brightness
            )));
        }
        let logical_rgba = vec![0u8; config.geometry.logical_byte_len()];
        Ok(Self {
            brightness: config.initial_brightness,
            blanked: false,
            backlight_log: Vec::new(),
            key_log: Vec::new(),
            touch_queue: VecDeque::new(),
            logical_rgba,
            frame_count: 0,
            last_dirty_rect: None,
            config,
        })
    }

    /// Returns the total number of frames presented so far.
    #[must_use]
    pub fn frame_count(&self) -> u64 {
        self.frame_count
    }

    /// Returns the last dirty rectangle reported to [`DisplayBackend::present_frame`].
    #[must_use]
    pub fn last_dirty_rect(&self) -> Option<[u32; 4]> {
        self.last_dirty_rect
    }

    /// Returns the latest frame un-rotated back to logical `Rgba8888` space.
    #[must_use]
    pub fn logical_rgba(&self) -> &[u8] {
        &self.logical_rgba
    }

    /// Writes the latest logical `Rgba8888` frame to `path` as a PNG image.
    pub fn save_png(&self, path: &Path) -> Result<()> {
        write_rgba_png(
            path,
            &self.logical_rgba,
            self.config.geometry.logical_width,
            self.config.geometry.logical_height,
        )
    }

    /// Queues a simulated touch event in logical pixel coordinates `(x, y)`.
    pub fn push_logical_touch(
        &mut self,
        slot: u32,
        phase: TouchPhase,
        x: f32,
        y: f32,
        timestamp_ms: u64,
    ) {
        let w = self.config.geometry.logical_width.max(1) as f32;
        let h = self.config.geometry.logical_height.max(1) as f32;
        let clamped_x = if x.is_finite() { x.clamp(0.0, w) } else { 0.0 };
        let clamped_y = if y.is_finite() { y.clamp(0.0, h) } else { 0.0 };
        let event = TouchEvent {
            slot,
            phase,
            x: clamped_x,
            y: clamped_y,
            norm_x: (clamped_x / w).clamp(0.0, 1.0),
            norm_y: (clamped_y / h).clamp(0.0, 1.0),
            timestamp_ms,
        };
        if self.config.verbose {
            println!(
                "sim-touch · slot={} {:?} logical=({:.1}, {:.1}) t={}ms",
                event.slot, event.phase, event.x, event.y, event.timestamp_ms
            );
        }
        self.touch_queue.push_back(event);
    }

    /// Queues a simulated touch from normalized physical sensor coordinates `(norm_px, norm_py)`,
    /// automatically un-rotating according to `geometry.native_orientation`.
    pub fn push_physical_touch_norm(
        &mut self,
        slot: u32,
        phase: TouchPhase,
        norm_px: f32,
        norm_py: f32,
        timestamp_ms: u64,
    ) {
        let (nlx, nly) =
            map_physical_to_logical_norm(norm_px, norm_py, self.config.geometry.native_orientation);
        let event =
            TouchEvent::from_normalized(slot, phase, nlx, nly, self.config.geometry, timestamp_ms);
        if self.config.verbose {
            println!(
                "sim-touch · slot={} {:?} phys=({:.3}, {:.3}) -> logical=({:.1}, {:.1}) t={}ms",
                event.slot, event.phase, norm_px, norm_py, event.x, event.y, event.timestamp_ms
            );
        }
        self.touch_queue.push_back(event);
    }

    /// Returns all key events recorded since creation (or last [`Self::clear_key_log`]).
    #[must_use]
    pub fn key_log(&self) -> &[LoggedKeyEvent] {
        &self.key_log
    }

    /// Clears the recorded key event log.
    pub fn clear_key_log(&mut self) {
        self.key_log.clear();
    }

    /// Returns the recorded `(brightness, blanked)` history.
    #[must_use]
    pub fn backlight_log(&self) -> &[(f32, bool)] {
        &self.backlight_log
    }
}

impl DisplayBackend for SimulatorBackend {
    fn geometry(&self) -> DisplayGeometry {
        self.config.geometry
    }

    fn present_frame(&mut self, frame: FrameSlice<'_>) -> Result<()> {
        let expected_dims = self.config.geometry.physical_dimensions();
        if (frame.width, frame.height) != expected_dims {
            return Err(HalError::DimensionMismatch {
                expected: expected_dims,
                actual: (frame.width, frame.height),
            });
        }
        if frame.format != self.config.geometry.pixel_format {
            return Err(HalError::InvalidValue(format!(
                "expected pixel format {:?}, got {:?}",
                self.config.geometry.pixel_format, frame.format
            )));
        }

        transform_frame(
            frame.data,
            frame.width,
            frame.height,
            frame.format,
            PixelFormat::Rgba8888,
            self.config.geometry.native_orientation.inverse(),
            &mut self.logical_rgba,
        )?;
        self.frame_count += 1;
        self.last_dirty_rect = frame.dirty_rect;

        if self.config.auto_snapshot
            && let Some(path) = &self.config.snapshot_path
        {
            self.save_png(path)?;
        }
        Ok(())
    }

    fn flush(&mut self) -> Result<()> {
        if let Some(path) = &self.config.snapshot_path {
            self.save_png(path)?;
        }
        Ok(())
    }
}

impl TouchInputBackend for SimulatorBackend {
    fn poll_events(&mut self, out: &mut Vec<TouchEvent>) -> Result<usize> {
        let count = self.touch_queue.len();
        out.extend(self.touch_queue.drain(..));
        Ok(count)
    }
}

impl BacklightBackend for SimulatorBackend {
    fn brightness(&self) -> Result<f32> {
        Ok(self.brightness)
    }

    fn set_brightness(&mut self, level: f32) -> Result<()> {
        if !level.is_finite() || !(0.0..=1.0).contains(&level) {
            return Err(HalError::InvalidValue(format!(
                "brightness {level} must be within 0.0..=1.0"
            )));
        }
        self.brightness = level;
        self.backlight_log.push((self.brightness, self.blanked));
        if self.config.verbose {
            println!(
                "sim-bl    · brightness={:.2} blanked={}",
                self.brightness, self.blanked
            );
        }
        Ok(())
    }

    fn is_blanked(&self) -> Result<bool> {
        Ok(self.blanked)
    }

    fn set_blanked(&mut self, blanked: bool) -> Result<()> {
        self.blanked = blanked;
        self.backlight_log.push((self.brightness, self.blanked));
        if self.config.verbose {
            println!(
                "sim-bl    · brightness={:.2} blanked={}",
                self.brightness, self.blanked
            );
        }
        Ok(())
    }
}

impl KeyEmitter for SimulatorBackend {
    fn emit_key(&mut self, key: KeyCode, action: KeyAction) -> Result<()> {
        let event = LoggedKeyEvent { key, action };
        self.key_log.push(event);
        if self.config.verbose {
            println!("sim-key   · {key:?} ({action:?})");
        }
        Ok(())
    }
}

/// OLED Touch Bar test strip layout descriptor.
#[derive(Debug, Clone, Copy)]
pub struct TestStripButton {
    pub x0: f32,
    pub x1: f32,
    pub key: KeyCode,
    pub accent: bool,
}

/// Default interactive zones on the test strip (scaled to `width`).
#[must_use]
pub fn default_test_strip_buttons(width: u32) -> [TestStripButton; 8] {
    let w = width as f32;
    let specs = [
        (0.010, 0.065, KeyCode::Esc, true),
        (0.095, 0.175, KeyCode::Function(1), false),
        (0.185, 0.265, KeyCode::Function(2), false),
        (0.320, 0.400, KeyCode::BrightnessDown, false),
        (0.410, 0.490, KeyCode::BrightnessUp, false),
        (0.560, 0.650, KeyCode::PlayPause, true),
        (0.730, 0.820, KeyCode::VolumeDown, false),
        (0.830, 0.920, KeyCode::VolumeUp, false),
    ];
    specs.map(|(a, b, key, accent)| TestStripButton {
        x0: a * w,
        x1: b * w,
        key,
        accent,
    })
}

/// Renders a monochrome OLED Touch Bar test strip (`Rgba8888`) for simulator verification.
///
/// Uses dark OLED keycap tokens (`#000000` background, `#222224` keycap surface,
/// `#3A3A3E` hairline border, `#4C4C52` active highlight).
#[must_use]
pub fn render_default_test_strip(width: u32, height: u32, active_button: Option<usize>) -> Vec<u8> {
    let mut buf = vec![0u8; width as usize * height as usize * 4];
    let bg = [0u8, 0, 0, 255];
    let surface = [34u8, 34, 36, 255];
    let surface_active = [76u8, 76, 82, 255];
    let border = [58u8, 58, 62, 255];
    let pill_accent = [46u8, 46, 50, 255];
    let glyph = [245u8, 245, 247, 255];

    let (pixels, _) = buf.as_chunks_mut::<4>();
    for pixel in pixels {
        *pixel = bg;
    }

    let buttons = default_test_strip_buttons(width);
    let pad_y = (height as f32 * 0.14).max(4.0);
    let y0 = pad_y;
    let y1 = (height as f32 - pad_y).max(y0 + 4.0);
    let radius = ((y1 - y0) * 0.45).min(14.0);

    for (idx, btn) in buttons.iter().enumerate() {
        let is_active = active_button == Some(idx);
        let fill = if is_active {
            surface_active
        } else if btn.accent {
            pill_accent
        } else {
            surface
        };
        draw_rounded_pill(
            &mut buf,
            width,
            height,
            [btn.x0, y0, btn.x1 - btn.x0, y1 - y0],
            radius,
            fill,
            border,
        );

        // Minimal centered bar glyph representing key affordance inside each pill.
        let cx = (btn.x0 + btn.x1) * 0.5;
        let cy = (y0 + y1) * 0.5;
        let gw = ((btn.x1 - btn.x0) * 0.28).max(8.0);
        let gh = ((y1 - y0) * 0.14).max(3.0);
        draw_rounded_pill(
            &mut buf,
            width,
            height,
            [cx - gw * 0.5, cy - gh * 0.5, gw, gh],
            gh * 0.5,
            glyph,
            glyph,
        );
    }

    buf
}

fn draw_rounded_pill(
    buf: &mut [u8],
    width: u32,
    height: u32,
    rect: [f32; 4],
    radius: f32,
    fill: [u8; 4],
    border: [u8; 4],
) {
    let [rx, ry, rw, rh] = rect;
    let x_min = (rx.floor() as i32 - 1).max(0);
    let y_min = (ry.floor() as i32 - 1).max(0);
    let x_max = ((rx + rw).ceil() as i32 + 1).min(width as i32);
    let y_max = ((ry + rh).ceil() as i32 + 1).min(height as i32);

    let cx = rx + rw * 0.5;
    let cy = ry + rh * 0.5;
    let half_w = (rw * 0.5 - radius).max(0.0);
    let half_h = (rh * 0.5 - radius).max(0.0);

    for py in y_min..y_max {
        for px in x_min..x_max {
            let dx = (px as f32 + 0.5 - cx).abs() - half_w;
            let dy = (py as f32 + 0.5 - cy).abs() - half_h;
            let dist = dx.max(0.0).hypot(dy.max(0.0)) + dx.max(dy).min(0.0) - radius;
            if dist <= 0.5 {
                let color = if dist > -1.0 { border } else { fill };
                let alpha = (0.5 - dist).clamp(0.0, 1.0);
                let idx = (py as usize * width as usize + px as usize) * 4;
                for c in 0..3 {
                    let dst = buf[idx + c] as f32;
                    buf[idx + c] = (color[c] as f32 * alpha + dst * (1.0 - alpha)).round() as u8;
                }
                buf[idx + 3] = 255;
            }
        }
    }
}
