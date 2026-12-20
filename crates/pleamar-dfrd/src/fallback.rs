//! Built-in TTY/greeter fallback Touch Bar strip rendered by `pleamar-dfrd`
//! when no user-session `pleamar-dfr` client is connected.
//!
//! Visuals, geometry, and key mappings match `themes/default/touchbar.plm`
//! (`esc` + `F1–F12` by default, `esc` + 12 media keys while hardware `Fn` is held).

use pleamar_dfr_hal::{BacklightBackend, KeyAction, KeyCode, KeyEmitter, TouchEvent, TouchPhase};

const REF_WIDTH: f32 = 2170.0;
const REF_HEIGHT: f32 = 60.0;
const ESC_CX: f32 = 89.0;
const FIRST_KEY_CX: f32 = 255.0;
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
enum KeyFace {
    Text(&'static str),
    BrightDown,
    BrightUp,
    MicMute,
    Search,
    KbdIllumDown,
    KbdIllumUp,
    PrevTrack,
    PlayPause,
    NextTrack,
    Mute,
    VolumeDown,
    VolumeUp,
}

#[derive(Debug, Clone, Copy)]
struct FallbackButton {
    cx: f32,
    x0: f32,
    x1: f32,
    face: KeyFace,
    key: KeyCode,
}

/// Interactive fallback strip matching `themes/default/touchbar.plm`
/// (`esc` + `F1–F12` by default, `esc` + 12 media icons while `Fn` is held).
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

    /// Returns whether the `Fn` (media icons) layer is currently active.
    #[must_use]
    pub fn is_fn_layer(&self) -> bool {
        self.fn_layer
    }

    /// Sets the `Fn` (media icons) layer state; returns `true` if it changed.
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

        let sx = self.width as f32 / REF_WIDTH;
        let sy = self.height as f32 / REF_HEIGHT;
        let s = sx.min(sy);
        let glyph_scale = ((2.0 * s).round() as u32).max(1);
        let mut canvas = Canvas {
            buf: &mut buf,
            width: self.width,
            height: self.height,
            sx,
            sy,
            s,
        };

        for (idx, btn) in self.buttons().into_iter().enumerate() {
            let pressed = self.pressed_idx == Some(idx);
            let w = if pressed { KEY_W - 4.0 } else { KEY_W };
            let h = if pressed { KEY_H - 2.0 } else { KEY_H };
            let fill = if pressed { KEY_PRESSED } else { KEY_FILL };
            canvas.rounded_rect(
                btn.cx,
                KEY_CY,
                w,
                h,
                KEY_RADIUS,
                fill,
                Some(KEY_BORDER),
                false,
            );
            draw_key_face(&mut canvas, btn.cx, btn.face, glyph_scale);
        }

        buf
    }

    fn buttons(&self) -> Vec<FallbackButton> {
        let sx = self.width as f32 / REF_WIDTH;
        let mut out = Vec::with_capacity(13);
        out.push(FallbackButton {
            cx: ESC_CX,
            x0: (ESC_CX - ZONE_HALF_W) * sx,
            x1: (ESC_CX + ZONE_HALF_W) * sx,
            face: KeyFace::Text("esc"),
            key: KeyCode::Esc,
        });

        if self.fn_layer {
            const MEDIA_KEYS: [(KeyFace, KeyCode); 12] = [
                (KeyFace::BrightDown, KeyCode::BrightnessDown),
                (KeyFace::BrightUp, KeyCode::BrightnessUp),
                (KeyFace::MicMute, KeyCode::RawEvdev(248)),
                (KeyFace::Search, KeyCode::RawEvdev(217)),
                (KeyFace::KbdIllumDown, KeyCode::KbdIllumDown),
                (KeyFace::KbdIllumUp, KeyCode::KbdIllumUp),
                (KeyFace::PrevTrack, KeyCode::PreviousTrack),
                (KeyFace::PlayPause, KeyCode::PlayPause),
                (KeyFace::NextTrack, KeyCode::NextTrack),
                (KeyFace::Mute, KeyCode::Mute),
                (KeyFace::VolumeDown, KeyCode::VolumeDown),
                (KeyFace::VolumeUp, KeyCode::VolumeUp),
            ];
            for (k, (face, key)) in MEDIA_KEYS.into_iter().enumerate() {
                let cx = FIRST_KEY_CX + k as f32 * KEY_PITCH;
                out.push(FallbackButton {
                    cx,
                    x0: (cx - ZONE_HALF_W) * sx,
                    x1: (cx + ZONE_HALF_W) * sx,
                    face,
                    key,
                });
            }
        } else {
            const F_LABELS: [&str; 12] = [
                "F1", "F2", "F3", "F4", "F5", "F6", "F7", "F8", "F9", "F10", "F11", "F12",
            ];
            for (k, &label) in F_LABELS.iter().enumerate() {
                let cx = FIRST_KEY_CX + k as f32 * KEY_PITCH;
                out.push(FallbackButton {
                    cx,
                    x0: (cx - ZONE_HALF_W) * sx,
                    x1: (cx + ZONE_HALF_W) * sx,
                    face: KeyFace::Text(label),
                    key: KeyCode::Function((k + 1) as u8),
                });
            }
        }

        out
    }
}

struct Canvas<'a> {
    buf: &'a mut [u8],
    width: u32,
    height: u32,
    sx: f32,
    sy: f32,
    s: f32,
}

impl Canvas<'_> {
    fn blend_pixel(&mut self, px: i32, py: i32, color: [u8; 4], alpha: f32) {
        if px < 0 || py < 0 || px >= self.width as i32 || py >= self.height as i32 || alpha <= 0.0 {
            return;
        }
        let a = alpha.clamp(0.0, 1.0);
        let idx = (py as usize * self.width as usize + px as usize) * 4;
        for c in 0..3 {
            let dst = self.buf[idx + c] as f32;
            self.buf[idx + c] = (color[c] as f32 * a + dst * (1.0 - a)).round() as u8;
        }
        self.buf[idx + 3] = 255;
    }

    #[allow(clippy::too_many_arguments)]
    fn rounded_rect(
        &mut self,
        cx: f32,
        cy: f32,
        w: f32,
        h: f32,
        radius: f32,
        fill: [u8; 4],
        border: Option<[u8; 4]>,
        uniform_scale: bool,
    ) {
        let (rx, ry) = if uniform_scale {
            (self.s, self.s)
        } else {
            (self.sx, self.sy)
        };
        let rw = w * rx;
        let rh = h * ry;
        let r = radius * self.s;
        let px_cx = cx * self.sx;
        let px_cy = cy * self.sy;
        let x_min = ((px_cx - rw * 0.5).floor() as i32 - 1).max(0);
        let y_min = ((px_cy - rh * 0.5).floor() as i32 - 1).max(0);
        let x_max = ((px_cx + rw * 0.5).ceil() as i32 + 1).min(self.width as i32);
        let y_max = ((px_cy + rh * 0.5).ceil() as i32 + 1).min(self.height as i32);
        let half_w = (rw * 0.5 - r).max(0.0);
        let half_h = (rh * 0.5 - r).max(0.0);

        for py in y_min..y_max {
            for px in x_min..x_max {
                let dx = (px as f32 + 0.5 - px_cx).abs() - half_w;
                let dy = (py as f32 + 0.5 - px_cy).abs() - half_h;
                let dist = dx.max(0.0).hypot(dy.max(0.0)) + dx.max(dy).min(0.0) - r;
                if dist <= 0.5 {
                    let color = match border {
                        Some(b) if dist > -1.0 => b,
                        _ => fill,
                    };
                    self.blend_pixel(px, py, color, 0.5 - dist);
                }
            }
        }
    }

    fn solid_box(&mut self, cx: f32, cy: f32, w: f32, h: f32, radius: f32) {
        self.rounded_rect(cx, cy, w, h, radius, INK_COLOR, None, true);
    }

    fn line(&mut self, x0: f32, y0: f32, x1: f32, y1: f32, width: f32) {
        let ax = x0 * self.sx;
        let ay = y0 * self.sy;
        let bx = x1 * self.sx;
        let by = y1 * self.sy;
        let half_w = width * self.s * 0.5;
        let pad = half_w + 1.5;
        let x_min = (ax.min(bx) - pad).floor().max(0.0) as i32;
        let y_min = (ay.min(by) - pad).floor().max(0.0) as i32;
        let x_max = (ax.max(bx) + pad).ceil().min(self.width as f32) as i32;
        let y_max = (ay.max(by) + pad).ceil().min(self.height as f32) as i32;
        let abx = bx - ax;
        let aby = by - ay;
        let ab_len2 = abx * abx + aby * aby;

        for py in y_min..y_max {
            for px in x_min..x_max {
                let fx = px as f32 + 0.5;
                let fy = py as f32 + 0.5;
                let t = if ab_len2 > 1e-6 {
                    (((fx - ax) * abx + (fy - ay) * aby) / ab_len2).clamp(0.0, 1.0)
                } else {
                    0.0
                };
                let dist = (fx - (ax + abx * t)).hypot(fy - (ay + aby * t)) - half_w;
                if dist <= 0.5 {
                    self.blend_pixel(px, py, INK_COLOR, 0.5 - dist);
                }
            }
        }
    }

    fn circle_stroke(&mut self, cx: f32, cy: f32, radius: f32, width: f32) {
        let pcx = cx * self.sx;
        let pcy = cy * self.sy;
        let r = radius * self.s;
        let half_w = width * self.s * 0.5;
        let pad = r + half_w + 1.5;
        let x_min = (pcx - pad).floor().max(0.0) as i32;
        let y_min = (pcy - pad).floor().max(0.0) as i32;
        let x_max = (pcx + pad).ceil().min(self.width as f32) as i32;
        let y_max = (pcy + pad).ceil().min(self.height as f32) as i32;

        for py in y_min..y_max {
            for px in x_min..x_max {
                let dist =
                    ((px as f32 + 0.5 - pcx).hypot(py as f32 + 0.5 - pcy) - r).abs() - half_w;
                if dist <= 0.5 {
                    self.blend_pixel(px, py, INK_COLOR, 0.5 - dist);
                }
            }
        }
    }

    /// Strokes a circular arc centered at `(cx, cy)` spanning `center_deg ± half_span_deg`,
    /// where `0°` points along `+X` and `90°` points along `+Y` (downward in screen coords).
    fn arc_stroke(
        &mut self,
        cx: f32,
        cy: f32,
        radius: f32,
        center_deg: f32,
        half_span_deg: f32,
        width: f32,
    ) {
        let pcx = cx * self.sx;
        let pcy = cy * self.sy;
        let r = radius * self.s;
        let half_w = width * self.s * 0.5;
        let pad = r + half_w + 1.5;
        let x_min = (pcx - pad).floor().max(0.0) as i32;
        let y_min = (pcy - pad).floor().max(0.0) as i32;
        let x_max = (pcx + pad).ceil().min(self.width as f32) as i32;
        let y_max = (pcy + pad).ceil().min(self.height as f32) as i32;

        let center_rad = center_deg.to_radians();
        let half_span_rad = half_span_deg.to_radians();
        let a0 = center_rad - half_span_rad;
        let a1 = center_rad + half_span_rad;
        let e0 = (pcx + r * a0.cos(), pcy + r * a0.sin());
        let e1 = (pcx + r * a1.cos(), pcy + r * a1.sin());

        for py in y_min..y_max {
            for px in x_min..x_max {
                let fx = px as f32 + 0.5;
                let fy = py as f32 + 0.5;
                let dx = fx - pcx;
                let dy = fy - pcy;
                let angle = dy.atan2(dx);
                let delta = wrap_angle_rad(angle - center_rad).abs();
                let dist = if delta <= half_span_rad {
                    (dx.hypot(dy) - r).abs() - half_w
                } else {
                    (fx - e0.0)
                        .hypot(fy - e0.1)
                        .min((fx - e1.0).hypot(fy - e1.1))
                        - half_w
                };
                if dist <= 0.5 {
                    self.blend_pixel(px, py, INK_COLOR, 0.5 - dist);
                }
            }
        }
    }

    fn polygon(&mut self, pts: &[(f32, f32)]) {
        if pts.len() < 3 {
            return;
        }
        let scaled: Vec<(f32, f32)> = pts
            .iter()
            .map(|&(x, y)| (x * self.sx, y * self.sy))
            .collect();
        let mut min_x = f32::INFINITY;
        let mut min_y = f32::INFINITY;
        let mut max_x = f32::NEG_INFINITY;
        let mut max_y = f32::NEG_INFINITY;
        for &(x, y) in &scaled {
            min_x = min_x.min(x);
            min_y = min_y.min(y);
            max_x = max_x.max(x);
            max_y = max_y.max(y);
        }
        let x_min = (min_x - 1.5).floor().max(0.0) as i32;
        let y_min = (min_y - 1.5).floor().max(0.0) as i32;
        let x_max = (max_x + 1.5).ceil().min(self.width as f32) as i32;
        let y_max = (max_y + 1.5).ceil().min(self.height as f32) as i32;

        for py in y_min..y_max {
            for px in x_min..x_max {
                let fx = px as f32 + 0.5;
                let fy = py as f32 + 0.5;
                let dist = polygon_sdf(fx, fy, &scaled);
                if dist <= 0.5 {
                    self.blend_pixel(px, py, INK_COLOR, 0.5 - dist);
                }
            }
        }
    }

    fn text(&mut self, label: &str, cx: f32, cy: f32, scale: u32) {
        let char_w = 5 * scale as i32;
        let gap = scale as i32;
        let total_w = label.len() as i32 * char_w + (label.len().saturating_sub(1) as i32) * gap;
        let total_h = 7 * scale as i32;
        let mut x0 = (cx * self.sx).round() as i32 - total_w / 2;
        let y0 = (cy * self.sy).round() as i32 - total_h / 2;

        for ch in label.chars() {
            let rows = glyph_5x7(ch);
            for (ry, row_bits) in rows.iter().enumerate() {
                for rx in 0..5 {
                    if (row_bits >> (4 - rx)) & 1 != 0 {
                        for sy in 0..scale as i32 {
                            for sx in 0..scale as i32 {
                                let px = x0 + rx * scale as i32 + sx;
                                let py = y0 + ry as i32 * scale as i32 + sy;
                                self.blend_pixel(px, py, INK_COLOR, 1.0);
                            }
                        }
                    }
                }
            }
            x0 += char_w + gap;
        }
    }
}

fn wrap_angle_rad(mut angle: f32) -> f32 {
    while angle > std::f32::consts::PI {
        angle -= std::f32::consts::TAU;
    }
    while angle < -std::f32::consts::PI {
        angle += std::f32::consts::TAU;
    }
    angle
}

fn polygon_sdf(px: f32, py: f32, poly: &[(f32, f32)]) -> f32 {
    let mut min_d2 = f32::INFINITY;
    let mut inside = false;
    let n = poly.len();
    for i in 0..n {
        let (ax, ay) = poly[i];
        let (bx, by) = poly[(i + 1) % n];
        let ex = bx - ax;
        let ey = by - ay;
        let wx = px - ax;
        let wy = py - ay;
        let denom = ex * ex + ey * ey;
        let t = if denom > 1e-6 {
            ((wx * ex + wy * ey) / denom).clamp(0.0, 1.0)
        } else {
            0.0
        };
        let dx = wx - ex * t;
        let dy = wy - ey * t;
        min_d2 = min_d2.min(dx * dx + dy * dy);

        let cond_a = ay > py;
        let cond_b = by > py;
        if cond_a != cond_b {
            let x_cross = (bx - ax) * (py - ay) / (by - ay) + ax;
            if px < x_cross {
                inside = !inside;
            }
        }
    }
    let dist = min_d2.sqrt();
    if inside { -dist } else { dist }
}

fn draw_speaker(c: &mut Canvas<'_>, x0: f32, cy: f32) {
    c.polygon(&[
        (x0, cy - 3.5),
        (x0 + 5.0, cy - 3.5),
        (x0 + 10.0, cy - 8.0),
        (x0 + 10.0, cy + 8.0),
        (x0 + 5.0, cy + 3.5),
        (x0, cy + 3.5),
    ]);
}

fn draw_key_face(c: &mut Canvas<'_>, cx: f32, face: KeyFace, glyph_scale: u32) {
    let cy = KEY_CY;
    match face {
        KeyFace::Text(label) => c.text(label, cx, cy, glyph_scale),
        KeyFace::BrightDown => {
            c.circle_stroke(cx, cy, 4.0, 1.8);
            c.line(cx, 21.5, cx, 23.5, 1.8);
            c.line(cx, 36.5, cx, 38.5, 1.8);
            c.line(cx - 8.5, cy, cx - 6.5, cy, 1.8);
            c.line(cx + 6.5, cy, cx + 8.5, cy, 1.8);
            c.line(cx - 6.0, 24.0, cx - 4.6, 25.4, 1.8);
            c.line(cx + 6.0, 24.0, cx + 4.6, 25.4, 1.8);
            c.line(cx - 6.0, 36.0, cx - 4.6, 34.6, 1.8);
            c.line(cx + 6.0, 36.0, cx + 4.6, 34.6, 1.8);
        }
        KeyFace::BrightUp => {
            c.circle_stroke(cx, cy, 5.0, 2.0);
            c.line(cx, 18.5, cx, 22.0, 2.0);
            c.line(cx, 38.0, cx, 41.5, 2.0);
            c.line(cx - 11.5, cy, cx - 8.0, cy, 2.0);
            c.line(cx + 8.0, cy, cx + 11.5, cy, 2.0);
            c.line(cx - 8.1, 21.9, cx - 5.7, 24.3, 2.0);
            c.line(cx + 8.1, 21.9, cx + 5.7, 24.3, 2.0);
            c.line(cx - 8.1, 38.1, cx - 5.7, 35.7, 2.0);
            c.line(cx + 8.1, 38.1, cx + 5.7, 35.7, 2.0);
        }
        KeyFace::MicMute => {
            c.solid_box(cx, 26.0, 7.0, 13.0, 3.5);
            c.arc_stroke(cx, 29.0, 6.5, 90.0, 90.0, 1.8);
            c.line(cx, 35.5, cx, 40.0, 1.8);
            c.line(cx - 4.5, 40.0, cx + 4.5, 40.0, 1.8);
            c.line(cx - 9.0, 20.0, cx + 9.0, 39.0, 2.2);
        }
        KeyFace::Search => {
            c.circle_stroke(cx - 3.0, 27.0, 6.5, 2.0);
            c.line(cx + 1.8, 31.8, cx + 8.5, 38.5, 2.4);
        }
        KeyFace::KbdIllumDown => {
            c.solid_box(cx, 37.0, 18.0, 2.5, 1.0);
            c.line(cx, 26.0, cx, 31.0, 1.8);
            c.line(cx - 9.0, 28.0, cx - 6.0, 32.0, 1.8);
            c.line(cx + 9.0, 28.0, cx + 6.0, 32.0, 1.8);
        }
        KeyFace::KbdIllumUp => {
            c.solid_box(cx, 37.0, 20.0, 2.5, 1.0);
            c.line(cx, 22.0, cx, 31.0, 2.0);
            c.line(cx - 8.0, 24.0, cx - 4.5, 31.5, 2.0);
            c.line(cx + 8.0, 24.0, cx + 4.5, 31.5, 2.0);
            c.line(cx - 13.0, 29.0, cx - 8.5, 33.0, 2.0);
            c.line(cx + 13.0, 29.0, cx + 8.5, 33.0, 2.0);
        }
        KeyFace::PrevTrack => {
            c.solid_box(cx - 9.0, cy, 3.0, 15.0, 1.0);
            c.polygon(&[(cx - 5.0, cy), (cx + 7.0, cy - 7.5), (cx + 7.0, cy + 7.5)]);
        }
        KeyFace::PlayPause => {
            c.polygon(&[(cx - 6.0, cy - 8.5), (cx + 9.0, cy), (cx - 6.0, cy + 8.5)]);
        }
        KeyFace::NextTrack => {
            c.polygon(&[(cx - 10.0, cy - 7.5), (cx + 2.0, cy), (cx - 10.0, cy + 7.5)]);
            c.solid_box(cx + 6.0, cy, 3.0, 15.0, 1.0);
        }
        KeyFace::Mute => {
            draw_speaker(c, cx - 10.0, cy);
            c.line(cx + 4.0, 26.0, cx + 12.0, 34.0, 2.0);
            c.line(cx + 12.0, 26.0, cx + 4.0, 34.0, 2.0);
        }
        KeyFace::VolumeDown => {
            draw_speaker(c, cx - 8.0, cy);
            c.arc_stroke(cx + 2.0, cy, 6.0, 0.0, 50.0, 2.0);
        }
        KeyFace::VolumeUp => {
            draw_speaker(c, cx - 10.0, cy);
            c.arc_stroke(cx, cy, 5.5, 0.0, 50.0, 2.0);
            c.arc_stroke(cx, cy, 10.0, 0.0, 50.0, 2.0);
        }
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
