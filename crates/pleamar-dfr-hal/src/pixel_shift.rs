//! Periodic OLED pixel shifting for Touch Bar burn-in mitigation.

use crate::config::{SafeArea, compute_safe_area, compute_safe_insets};
use crate::{HalError, Result};
use std::time::{Duration, Instant};

/// Configuration for [`PixelShiftManager`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PixelShiftConfig {
    /// Whether periodic pixel shifting is active.
    pub enabled: bool,
    /// Maximum horizontal shift magnitude in pixels (`±max_shift_x`).
    pub max_shift_x: u16,
    /// Maximum vertical shift magnitude in pixels (`±max_shift_y`).
    pub max_shift_y: u16,
    /// Duration between adjacent 1-pixel shifts.
    pub step_interval: Duration,
}

impl PixelShiftConfig {
    /// Returns `(inset_x, inset_y)` in logical pixels that remain unclipped across
    /// the full orbital pixel-shift sweep (`(0, 0)` when disabled).
    #[must_use]
    pub const fn safe_insets(&self) -> (u16, u16) {
        compute_safe_insets(self.enabled, self.max_shift_x, self.max_shift_y)
    }

    /// Computes the unclipped logical [`SafeArea`] for a panel of `logical_width` × `logical_height`.
    #[must_use]
    pub const fn safe_area(&self, logical_width: u32, logical_height: u32) -> SafeArea {
        compute_safe_area(
            self.enabled,
            self.max_shift_x,
            self.max_shift_y,
            logical_width,
            logical_height,
        )
    }
}

impl Default for PixelShiftConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            max_shift_x: 2,
            max_shift_y: 1,
            step_interval: Duration::from_secs(60),
        }
    }
}

/// Generates and advances a smooth 1-pixel-per-step orbital shift schedule
/// across `[-max_shift_x..=max_shift_x] x [-max_shift_y..=max_shift_y]`.
#[derive(Debug, Clone)]
pub struct PixelShiftManager {
    config: PixelShiftConfig,
    schedule: Vec<(i32, i32)>,
    index: usize,
    last_step: Instant,
}

impl PixelShiftManager {
    /// Creates a new [`PixelShiftManager`] starting at offset `(0, 0)` at `now`.
    #[must_use]
    pub fn new(config: PixelShiftConfig, now: Instant) -> Self {
        let schedule =
            build_shift_schedule(i32::from(config.max_shift_x), i32::from(config.max_shift_y));
        Self {
            config,
            schedule,
            index: 0,
            last_step: now,
        }
    }

    /// Returns the current `(dx, dy)` pixel shift offset (always `(0, 0)` when disabled).
    #[must_use]
    pub fn current_offset(&self) -> (i32, i32) {
        if !self.config.enabled || self.schedule.is_empty() {
            return (0, 0);
        }
        self.schedule[self.index]
    }

    /// Returns the full repeating schedule of `(dx, dy)` offsets.
    #[must_use]
    pub fn schedule(&self) -> &[(i32, i32)] {
        &self.schedule
    }

    /// Advances the pixel shift schedule if `step_interval` has elapsed since the last step.
    ///
    /// Returns `Some((dx, dy))` when the offset changed.
    pub fn tick(&mut self, now: Instant) -> Option<(i32, i32)> {
        if !self.config.enabled || self.schedule.len() <= 1 || self.config.step_interval.is_zero() {
            return None;
        }
        let elapsed = now.saturating_duration_since(self.last_step);
        if elapsed < self.config.step_interval {
            return None;
        }
        let steps = (elapsed.as_nanos() / self.config.step_interval.as_nanos()) as usize;
        self.last_step += self
            .config
            .step_interval
            .saturating_mul(steps.min(u32::MAX as usize) as u32);
        let prev = self.current_offset();
        self.index = (self.index + steps) % self.schedule.len();
        let next = self.current_offset();
        (next != prev).then_some(next)
    }

    /// Returns how long until the next scheduled 1-pixel shift, or `None` when disabled.
    #[must_use]
    pub fn next_step_in(&self, now: Instant) -> Option<Duration> {
        if !self.config.enabled || self.schedule.len() <= 1 || self.config.step_interval.is_zero() {
            return None;
        }
        let elapsed = now.saturating_duration_since(self.last_step);
        Some(self.config.step_interval.saturating_sub(elapsed))
    }

    /// Applies the inverse shift `(-dx, -dy)` to logical touch coordinates `(x, y)`
    /// so touch hit-testing aligns with the shifted image.
    #[must_use]
    pub fn compensate_touch(&self, x: f32, y: f32, width: u32, height: u32) -> (f32, f32) {
        let (dx, dy) = self.current_offset();
        let safe_x = if x.is_finite() { x } else { 0.0 };
        let safe_y = if y.is_finite() { y } else { 0.0 };
        (
            (safe_x - dx as f32).clamp(0.0, width as f32),
            (safe_y - dy as f32).clamp(0.0, height as f32),
        )
    }
}

fn build_shift_schedule(max_x: i32, max_y: i32) -> Vec<(i32, i32)> {
    if max_x == 0 && max_y == 0 {
        return vec![(0, 0)];
    }

    let mut path = Vec::new();
    let (mut x, mut y) = (0i32, 0i32);
    path.push((x, y));

    let mut push_step = |nx: i32, ny: i32| {
        if path.last().copied() != Some((nx, ny)) {
            path.push((nx, ny));
        }
    };

    // Walk across rows in a boustrophedon sweep starting from (0,0), then return smoothly.
    while x < max_x {
        x += 1;
        push_step(x, y);
    }

    if max_y > 0 {
        let mut going_left = true;
        // Sweep down to +max_y.
        while y < max_y {
            y += 1;
            push_step(x, y);
            let target_x = if going_left { -max_x } else { max_x };
            let step = if target_x < x { -1 } else { 1 };
            while x != target_x {
                x += step;
                push_step(x, y);
            }
            going_left = !going_left;
        }
        // Step back up through y = 0 to -max_y, covering negative X on y=0 as well.
        while y > -max_y {
            y -= 1;
            push_step(x, y);
            let target_x = if going_left { -max_x } else { max_x };
            let step = if target_x < x { -1 } else { 1 };
            while x != target_x {
                x += step;
                push_step(x, y);
            }
            going_left = !going_left;
        }
        // Return smoothly to (0, 0).
        while y < 0 {
            y += 1;
            if (x, y) != (0, 0) {
                push_step(x, y);
            }
        }
    } else {
        while x > -max_x {
            x -= 1;
            push_step(x, y);
        }
    }

    while x != 0 {
        x += if x < 0 { 1 } else { -1 };
        if (x, y) != (0, 0) {
            push_step(x, y);
        }
    }

    path
}

/// Shifts a tightly packed 4-bpp framebuffer `src` by `(dx, dy)` into `dst`,
/// filling exposed edge pixels with opaque OLED black `[0, 0, 0, 0xFF]`.
pub fn apply_pixel_shift(
    src: &[u8],
    width: u32,
    height: u32,
    dx: i32,
    dy: i32,
    dst: &mut [u8],
) -> Result<()> {
    let expected = (width as usize)
        .checked_mul(height as usize)
        .and_then(|n| n.checked_mul(4))
        .ok_or_else(|| HalError::InvalidValue("frame dimensions overflow usize".into()))?;
    if src.len() != expected {
        return Err(HalError::InvalidBufferSize {
            expected,
            actual: src.len(),
        });
    }
    if dst.len() != expected {
        return Err(HalError::InvalidBufferSize {
            expected,
            actual: dst.len(),
        });
    }
    if width == 0 || height == 0 {
        return Ok(());
    }
    if dx == 0 && dy == 0 {
        dst.copy_from_slice(src);
        return Ok(());
    }

    // Fill destination with opaque black [0, 0, 0, 0xFF].
    let (pixels, _) = dst.as_chunks_mut::<4>();
    for px in pixels {
        *px = [0, 0, 0, 0xFF];
    }

    let w = width as i32;
    let h = height as i32;
    if dx.abs() >= w || dy.abs() >= h {
        return Ok(());
    }

    let src_x0 = (-dx).max(0) as usize;
    let dst_x0 = dx.max(0) as usize;
    let copy_w = (w - dx.abs()) as usize;
    let copy_bytes = copy_w * 4;
    let row_bytes = width as usize * 4;

    let src_y0 = (-dy).max(0) as usize;
    let dst_y0 = dy.max(0) as usize;
    let copy_h = (h - dy.abs()) as usize;

    for row in 0..copy_h {
        let s_off = (src_y0 + row) * row_bytes + src_x0 * 4;
        let d_off = (dst_y0 + row) * row_bytes + dst_x0 * 4;
        dst[d_off..d_off + copy_bytes].copy_from_slice(&src[s_off..s_off + copy_bytes]);
    }

    Ok(())
}
