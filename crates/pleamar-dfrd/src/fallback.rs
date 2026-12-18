//! Built-in Kado-styled TTY/greeter fallback Touch Bar strip rendered by
//! `pleamar-dfrd` when no user-session `pleamar-dfr` client is connected.

use pleamar_dfr_hal::{BacklightBackend, KeyAction, KeyCode, KeyEmitter, TouchEvent, TouchPhase};

#[derive(Debug, Clone, Copy)]
enum FallbackAction {
    ToggleFn,
    Key(KeyCode),
    BrightnessDelta(f32),
}

#[derive(Debug, Clone, Copy)]
struct FallbackButton {
    x0: f32,
    x1: f32,
    label: &'static str,
    action: FallbackAction,
    accent: bool,
}

/// Interactive fallback strip (`Esc`, `Fn` toggle, `F1–F12` or `Br-/Br+/Mute/Vol-/Vol+`).
#[derive(Debug)]
pub struct FallbackStrip {
    width: u32,
    height: u32,
    fn_layer: bool,
    active_slot: Option<u32>,
    pressed_idx: Option<usize>,
}

impl FallbackStrip {
    /// Creates a new [`FallbackStrip`] sized to logical Touch Bar dimensions.
    #[must_use]
    pub fn new(width: u32, height: u32) -> Self {
        Self {
            width,
            height,
            fn_layer: false,
            active_slot: None,
            pressed_idx: None,
        }
    }

    /// Returns whether the `Fn` (`F1–F12`) layer is currently active.
    #[must_use]
    pub fn is_fn_layer(&self) -> bool {
        self.fn_layer
    }

    /// Sets the `Fn` (`F1–F12`) layer state; returns `true` if it changed.
    pub fn set_fn_layer(&mut self, active: bool) -> bool {
        if self.fn_layer == active {
            return false;
        }
        self.fn_layer = active;
        true
    }

    /// Processes a logical [`TouchEvent`]; returns `true` when the strip should be redrawn.
    pub fn handle_touch(
        &mut self,
        event: TouchEvent,
        keys: &mut dyn KeyEmitter,
        backlight: Option<&mut (dyn BacklightBackend + '_)>,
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
                    match btn.action {
                        FallbackAction::ToggleFn => {
                            self.fn_layer = !self.fn_layer;
                        }
                        FallbackAction::Key(code) => {
                            let _ = keys.emit_key(code, KeyAction::Tap);
                        }
                        FallbackAction::BrightnessDelta(delta) => {
                            if let Some(bl) = backlight
                                && let Ok(cur) = bl.brightness()
                            {
                                let _ = bl.set_brightness((cur + delta).clamp(0.05, 1.0));
                            }
                            let key = if delta < 0.0 {
                                KeyCode::BrightnessDown
                            } else {
                                KeyCode::BrightnessUp
                            };
                            let _ = keys.emit_key(key, KeyAction::Tap);
                        }
                    }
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
        let bg = [11u8, 11, 14, 255];
        let surface = [26u8, 26, 32, 255];
        let surface_accent = [30u8, 58, 108, 255];
        let active = [59u8, 130, 246, 255];
        let border = [46u8, 46, 56, 255];
        let ink = [244u8, 244, 245, 255];

        let (pixels, _) = buf.as_chunks_mut::<4>();
        for p in pixels {
            *p = bg;
        }

        let buttons = self.buttons();
        let pad_y = (self.height as f32 * 0.14).max(4.0);
        let y0 = pad_y;
        let y1 = (self.height as f32 - pad_y).max(y0 + 4.0);
        let bh = y1 - y0;
        let radius = (bh * 0.35).min(12.0);
        let glyph_scale = ((bh / 14.0).floor() as u32).max(2);

        for (idx, btn) in buttons.iter().enumerate() {
            let is_pressed = self.pressed_idx == Some(idx);
            let is_fn_active = matches!(btn.action, FallbackAction::ToggleFn) && self.fn_layer;
            let fill = if is_pressed || is_fn_active {
                active
            } else if btn.accent {
                surface_accent
            } else {
                surface
            };
            draw_rounded_pill(
                &mut buf,
                self.width,
                self.height,
                [btn.x0, y0, btn.x1 - btn.x0, bh],
                radius,
                fill,
                border,
            );
            draw_label(
                &mut buf,
                self.width,
                self.height,
                btn.label,
                ((btn.x0 + btn.x1) * 0.5) as i32,
                ((y0 + y1) * 0.5) as i32,
                glyph_scale,
                ink,
            );
        }

        buf
    }

    fn buttons(&self) -> Vec<FallbackButton> {
        let w = self.width as f32;
        let mut out = Vec::with_capacity(14);
        // Fixed left Esc + Fn buttons.
        out.push(FallbackButton {
            x0: w * 0.010,
            x1: w * 0.068,
            label: "ESC",
            action: FallbackAction::Key(KeyCode::Esc),
            accent: true,
        });
        out.push(FallbackButton {
            x0: w * 0.076,
            x1: w * 0.130,
            label: "FN",
            action: FallbackAction::ToggleFn,
            accent: false,
        });

        if self.fn_layer {
            const LABELS: [&str; 12] = [
                "F1", "F2", "F3", "F4", "F5", "F6", "F7", "F8", "F9", "F10", "F11", "F12",
            ];
            let start = w * 0.150;
            let end = w * 0.990;
            let gap = w * 0.006;
            let slot_w = (end - start - gap * 11.0) / 12.0;
            for (i, &label) in LABELS.iter().enumerate() {
                let x0 = start + i as f32 * (slot_w + gap);
                out.push(FallbackButton {
                    x0,
                    x1: x0 + slot_w,
                    label,
                    action: FallbackAction::Key(KeyCode::Function((i + 1) as u8)),
                    accent: false,
                });
            }
        } else {
            let specs = [
                (
                    0.240,
                    0.340,
                    "BR-",
                    FallbackAction::BrightnessDelta(-0.1),
                    false,
                ),
                (
                    0.352,
                    0.452,
                    "BR+",
                    FallbackAction::BrightnessDelta(0.1),
                    false,
                ),
                (
                    0.510,
                    0.620,
                    "PLAY",
                    FallbackAction::Key(KeyCode::PlayPause),
                    true,
                ),
                (
                    0.680,
                    0.775,
                    "MUTE",
                    FallbackAction::Key(KeyCode::Mute),
                    false,
                ),
                (
                    0.787,
                    0.882,
                    "VOL-",
                    FallbackAction::Key(KeyCode::VolumeDown),
                    false,
                ),
                (
                    0.894,
                    0.990,
                    "VOL+",
                    FallbackAction::Key(KeyCode::VolumeUp),
                    false,
                ),
            ];
            for (a, b, label, action, accent) in specs {
                out.push(FallbackButton {
                    x0: w * a,
                    x1: w * b,
                    label,
                    action,
                    accent,
                });
            }
        }

        out
    }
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

#[allow(clippy::too_many_arguments)]
fn draw_label(
    buf: &mut [u8],
    width: u32,
    height: u32,
    text: &str,
    cx: i32,
    cy: i32,
    scale: u32,
    color: [u8; 4],
) {
    let char_w = 5 * scale as i32;
    let gap = scale as i32;
    let total_w = text.len() as i32 * char_w + (text.len().saturating_sub(1) as i32) * gap;
    let total_h = 7 * scale as i32;
    let mut x0 = cx - total_w / 2;
    let y0 = cy - total_h / 2;

    for ch in text.chars() {
        let rows = glyph_5x7(ch);
        for (ry, row_bits) in rows.iter().enumerate() {
            for rx in 0..5 {
                if (row_bits >> (4 - rx)) & 1 != 0 {
                    for sy in 0..scale as i32 {
                        for sx in 0..scale as i32 {
                            let px = x0 + rx * scale as i32 + sx;
                            let py = y0 + ry as i32 * scale as i32 + sy;
                            if px >= 0 && py >= 0 && px < width as i32 && py < height as i32 {
                                let idx = (py as usize * width as usize + px as usize) * 4;
                                buf[idx..idx + 4].copy_from_slice(&color);
                            }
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
        'A' => [
            0b01110, 0b10001, 0b10001, 0b11111, 0b10001, 0b10001, 0b10001,
        ],
        'B' => [
            0b11110, 0b10001, 0b10001, 0b11110, 0b10001, 0b10001, 0b11110,
        ],
        'C' => [
            0b01110, 0b10001, 0b10000, 0b10000, 0b10000, 0b10001, 0b01110,
        ],
        'E' => [
            0b11111, 0b10000, 0b10000, 0b11110, 0b10000, 0b10000, 0b11111,
        ],
        'F' => [
            0b11111, 0b10000, 0b10000, 0b11110, 0b10000, 0b10000, 0b10000,
        ],
        'L' => [
            0b10000, 0b10000, 0b10000, 0b10000, 0b10000, 0b10000, 0b11111,
        ],
        'M' => [
            0b10001, 0b11011, 0b10101, 0b10101, 0b10001, 0b10001, 0b10001,
        ],
        'N' => [
            0b10001, 0b11001, 0b10101, 0b10011, 0b10001, 0b10001, 0b10001,
        ],
        'O' => [
            0b01110, 0b10001, 0b10001, 0b10001, 0b10001, 0b10001, 0b01110,
        ],
        'P' => [
            0b11110, 0b10001, 0b10001, 0b11110, 0b10000, 0b10000, 0b10000,
        ],
        'R' => [
            0b11110, 0b10001, 0b10001, 0b11110, 0b10100, 0b10010, 0b10001,
        ],
        'S' => [
            0b01111, 0b10000, 0b10000, 0b01110, 0b00001, 0b00001, 0b11110,
        ],
        'T' => [
            0b11111, 0b00100, 0b00100, 0b00100, 0b00100, 0b00100, 0b00100,
        ],
        'U' => [
            0b10001, 0b10001, 0b10001, 0b10001, 0b10001, 0b10001, 0b01110,
        ],
        'V' => [
            0b10001, 0b10001, 0b10001, 0b10001, 0b10001, 0b01010, 0b00100,
        ],
        'Y' => [
            0b10001, 0b10001, 0b01010, 0b00100, 0b00100, 0b00100, 0b00100,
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
        '+' => [
            0b00000, 0b00100, 0b00100, 0b11111, 0b00100, 0b00100, 0b00000,
        ],
        '-' => [
            0b00000, 0b00000, 0b00000, 0b11111, 0b00000, 0b00000, 0b00000,
        ],
        _ => [0; 7],
    }
}
