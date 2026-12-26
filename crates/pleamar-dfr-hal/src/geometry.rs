//! Display geometry, orientation transforms, pixel format conversion,
//! and inverse touch coordinate mapping.

use crate::{HalError, Result};

/// Clockwise rotation applied to convert a logical Touch Bar buffer (`W x H`)
/// into the physical DRM panel orientation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum Orientation {
    /// Landscape (`0°`), no rotation.
    #[default]
    Deg0,
    /// `90°` clockwise (`W x H` -> `H x W`).
    Deg90,
    /// `180°` clockwise (`W x H` -> `W x H`).
    Deg180,
    /// `270°` clockwise (`90°` counter-clockwise, `W x H` -> `H x W`).
    Deg270,
}

impl Orientation {
    /// Parses an integer degree value (`0`, `90`, `180`, `270`).
    #[must_use]
    pub const fn from_degrees(deg: u16) -> Option<Self> {
        match deg % 360 {
            0 => Some(Self::Deg0),
            90 => Some(Self::Deg90),
            180 => Some(Self::Deg180),
            270 => Some(Self::Deg270),
            _ => None,
        }
    }

    /// Returns the rotation in degrees (`0`, `90`, `180`, `270`).
    #[must_use]
    pub const fn degrees(self) -> u16 {
        match self {
            Self::Deg0 => 0,
            Self::Deg90 => 90,
            Self::Deg180 => 180,
            Self::Deg270 => 270,
        }
    }

    /// Returns `true` when width and height swap under this rotation (`90°` or `270°`).
    #[must_use]
    pub const fn swaps_axes(self) -> bool {
        matches!(self, Self::Deg90 | Self::Deg270)
    }

    /// Returns the inverse clockwise rotation.
    #[must_use]
    pub const fn inverse(self) -> Self {
        match self {
            Self::Deg0 => Self::Deg0,
            Self::Deg90 => Self::Deg270,
            Self::Deg180 => Self::Deg180,
            Self::Deg270 => Self::Deg90,
        }
    }
}

/// 32-bit packed pixel byte orders used across `wgpu`, PNG, and Linux DRM dumb buffers.
///
/// All formats use 4 bytes per pixel in memory order (byte 0..3 on little-endian hosts):
/// - `Rgba8888`: `[R, G, B, A]` (standard PNG / CPU canvas)
/// - `Bgra8888`: `[B, G, R, A]` (`wgpu::TextureFormat::Bgra8Unorm`)
/// - `Xrgb8888`: `[B, G, R, 0xFF]` (Linux `DRM_FORMAT_XRGB8888` little-endian)
/// - `Argb8888`: `[B, G, R, A]` (Linux `DRM_FORMAT_ARGB8888` little-endian)
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum PixelFormat {
    #[default]
    Rgba8888,
    Bgra8888,
    Xrgb8888,
    Argb8888,
}

impl PixelFormat {
    /// Bytes per pixel (always `4`).
    #[must_use]
    pub const fn bytes_per_pixel(self) -> usize {
        4
    }
}

/// Hardware family of a MacBook Touch Bar panel.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum TouchbarVariant {
    /// Intel MacBook Pro T1 (2016–2017, iBridge `05ac:8600`, `2170×60`, virtual Esc).
    T1,
    /// Intel MacBook Pro T2 Butterfly (2018–2019, iBridge `05ac:8302`, `2170×60`, virtual Esc).
    #[default]
    T2NoEsc,
    /// Intel MacBook Pro T2 Magic Keyboard (2019 16" & 2020 13", `05ac:8302`, `2008×60`, physical Esc).
    T2Esc,
    /// Apple Silicon MacBook Pro M1/M2 (Asahi `adp` + `apple_z2`, `2008×64`, physical Esc).
    AppleSilicon,
}

impl TouchbarVariant {
    /// Canonical lowercase identifier exposed to `.plm` / Luau (`fact touchbar_variant`) and CLI flags.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::T1 => "t1",
            Self::T2NoEsc => "t2_no_esc",
            Self::T2Esc => "t2_esc",
            Self::AppleSilicon => "apple_silicon",
        }
    }

    /// Parses a variant name (case-insensitive, accepting underscores or hyphens).
    #[must_use]
    pub fn parse(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "t1" => Some(Self::T1),
            "t2_no_esc" | "t2-no-esc" => Some(Self::T2NoEsc),
            "t2_esc" | "t2-esc" => Some(Self::T2Esc),
            "apple_silicon" | "apple-silicon" => Some(Self::AppleSilicon),
            _ => None,
        }
    }

    /// Returns `true` when this MacBook hardware variant includes a physical Escape key.
    #[must_use]
    pub const fn has_physical_esc(self) -> bool {
        matches!(self, Self::T2Esc | Self::AppleSilicon)
    }

    /// Returns the native [`DisplayGeometry`] preset for this Touch Bar variant.
    #[must_use]
    pub const fn default_geometry(self) -> DisplayGeometry {
        match self {
            Self::T1 | Self::T2NoEsc => DisplayGeometry::macbook_intel_2170x60(),
            Self::T2Esc => DisplayGeometry::macbook_intel_2008x60(),
            Self::AppleSilicon => DisplayGeometry::apple_silicon_2008x64(),
        }
    }
}

/// Physical and logical geometry of a Touch Bar display target.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DisplayGeometry {
    /// Logical scene width in pixels (horizontal Touch Bar orientation, e.g. `2170`).
    pub logical_width: u32,
    /// Logical scene height in pixels (horizontal Touch Bar orientation, e.g. `60`).
    pub logical_height: u32,
    /// Rotation required to orient the logical scene onto the physical panel.
    pub native_orientation: Orientation,
    /// Pixel format expected by the physical or simulated display backend.
    pub pixel_format: PixelFormat,
}

impl DisplayGeometry {
    /// Standard Intel MacBook Pro (2016–2019 T1/T2 Butterfly) Touch Bar preset (`2170x60`, portrait panel `90°`).
    #[must_use]
    pub const fn macbook_intel_2170x60() -> Self {
        Self {
            logical_width: 2170,
            logical_height: 60,
            native_orientation: Orientation::Deg90,
            pixel_format: PixelFormat::Xrgb8888,
        }
    }

    /// Intel MacBook Pro (2019 16" & 2020 13" T2 Magic Keyboard with physical Esc) preset (`2008x60`, portrait `90°`).
    #[must_use]
    pub const fn macbook_intel_2008x60() -> Self {
        Self {
            logical_width: 2008,
            logical_height: 60,
            native_orientation: Orientation::Deg90,
            pixel_format: PixelFormat::Xrgb8888,
        }
    }

    /// Apple Silicon (M1/M2 Asahi) Touch Bar preset (`2008x64`, portrait panel `90°`).
    #[must_use]
    pub const fn apple_silicon_2008x64() -> Self {
        Self {
            logical_width: 2008,
            logical_height: 64,
            native_orientation: Orientation::Deg90,
            pixel_format: PixelFormat::Xrgb8888,
        }
    }

    /// Returns `(width, height)` in the physical panel's native coordinate space.
    #[must_use]
    pub const fn physical_dimensions(self) -> (u32, u32) {
        if self.native_orientation.swaps_axes() {
            (self.logical_height, self.logical_width)
        } else {
            (self.logical_width, self.logical_height)
        }
    }

    /// Expected byte length of a tightly packed logical frame.
    #[must_use]
    pub const fn logical_byte_len(self) -> usize {
        self.logical_width as usize * self.logical_height as usize * 4
    }

    /// Expected byte length of a tightly packed physical frame.
    #[must_use]
    pub const fn physical_byte_len(self) -> usize {
        let (pw, ph) = self.physical_dimensions();
        pw as usize * ph as usize * 4
    }
}

/// Converts a single 4-byte pixel between [`PixelFormat`] layouts.
#[inline]
#[must_use]
pub const fn convert_pixel(src: [u8; 4], from: PixelFormat, to: PixelFormat) -> [u8; 4] {
    // Decode into canonical [R, G, B, A].
    let [r, g, b, a] = match from {
        PixelFormat::Rgba8888 => src,
        PixelFormat::Bgra8888 | PixelFormat::Argb8888 => [src[2], src[1], src[0], src[3]],
        PixelFormat::Xrgb8888 => [src[2], src[1], src[0], 0xFF],
    };
    match to {
        PixelFormat::Rgba8888 => [r, g, b, a],
        PixelFormat::Bgra8888 | PixelFormat::Argb8888 => [b, g, r, a],
        PixelFormat::Xrgb8888 => [b, g, r, 0xFF],
    }
}

/// Rotates and repacks a tightly packed `src_width x src_height` framebuffer into `dst`.
///
/// `dst` must have exact byte length `src_width * src_height * 4`.
/// When `rotation` is `Deg90` or `Deg270`, `dst` dimensions become `(src_height, src_width)`.
pub fn transform_frame(
    src: &[u8],
    src_width: u32,
    src_height: u32,
    src_format: PixelFormat,
    dst_format: PixelFormat,
    rotation: Orientation,
    dst: &mut [u8],
) -> Result<()> {
    let expected = (src_width as usize)
        .checked_mul(src_height as usize)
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
    if src_width == 0 || src_height == 0 {
        return Ok(());
    }

    let w = src_width as usize;
    let h = src_height as usize;

    // Fast path when no rotation and identical layout (or simple 4-byte copy).
    if rotation == Orientation::Deg0 && src_format == dst_format {
        dst.copy_from_slice(src);
        return Ok(());
    }

    let dst_w = if rotation.swaps_axes() { h } else { w };

    for sy in 0..h {
        let src_row_off = sy * w * 4;
        for sx in 0..w {
            let si = src_row_off + sx * 4;
            let (dx, dy) = match rotation {
                Orientation::Deg0 => (sx, sy),
                Orientation::Deg90 => (h - 1 - sy, sx),
                Orientation::Deg180 => (w - 1 - sx, h - 1 - sy),
                Orientation::Deg270 => (sy, w - 1 - sx),
            };
            let di = (dy * dst_w + dx) * 4;
            let pixel = convert_pixel(
                [src[si], src[si + 1], src[si + 2], src[si + 3]],
                src_format,
                dst_format,
            );
            dst[di..di + 4].copy_from_slice(&pixel);
        }
    }

    Ok(())
}

/// Allocates and returns `(dst_width, dst_height, dst_bytes)` after rotating and converting `src`.
pub fn transform_frame_to_vec(
    src: &[u8],
    src_width: u32,
    src_height: u32,
    src_format: PixelFormat,
    dst_format: PixelFormat,
    rotation: Orientation,
) -> Result<(u32, u32, Vec<u8>)> {
    let byte_len = (src_width as usize)
        .checked_mul(src_height as usize)
        .and_then(|n| n.checked_mul(4))
        .ok_or_else(|| HalError::InvalidValue("frame dimensions overflow usize".into()))?;
    let mut dst = vec![0u8; byte_len];
    transform_frame(
        src, src_width, src_height, src_format, dst_format, rotation, &mut dst,
    )?;
    let (dw, dh) = if rotation.swaps_axes() {
        (src_height, src_width)
    } else {
        (src_width, src_height)
    };
    Ok((dw, dh, dst))
}

fn clamp_unit(v: f32) -> f32 {
    if v.is_finite() {
        v.clamp(0.0, 1.0)
    } else {
        0.0
    }
}

/// Maps normalized physical touch coordinates `(nx, ny)` in `0.0..=1.0` back into
/// normalized logical coordinates `(lx, ly)` in `0.0..=1.0`, inverting `display_rotation`.
#[must_use]
pub fn map_physical_to_logical_norm(
    norm_px: f32,
    norm_py: f32,
    display_rotation: Orientation,
) -> (f32, f32) {
    let x = clamp_unit(norm_px);
    let y = clamp_unit(norm_py);
    match display_rotation {
        Orientation::Deg0 => (x, y),
        Orientation::Deg90 => (y, 1.0 - x),
        Orientation::Deg180 => (1.0 - x, 1.0 - y),
        Orientation::Deg270 => (1.0 - y, x),
    }
}

/// Forward-maps normalized logical coordinates `(lx, ly)` in `0.0..=1.0` to
/// normalized physical panel coordinates `(px, py)` under `display_rotation`.
#[must_use]
pub fn map_logical_to_physical_norm(
    norm_lx: f32,
    norm_ly: f32,
    display_rotation: Orientation,
) -> (f32, f32) {
    let x = clamp_unit(norm_lx);
    let y = clamp_unit(norm_ly);
    match display_rotation {
        Orientation::Deg0 => (x, y),
        Orientation::Deg90 => (1.0 - y, x),
        Orientation::Deg180 => (1.0 - x, 1.0 - y),
        Orientation::Deg270 => (y, 1.0 - x),
    }
}

/// Maps physical panel pixel coordinates `(px, py)` into logical Touch Bar pixel
/// coordinates `(lx, ly)` given the display [`DisplayGeometry`].
#[must_use]
pub fn map_physical_to_logical(px: f32, py: f32, geometry: DisplayGeometry) -> (f32, f32) {
    let (pw, ph) = geometry.physical_dimensions();
    if pw == 0 || ph == 0 {
        return (0.0, 0.0);
    }
    let norm_px = px / pw as f32;
    let norm_py = py / ph as f32;
    let (norm_lx, norm_ly) =
        map_physical_to_logical_norm(norm_px, norm_py, geometry.native_orientation);
    (
        norm_lx * geometry.logical_width as f32,
        norm_ly * geometry.logical_height as f32,
    )
}
