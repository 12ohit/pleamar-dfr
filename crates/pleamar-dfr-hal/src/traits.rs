//! Core hardware abstraction traits for Touch Bar display scanout,
//! multitouch input, backlight power management, and virtual key emission.

use crate::Result;
use crate::geometry::{DisplayGeometry, PixelFormat};

/// Borrowed pixel frame passed to [`DisplayBackend::present_frame`].
#[derive(Debug, Clone, Copy)]
pub struct FrameSlice<'a> {
    /// Frame width in pixels (matching the target backend's expected width).
    pub width: u32,
    /// Frame height in pixels (matching the target backend's expected height).
    pub height: u32,
    /// Pixel byte layout of `data`.
    pub format: PixelFormat,
    /// Tightly packed row-major pixel bytes (`width * height * 4`).
    pub data: &'a [u8],
    /// Optional dirty rectangle `[x, y, width, height]` in frame pixels.
    pub dirty_rect: Option<[u32; 4]>,
}

/// Touch Bar display output surface (DRM dumb buffer, IPC client, or simulator).
pub trait DisplayBackend: Send {
    /// Reports logical dimensions, native panel orientation, and expected pixel format.
    fn geometry(&self) -> DisplayGeometry;

    /// Optional kernel DRM driver name (e.g. `"appletbdrm"`, `"adp"`).
    fn driver_name(&self) -> Option<&str> {
        None
    }

    /// Presents a pixel buffer to the display backend.
    fn present_frame(&mut self, frame: FrameSlice<'_>) -> Result<()>;

    /// Flushes any pending presentation work (e.g. simulator snapshot writes).
    fn flush(&mut self) -> Result<()> {
        Ok(())
    }

    /// Returns `true` when the display backend currently holds an active device handle.
    fn is_active(&self) -> bool {
        true
    }

    /// Releases display device handles / DRM master cleanly before system sleep.
    fn release_device(&mut self) -> Result<()> {
        Ok(())
    }

    /// Re-acquires display device handles after sleep, disconnect, or dormant startup.
    fn reacquire(&mut self) -> Result<()> {
        Ok(())
    }
}

/// Lifecycle phase of a multitouch contact slot.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum TouchPhase {
    Down,
    Move,
    Up,
    Cancel,
}

/// Normalized and logical-coordinate touch event for a single multitouch slot.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TouchEvent {
    /// Kernel multitouch slot identifier (`0..N`).
    pub slot: u32,
    /// Contact phase.
    pub phase: TouchPhase,
    /// Logical X coordinate in Touch Bar pixel space (`0.0..=logical_width`).
    pub x: f32,
    /// Logical Y coordinate in Touch Bar pixel space (`0.0..=logical_height`).
    pub y: f32,
    /// Normalized logical X coordinate (`0.0..=1.0`).
    pub norm_x: f32,
    /// Normalized logical Y coordinate (`0.0..=1.0`).
    pub norm_y: f32,
    /// Monotonic event timestamp in milliseconds.
    pub timestamp_ms: u64,
}

impl TouchEvent {
    /// Constructs a [`TouchEvent`] from normalized logical coordinates (`0.0..=1.0`)
    /// and a [`DisplayGeometry`].
    #[must_use]
    pub fn from_normalized(
        slot: u32,
        phase: TouchPhase,
        norm_x: f32,
        norm_y: f32,
        geometry: DisplayGeometry,
        timestamp_ms: u64,
    ) -> Self {
        let nx = if norm_x.is_finite() {
            norm_x.clamp(0.0, 1.0)
        } else {
            0.0
        };
        let ny = if norm_y.is_finite() {
            norm_y.clamp(0.0, 1.0)
        } else {
            0.0
        };
        Self {
            slot,
            phase,
            x: nx * geometry.logical_width as f32,
            y: ny * geometry.logical_height as f32,
            norm_x: nx,
            norm_y: ny,
            timestamp_ms,
        }
    }
}

/// Source of Touch Bar multitouch events (`evdev`/`libinput`, IPC, or simulator).
pub trait TouchInputBackend: Send {
    /// Appends all currently available touch events into `out` and returns how many were pushed.
    fn poll_events(&mut self, out: &mut Vec<TouchEvent>) -> Result<usize>;

    /// Optional raw Unix file descriptor that becomes readable when touch events arrive.
    #[cfg(unix)]
    fn event_fd(&self) -> Option<std::os::unix::io::RawFd> {
        None
    }

    /// Returns `true` when the touch input backend currently holds an active device handle.
    fn is_active(&self) -> bool {
        true
    }

    /// Releases exclusive input grabs and closes device handles cleanly before sleep.
    fn release_device(&mut self) -> Result<()> {
        Ok(())
    }

    /// Re-opens the touch input device after sleep, disconnect, or dormant startup.
    fn reopen(&mut self) -> Result<()> {
        Ok(())
    }

    /// Updates the display geometry used to un-rotate physical touch coordinates.
    fn set_display_geometry(&mut self, _geometry: DisplayGeometry) {}

    /// Optional USB/HID `(vendor_id, product_id)` of the attached touch digitizer.
    fn product_id(&self) -> Option<(u16, u16)> {
        None
    }
}

/// Touch Bar OLED backlight brightness and blanking control (`/sys/class/backlight` or simulator),
/// distinct from the primary laptop display backlight.
pub trait BacklightBackend: Send {
    /// Returns the current normalized brightness in `0.0..=1.0`.
    fn brightness(&self) -> Result<f32>;

    /// Sets normalized brightness (`0.0..=1.0`).
    fn set_brightness(&mut self, level: f32) -> Result<()>;

    /// Returns whether the panel is currently blanked (OLED off).
    fn is_blanked(&self) -> Result<bool>;

    /// Blanks (`true`) or unblanks (`false`) the Touch Bar display.
    fn set_blanked(&mut self, blanked: bool) -> Result<()>;

    /// Returns the number of discrete hardware brightness steps when backed by coarse sysfs steps.
    fn steps(&self) -> Option<u32> {
        None
    }

    /// Returns `true` when the backlight backend currently has an active control node.
    fn is_active(&self) -> bool {
        true
    }

    /// Releases cached sysfs backlight handles cleanly before sleep or USB bus cycling.
    fn release_device(&mut self) -> Result<()> {
        Ok(())
    }

    /// Re-discovers and re-opens the backlight node after sleep or late driver probe.
    fn reopen(&mut self) -> Result<()> {
        Ok(())
    }
}

/// Logical key identifiers emitted by Touch Bar buttons and gestures.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum KeyCode {
    Esc,
    /// Function key `1..=24` (`F1`–`F24`).
    Function(u8),
    BrightnessDown,
    BrightnessUp,
    KbdIllumDown,
    KbdIllumUp,
    PreviousTrack,
    PlayPause,
    NextTrack,
    Mute,
    VolumeDown,
    VolumeUp,
    LeftCtrl,
    LeftShift,
    LeftAlt,
    LeftMeta,
    /// Arbitrary Linux `KEY_*` / `evdev` keycode for custom bindings.
    RawEvdev(u16),
}

/// Transition kind for key emission.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum KeyAction {
    Press,
    Release,
    /// Convenience press immediately followed by release.
    Tap,
}

/// Virtual keyboard sink (`/dev/uinput` or simulator event log).
pub trait KeyEmitter: Send {
    /// Emits a key press, release, or tap.
    fn emit_key(&mut self, key: KeyCode, action: KeyAction) -> Result<()>;

    /// Emits a key combination by pressing `modifiers`, tapping `key`, and releasing
    /// `modifiers` in reverse order.
    fn emit_shortcut(&mut self, modifiers: &[KeyCode], key: KeyCode) -> Result<()> {
        for &m in modifiers {
            self.emit_key(m, KeyAction::Press)?;
        }
        self.emit_key(key, KeyAction::Tap)?;
        for &m in modifiers.iter().rev() {
            self.emit_key(m, KeyAction::Release)?;
        }
        Ok(())
    }
}
