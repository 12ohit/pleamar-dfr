//! Built-in TTY/greeter fallback Touch Bar strip rendered by `pleamar-dfrd`
//! when no user-session `pleamar-dfr` client is connected.
//!
//! Visuals, geometry, and key mappings match `themes/default/touchbar.plm`
//! (`esc` + `F1–F12` when no physical Escape key exists, or `F1–F12` only when one does).

use pleamar_dfr_hal::{BacklightBackend, KeyAction, KeyCode, KeyEmitter, TouchEvent, TouchPhase};

const REF_WIDTH_WITH_ESC: f32 = 2170.0;
const REF_WIDTH_NO_ESC: f32 = 2008.0;
const REF_HEIGHT: f32 = 60.0;
const ESC_CX: f32 = 89.0;
const FIRST_KEY_CX_WITH_ESC: f32 = 255.0;
const FIRST_KEY_CX_NO_ESC: f32 = 91.0;
const KEY_PITCH: f32 = 166.0;
const KEY_CY: f32 = 30.0;
const KEY_W: f32 = 154.0;
const KEY_H: f32 = 44.0;
const KEY_RADIUS: f32 = 10.0;
const ZONE_HALF_W: f32 = 81.0;

const BG_COLOR: [u8; 4] = [0, 0, 0, 255];
const KEY_FILL: [u8; 4] = [34, 34, 36, 255];
const KEY_PRESSED: [u8; 4] = [76, 76, 82, 255];
const KEY_BORDER: [u8; 4] = [58, 58, 62, 255];
const INK_COLOR: [u8; 4] = [245, 245, 247, 255];

#[derive(Debug, Clone, Copy)]
struct FallbackButton {
    cx: f32,
    x0: f32,
    x1: f32,
    label: &'static str,
    key: KeyCode,
}

/// Interactive fallback strip matching `themes/default/touchbar.plm` (`esc` + `F1–F12`,
/// or `F1–F12` only when a physical Escape key is present).
#[derive(Debug)]
pub struct FallbackStrip {
    width: u32,
    height: u32,
    show_esc: bool,
    inset_x: u16,
    inset_y: u16,
    active_slot: Option<u32>,
    pressed_idx: Option<usize>,
}

impl FallbackStrip {
    /// Creates a new [`FallbackStrip`] sized to logical Touch Bar dimensions,
    /// inferring Escape visibility from width (`>= 2170` shows `esc`).
    #[must_use]
    pub fn new(width: u32, height: u32) -> Self {
        Self::with_esc(width, height, width >= 2170)
    }

    /// Creates a new [`FallbackStrip`] with explicit `show_esc` visibility.
    #[must_use]
    pub fn with_esc(width: u32, height: u32, show_esc: bool) -> Self {
        Self::with_esc_and_insets(width, height, show_esc, 0, 0)
    }

    /// Creates a new [`FallbackStrip`] with explicit `show_esc` visibility and
    /// unclipped pixel-shift safe insets `(inset_x, inset_y)`.
    #[must_use]
    pub fn with_esc_and_insets(
        width: u32,
        height: u32,
        show_esc: bool,
        inset_x: u16,
        inset_y: u16,
    ) -> Self {
        Self {
            width,
            height,
            show_esc,
            inset_x,
            inset_y,
            active_slot: None,
            pressed_idx: None,
        }
    }

    /// Returns whether the virtual `esc` button is rendered on this strip.
    #[must_use]
    pub fn show_esc(&self) -> bool {
        self.show_esc
    }

    /// Returns the active safe-area insets `(inset_x, inset_y)` in logical pixels.
    #[must_use]
    pub fn safe_insets(&self) -> (u16, u16) {
        (self.inset_x, self.inset_y)
    }

    /// Updates the pixel-shift safe insets `(inset_x, inset_y)`; returns `true` if changed.
    pub fn set_safe_insets(&mut self, inset_x: u16, inset_y: u16) -> bool {
        if self.inset_x == inset_x && self.inset_y == inset_y {
            return false;
        }
        self.inset_x = inset_x;
        self.inset_y = inset_y;
        true
    }

    const fn safe_dimensions(&self) -> (u32, u32) {
        (
            self.width.saturating_sub(2 * self.inset_x as u32),
            self.height.saturating_sub(2 * self.inset_y as u32),
        )
    }

    const fn ref_width(&self) -> f32 {
        if self.show_esc {
            REF_WIDTH_WITH_ESC
        } else {
            REF_WIDTH_NO_ESC
        }
    }

    /// Processes a logical [`TouchEvent`]; returns `true` when the strip should be redrawn.
    pub fn handle_touch(
        &mut self,
        event: TouchEvent,
        keys: &mut dyn KeyEmitter,
        _backlight: Option<&mut (dyn BacklightBackend + '_)>,
    ) -> bool {
        let buttons = self.buttons();
        match event.phase {
            TouchPhase::Down => {
                if self.active_slot.is_some() {
                    return false;
                }
                self.active_slot = Some(event.slot);
                let hit = buttons
                    .iter()
                    .position(|b| event.x >= b.x0 && event.x <= b.x1);
                let changed = self.pressed_idx != hit;
                self.pressed_idx = hit;
                changed
            }
            TouchPhase::Move => {
                if self.active_slot != Some(event.slot) {
                    return false;
                }
                let hit = buttons
                    .iter()
                    .position(|b| event.x >= b.x0 && event.x <= b.x1);
                let changed = self.pressed_idx != hit;
                self.pressed_idx = hit;
                changed
            }
            TouchPhase::Up => {
                if self.active_slot != Some(event.slot) {
                    return false;
                }
                self.active_slot = None;
                let released = self.pressed_idx.take();
                if let Some(idx) = released
                    && let Some(btn) = buttons.get(idx)
                    && event.x >= btn.x0
                    && event.x <= btn.x1
                {
                    let _ = keys.emit_key(btn.key, KeyAction::Tap);
                }
                true
            }
            TouchPhase::Cancel => {
                if self.active_slot != Some(event.slot) {
                    return false;
                }
                self.active_slot = None;
                self.pressed_idx.take().is_some()
            }
        }
    }

    /// Renders the fallback strip into a tightly packed logical `Rgba8888` buffer.
    #[must_use]
    pub fn render_rgba(&self) -> Vec<u8> {
        let mut buf = vec![0u8; self.width as usize * self.height as usize * 4];
        let (pixels, _) = buf.as_chunks_mut::<4>();
        for p in pixels {
            *p = BG_COLOR;
        }

        let (safe_w, safe_h) = self.safe_dimensions();
        if safe_w == 0 || safe_h == 0 {
            return buf;
        }

        let sx = safe_w as f32 / self.ref_width();
        let sy = safe_h as f32 / REF_HEIGHT;
        let s = sx.min(sy);
        let cy = self.inset_y as f32 + KEY_CY * sy;
        let glyph_scale = ((2.0 * s).round() as u32).max(1);

        for (idx, btn) in self.buttons().into_iter().enumerate() {
            let pressed = self.pressed_idx == Some(idx);
            let w = if pressed { KEY_W - 4.0 } else { KEY_W };
            let h = if pressed { KEY_H - 2.0 } else { KEY_H };
            let fill = if pressed { KEY_PRESSED } else { KEY_FILL };
            draw_rounded_key(
                &mut buf,
                self.width,
                self.height,
                btn.cx,
                cy,
                w * sx,
                h * sy,
                KEY_RADIUS * s,
                fill,
                KEY_BORDER,
            );
            draw_label(
                &mut buf,
                self.width,
                self.height,
                btn.label,
                btn.cx,
                cy,
                glyph_scale,
            );
        }

        buf
    }

    fn buttons(&self) -> Vec<FallbackButton> {
        const F_LABELS: [&str; 12] = [
            "F1", "F2", "F3", "F4", "F5", "F6", "F7", "F8", "F9", "F10", "F11", "F12",
        ];

        let (safe_w, _) = self.safe_dimensions();
        let sx = safe_w as f32 / self.ref_width();
        let half_zone = ZONE_HALF_W * sx;
        let origin_x = self.inset_x as f32;
        let mut out = Vec::with_capacity(if self.show_esc { 13 } else { 12 });
        if self.show_esc {
            let cx = origin_x + ESC_CX * sx;
            out.push(FallbackButton {
                cx,
                x0: cx - half_zone,
                x1: cx + half_zone,
                label: "esc",
                key: KeyCode::Esc,
            });
        }
        let first_cx = if self.show_esc {
            FIRST_KEY_CX_WITH_ESC
        } else {
            FIRST_KEY_CX_NO_ESC
        };
        for (k, &label) in F_LABELS.iter().enumerate() {
            let cx = origin_x + (first_cx + k as f32 * KEY_PITCH) * sx;
            out.push(FallbackButton {
                cx,
                x0: cx - half_zone,
                x1: cx + half_zone,
                label,
                key: KeyCode::Function((k + 1) as u8),
            });
        }
        out
    }
}

fn blend_pixel(
    buf: &mut [u8],
    width: u32,
    height: u32,
    px: i32,
    py: i32,
    color: [u8; 4],
    alpha: f32,
) {
    if px < 0 || py < 0 || px >= width as i32 || py >= height as i32 || alpha <= 0.0 {
        return;
    }
    let a = alpha.clamp(0.0, 1.0);
    let idx = (py as usize * width as usize + px as usize) * 4;
    for c in 0..3 {
        let dst = buf[idx + c] as f32;
        buf[idx + c] = (color[c] as f32 * a + dst * (1.0 - a)).round() as u8;
    }
    buf[idx + 3] = 255;
}

#[allow(clippy::too_many_arguments)]
fn draw_rounded_key(
    buf: &mut [u8],
    width: u32,
    height: u32,
    cx: f32,
    cy: f32,
    rw: f32,
    rh: f32,
    r: f32,
    fill: [u8; 4],
    border: [u8; 4],
) {
    let x_min = ((cx - rw * 0.5).floor() as i32 - 1).max(0);
    let y_min = ((cy - rh * 0.5).floor() as i32 - 1).max(0);
    let x_max = ((cx + rw * 0.5).ceil() as i32 + 1).min(width as i32);
    let y_max = ((cy + rh * 0.5).ceil() as i32 + 1).min(height as i32);
    let half_w = (rw * 0.5 - r).max(0.0);
    let half_h = (rh * 0.5 - r).max(0.0);

    for py in y_min..y_max {
        for px in x_min..x_max {
            let dx = (px as f32 + 0.5 - cx).abs() - half_w;
            let dy = (py as f32 + 0.5 - cy).abs() - half_h;
            let dist = dx.max(0.0).hypot(dy.max(0.0)) + dx.max(dy).min(0.0) - r;
            if dist <= 0.5 {
                let color = if dist > -1.0 { border } else { fill };
                blend_pixel(buf, width, height, px, py, color, 0.5 - dist);
            }
        }
    }
}

fn draw_label(buf: &mut [u8], width: u32, height: u32, label: &str, cx: f32, cy: f32, scale: u32) {
    let char_w = 5 * scale as i32;
    let gap = scale as i32;
    let total_w = label.len() as i32 * char_w + (label.len().saturating_sub(1) as i32) * gap;
    let total_h = 7 * scale as i32;
    let mut x0 = cx.round() as i32 - total_w / 2;
    let y0 = cy.round() as i32 - total_h / 2;

    for ch in label.chars() {
        let rows = glyph_5x7(ch);
        for (ry, row_bits) in rows.iter().enumerate() {
            for rx in 0..5 {
                if (row_bits >> (4 - rx)) & 1 != 0 {
                    for sy in 0..scale as i32 {
                        for sx in 0..scale as i32 {
                            let px = x0 + rx * scale as i32 + sx;
                            let py = y0 + ry as i32 * scale as i32 + sy;
                            blend_pixel(buf, width, height, px, py, INK_COLOR, 1.0);
                        }
                    }
                }
            }
        }
        x0 += char_w + gap;
    }
}

const fn glyph_5x7(ch: char) -> [u8; 7] {
    match ch {
        'F' => [
            0b11111, 0b10000, 0b10000, 0b11110, 0b10000, 0b10000, 0b10000,
        ],
        'c' => [
            0b00000, 0b00000, 0b01110, 0b10000, 0b10000, 0b10001, 0b01110,
        ],
        'e' => [
            0b00000, 0b00000, 0b01110, 0b10001, 0b11111, 0b10000, 0b01110,
        ],
        's' => [
            0b00000, 0b00000, 0b01111, 0b10000, 0b01110, 0b00001, 0b11110,
        ],
        '0' => [
            0b01110, 0b10001, 0b10011, 0b10101, 0b11001, 0b10001, 0b01110,
        ],
        '1' => [
            0b00100, 0b01100, 0b00100, 0b00100, 0b00100, 0b00100, 0b01110,
        ],
        '2' => [
            0b01110, 0b10001, 0b00001, 0b00110, 0b01000, 0b10000, 0b11111,
        ],
        '3' => [
            0b11110, 0b00001, 0b00001, 0b01110, 0b00001, 0b00001, 0b11110,
        ],
        '4' => [
            0b00010, 0b00110, 0b01010, 0b10010, 0b11111, 0b00010, 0b00010,
        ],
        '5' => [
            0b11111, 0b10000, 0b10000, 0b11110, 0b00001, 0b00001, 0b11110,
        ],
        '6' => [
            0b01110, 0b10000, 0b10000, 0b11110, 0b10001, 0b10001, 0b01110,
        ],
        '7' => [
            0b11111, 0b00001, 0b00010, 0b00100, 0b01000, 0b01000, 0b01000,
        ],
        '8' => [
            0b01110, 0b10001, 0b10001, 0b01110, 0b10001, 0b10001, 0b01110,
        ],
        '9' => [
            0b01110, 0b10001, 0b10001, 0b01111, 0b00001, 0b00001, 0b01110,
        ],
        _ => [0; 7],
    }
}
