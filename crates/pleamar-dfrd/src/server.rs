//! Privileged Touch Bar bridge daemon event loop:
//! manages DRM/evdev/backlight/uinput backends, serves user-session IPC clients,
//! renders the fallback strip when disconnected, and enforces OLED burn-in protection.

use crate::fallback::FallbackStrip;
use pleamar_dfr_hal::{
    BacklightBackend, DisplayBackend, DisplayGeometry, FrameSlice, KeyEmitter, Orientation,
    PixelFormat, PixelShiftConfig, PixelShiftManager, TouchEvent, TouchInputBackend, TouchPhase,
    apply_pixel_shift, transform_frame,
};
use pleamar_dfr_hw::{
    KeyboardMonitor, OledPowerConfig, OledPowerManager, OledPowerState, read_backlight_level,
};
use pleamar_dfr_ipc::IpcError;
use pleamar_dfr_ipc::protocol::{ClientMessage, DaemonMessage, FrameAccumulator, PROTOCOL_VERSION};
use std::collections::{HashSet, VecDeque};
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

/// Runtime configuration for [`DaemonEngine`].
#[derive(Debug, Clone)]
pub struct DaemonConfig {
    /// Unix socket path listened on for user-session `pleamar-dfr` clients.
    pub socket_path: PathBuf,
    /// POSIX file mode applied to the bound Unix socket (e.g., `0o660` or `0o666`).
    pub socket_mode: u32,
    /// OLED pixel shift configuration.
    pub pixel_shift: PixelShiftConfig,
    /// OLED idle dim / blank configuration.
    pub oled_power: OledPowerConfig,
    /// Event loop poll cadence when idle.
    pub poll_interval: Duration,
    /// Scale Touch Bar brightness dynamically with primary display backlight when present.
    pub adaptive_brightness: bool,
    /// Keep OLED awake and wake on physical keyboard presses (excluding `Fn` layer key).
    pub wake_on_keyboard: bool,
    /// Keep OLED awake and wake on mouse/trackpad motion, scroll, or button/touch activity.
    pub wake_on_pointer: bool,
    /// Minimum Touch Bar brightness floor (`0.05..=1.0`) under adaptive brightness.
    pub min_adaptive_brightness: f32,
    /// Optional primary laptop display sysfs backlight directory for adaptive brightness.
    pub primary_backlight_dir: Option<PathBuf>,
    /// Log touch events received from HAL and forwarded to clients / fallback.
    pub debug_touch: bool,
}

impl Default for DaemonConfig {
    fn default() -> Self {
        Self {
            socket_path: PathBuf::from(pleamar_dfr_ipc::DEFAULT_SOCKET_PATH),
            socket_mode: 0o660,
            pixel_shift: PixelShiftConfig::default(),
            oled_power: OledPowerConfig::default(),
            poll_interval: Duration::from_millis(8),
            adaptive_brightness: true,
            wake_on_keyboard: true,
            wake_on_pointer: true,
            min_adaptive_brightness: 0.25,
            primary_backlight_dir: None,
            debug_touch: false,
        }
    }
}

/// Core hardware bridge orchestrator running inside `pleamar-dfrd`.
pub struct DaemonEngine {
    config: DaemonConfig,
    geometry: DisplayGeometry,
    display: Box<dyn DisplayBackend>,
    touch: Box<dyn TouchInputBackend>,
    backlight: Option<Box<dyn BacklightBackend>>,
    keys: Box<dyn KeyEmitter>,
    listener: UnixListener,
    client: Option<ClientConn>,
    fallback: FallbackStrip,
    pixel_shift: PixelShiftManager,
    oled_power: OledPowerManager,
    cached_phys_frame: Option<Vec<u8>>,
    shifted_scratch: Vec<u8>,
    fallback_phys_scratch: Vec<u8>,
    touch_buf: Vec<TouchEvent>,
    suppressed_touch_slots: HashSet<u32>,
    keyboard: Option<KeyboardMonitor>,
    last_keyboard_rescan: Instant,
    last_adaptive_check: Instant,
    last_primary_level: Option<f32>,
}

struct ClientConn {
    stream: UnixStream,
    rx_acc: FrameAccumulator,
    pending_rx: VecDeque<ClientMessage>,
}

impl DaemonEngine {
    /// Creates a new [`DaemonEngine`], binds `config.socket_path`, and presents
    /// the initial fallback strip.
    pub fn new(
        config: DaemonConfig,
        display: Box<dyn DisplayBackend>,
        touch: Box<dyn TouchInputBackend>,
        backlight: Option<Box<dyn BacklightBackend>>,
        keys: Box<dyn KeyEmitter>,
    ) -> std::io::Result<Self> {
        if let Some(parent) = config.socket_path.parent()
            && !parent.as_os_str().is_empty()
        {
            std::fs::create_dir_all(parent)?;
        }
        let _ = std::fs::remove_file(&config.socket_path);
        let listener = UnixListener::bind(&config.socket_path)?;
        listener.set_nonblocking(true)?;
        let _ = std::fs::set_permissions(
            &config.socket_path,
            std::fs::Permissions::from_mode(config.socket_mode),
        );

        let geometry = display.geometry();
        let now = Instant::now();
        let phys_len = geometry.physical_byte_len();
        let mut engine = Self {
            fallback: FallbackStrip::new(geometry.logical_width, geometry.logical_height),
            pixel_shift: PixelShiftManager::new(config.pixel_shift.clone(), now),
            oled_power: OledPowerManager::new(config.oled_power.clone(), now),
            config,
            geometry,
            display,
            touch,
            backlight,
            keys,
            listener,
            client: None,
            cached_phys_frame: None,
            shifted_scratch: vec![0u8; phys_len],
            fallback_phys_scratch: vec![0u8; phys_len],
            touch_buf: Vec::with_capacity(16),
            suppressed_touch_slots: HashSet::new(),
            keyboard: None,
            last_keyboard_rescan: now,
            last_adaptive_check: now,
            last_primary_level: None,
        };
        if let Some(bl) = engine.backlight.as_deref_mut() {
            let _ = bl.set_blanked(false);
            let _ = bl.set_brightness(engine.config.oled_power.active_brightness);
        }
        engine.render_fallback();
        Ok(engine)
    }

    /// Attaches a non-blocking read-only [`KeyboardMonitor`] for `Fn` layer and wake events.
    pub fn set_keyboard_monitor(&mut self, keyboard: KeyboardMonitor) {
        self.keyboard = Some(keyboard);
    }

    /// Returns the bound Unix socket path.
    #[must_use]
    pub fn socket_path(&self) -> &Path {
        &self.config.socket_path
    }

    /// Returns whether a user-session IPC client is currently connected.
    #[must_use]
    pub fn has_client(&self) -> bool {
        self.client.is_some()
    }

    /// Returns the current OLED pixel shift `(dx, dy)` in logical coordinates.
    #[must_use]
    pub fn current_pixel_shift(&self) -> (i32, i32) {
        self.pixel_shift.current_offset()
    }

    /// Runs the daemon event loop until `stop` becomes `true`.
    pub fn run(&mut self, stop: &Arc<AtomicBool>) {
        while !stop.load(Ordering::Acquire) {
            self.step(Instant::now());
            std::thread::sleep(self.config.poll_interval);
        }
    }

    /// Executes a single non-blocking poll/dispatch tick (ideal for deterministic tests).
    pub fn step(&mut self, now: Instant) {
        self.accept_clients();
        self.poll_keyboard(now);
        self.poll_touch(now);
        self.poll_client_messages(now);
        self.poll_adaptive_brightness(now);

        if self.pixel_shift.tick(now).is_some() {
            self.re_present_cached();
        }
        if let Some(bl) = self.backlight.as_deref_mut() {
            let _ = self.oled_power.tick(now, bl);
        }
    }

    fn poll_keyboard(&mut self, now: Instant) {
        let Some(kbd) = self.keyboard.as_mut() else {
            return;
        };
        let rescan_due = now.saturating_duration_since(self.last_keyboard_rescan)
            >= Duration::from_secs(2)
            || (kbd.needs_rescan()
                && now.saturating_duration_since(self.last_keyboard_rescan)
                    >= Duration::from_millis(250));
        if rescan_due {
            self.last_keyboard_rescan = now;
            for (path, name) in kbd.rescan() {
                println!("pleamar-dfrd · keyboard {} ({:?})", path.display(), name);
            }
        }
        let activity = kbd.poll();
        let should_wake = (self.config.wake_on_keyboard && activity.any_key_activity)
            || (self.config.wake_on_pointer && activity.any_pointer_activity);
        if should_wake && let Some(bl) = self.backlight.as_deref_mut() {
            let _ = self.oled_power.note_activity(now, bl);
        }
        if let Some(held) = activity.fn_state_changed {
            if self.config.debug_touch {
                eprintln!("pleamar-dfrd · fn_held={held}");
            }
            if let Some(conn) = self.client.as_mut() {
                if DaemonMessage::FnState(held)
                    .write_to(&mut conn.stream)
                    .is_err()
                {
                    self.client = None;
                    self.fallback.set_fn_layer(held);
                    self.render_fallback();
                }
            } else if self.fallback.set_fn_layer(held) {
                self.render_fallback();
            }
        }
    }

    fn poll_adaptive_brightness(&mut self, now: Instant) {
        if !self.config.adaptive_brightness {
            return;
        }
        let Some(dir) = self.config.primary_backlight_dir.as_deref() else {
            return;
        };
        if now.saturating_duration_since(self.last_adaptive_check) < Duration::from_millis(500) {
            return;
        }
        self.last_adaptive_check = now;
        let Some(primary) = read_backlight_level(dir) else {
            return;
        };
        if self
            .last_primary_level
            .is_some_and(|prev| (prev - primary).abs() < 0.02)
        {
            return;
        }
        self.last_primary_level = Some(primary);
        let floor = self.config.min_adaptive_brightness.clamp(0.05, 1.0);
        let scaled = if self
            .backlight
            .as_deref()
            .and_then(|bl| bl.steps())
            .is_some_and(|steps| steps <= 4)
        {
            // Coarse panels like hid_appletb_bl (0=off, 1=dim, 2=active) should stay at full
            // brightness when active unless the primary display is nearly off.
            if primary > 0.05 { 1.0 } else { floor }
        } else {
            (floor + (1.0 - floor) * primary).clamp(floor, 1.0)
        };
        if let Some(bl) = self.backlight.as_deref_mut() {
            let _ = self.oled_power.set_active_brightness(scaled, bl);
        }
    }

    fn accept_clients(&mut self) {
        loop {
            match self.listener.accept() {
                Ok((mut stream, _)) => {
                    let (brightness, blanked) = self.read_power_state();
                    let hello = DaemonMessage::Hello {
                        version: PROTOCOL_VERSION,
                        geometry: self.geometry,
                        brightness,
                        blanked,
                    };
                    if hello.write_to(&mut stream).is_err() {
                        continue;
                    }
                    if let Some(kbd) = self.keyboard.as_ref()
                        && DaemonMessage::FnState(kbd.is_fn_held())
                            .write_to(&mut stream)
                            .is_err()
                    {
                        continue;
                    }
                    if stream.set_nonblocking(true).is_err() {
                        continue;
                    }
                    self.client = Some(ClientConn {
                        stream,
                        rx_acc: FrameAccumulator::new(),
                        pending_rx: VecDeque::new(),
                    });
                }
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => break,
                Err(_) => break,
            }
        }
    }

    fn poll_touch(&mut self, now: Instant) {
        self.touch_buf.clear();
        if let Err(err) = self.touch.poll_events(&mut self.touch_buf) {
            eprintln!("pleamar-dfrd: touch poll error: {err}");
            return;
        }
        if self.touch_buf.is_empty() {
            return;
        }

        let was_blanked = self.oled_power.state() == OledPowerState::Blanked;
        if let Some(bl) = self.backlight.as_deref_mut() {
            let _ = self.oled_power.note_activity(now, bl);
        }

        let mut fallback_dirty = false;
        let lw = self.geometry.logical_width;
        let lh = self.geometry.logical_height;

        for mut ev in self.touch_buf.drain(..) {
            let suppress = match ev.phase {
                TouchPhase::Down => {
                    if was_blanked {
                        self.suppressed_touch_slots.insert(ev.slot);
                        true
                    } else {
                        self.suppressed_touch_slots.remove(&ev.slot);
                        false
                    }
                }
                TouchPhase::Move => self.suppressed_touch_slots.contains(&ev.slot),
                TouchPhase::Up | TouchPhase::Cancel => self.suppressed_touch_slots.remove(&ev.slot),
            };
            if suppress {
                if self.config.debug_touch {
                    eprintln!(
                        "pleamar-dfrd · touch slot={} {:?} suppressed (woke blanked display)",
                        ev.slot, ev.phase
                    );
                }
                continue;
            }

            let (cx, cy) = self.pixel_shift.compensate_touch(ev.x, ev.y, lw, lh);
            ev.x = cx;
            ev.y = cy;
            ev.norm_x = (cx / lw.max(1) as f32).clamp(0.0, 1.0);
            ev.norm_y = (cy / lh.max(1) as f32).clamp(0.0, 1.0);

            if self.config.debug_touch {
                eprintln!(
                    "pleamar-dfrd · touch slot={} {:?} xy=({:.1},{:.1}) norm=({:.3},{:.3}) client={}",
                    ev.slot,
                    ev.phase,
                    ev.x,
                    ev.y,
                    ev.norm_x,
                    ev.norm_y,
                    self.client.is_some()
                );
            }

            if let Some(conn) = self.client.as_mut() {
                let mut drop_client = false;
                if let Err(err) = DaemonMessage::Touch(ev).write_to(&mut conn.stream)
                    && matches!(err, IpcError::Disconnected | IpcError::Io(_))
                {
                    drop_client = true;
                }
                if drop_client {
                    self.client = None;
                    fallback_dirty = true;
                }
            } else {
                fallback_dirty |=
                    self.fallback
                        .handle_touch(ev, &mut *self.keys, self.backlight.as_deref_mut());
            }
        }

        if self.client.is_none() && fallback_dirty {
            self.render_fallback();
        }
    }

    fn poll_client_messages(&mut self, now: Instant) {
        let Some(conn) = self.client.as_mut() else {
            return;
        };

        let mut disconnected = false;
        match conn.rx_acc.feed_nonblocking(&mut conn.stream) {
            Ok(_) => loop {
                match conn.rx_acc.pop_client_message() {
                    Ok(Some(msg)) => conn.pending_rx.push_back(msg),
                    Ok(None) => break,
                    Err(_) => {
                        disconnected = true;
                        break;
                    }
                }
            },
            Err(IpcError::Disconnected | IpcError::Protocol(_)) => {
                disconnected = true;
            }
            Err(IpcError::Io(_)) => {}
        }

        let msgs: Vec<ClientMessage> = conn.pending_rx.drain(..).collect();
        for msg in msgs {
            match msg {
                ClientMessage::SubmitFrame {
                    width,
                    height,
                    format,
                    dirty_rect,
                    pixels,
                } => {
                    let expected = self.geometry.physical_dimensions();
                    if (width, height) == expected && format == self.geometry.pixel_format {
                        self.present_physical_frame(pixels, dirty_rect);
                    }
                }
                ClientMessage::EmitKey { key, action } => {
                    if let Some(bl) = self.backlight.as_deref_mut() {
                        let _ = self.oled_power.note_activity(now, bl);
                    }
                    let _ = self.keys.emit_key(key, action);
                }
                ClientMessage::SetBrightness(level) => {
                    if let Some(bl) = self.backlight.as_deref_mut() {
                        let _ = self.oled_power.set_active_brightness(level, bl);
                    }
                }
                ClientMessage::SetBlanked(blanked) => {
                    if let Some(bl) = self.backlight.as_deref_mut() {
                        let _ = bl.set_blanked(blanked);
                    }
                }
                ClientMessage::Ping => {
                    if let Some(c) = self.client.as_mut() {
                        let _ = DaemonMessage::Pong.write_to(&mut c.stream);
                    }
                }
            }
        }

        if disconnected {
            self.client = None;
            self.render_fallback();
        }
    }

    fn render_fallback(&mut self) {
        let logical = self.fallback.render_rgba();
        if transform_frame(
            &logical,
            self.geometry.logical_width,
            self.geometry.logical_height,
            PixelFormat::Rgba8888,
            self.geometry.pixel_format,
            self.geometry.native_orientation,
            &mut self.fallback_phys_scratch,
        )
        .is_ok()
        {
            let frame = self.fallback_phys_scratch.clone();
            self.present_physical_frame(frame, None);
        }
    }

    fn present_physical_frame(&mut self, phys_pixels: Vec<u8>, dirty_rect: Option<[u32; 4]>) {
        self.cached_phys_frame = Some(phys_pixels);
        self.present_cached_with_dirty(dirty_rect);
    }

    fn re_present_cached(&mut self) {
        self.present_cached_with_dirty(None);
    }

    fn present_cached_with_dirty(&mut self, dirty_rect: Option<[u32; 4]>) {
        let Some(src) = self.cached_phys_frame.as_ref() else {
            return;
        };
        let (pw, ph) = self.geometry.physical_dimensions();
        let (dx, dy) = self.pixel_shift.current_offset();
        let (pdx, pdy) = logical_shift_to_physical(dx, dy, self.geometry.native_orientation);

        if apply_pixel_shift(src, pw, ph, pdx, pdy, &mut self.shifted_scratch).is_ok() {
            let effective_dirty = if pdx == 0 && pdy == 0 {
                dirty_rect
            } else {
                None
            };
            let _ = self.display.present_frame(FrameSlice {
                width: pw,
                height: ph,
                format: self.geometry.pixel_format,
                data: &self.shifted_scratch,
                dirty_rect: effective_dirty,
            });
            let _ = self.display.flush();
        }
    }

    fn read_power_state(&self) -> (f32, bool) {
        match &self.backlight {
            Some(bl) => (
                bl.brightness().unwrap_or(1.0),
                bl.is_blanked().unwrap_or(false),
            ),
            None => (1.0, false),
        }
    }
}

impl Drop for DaemonEngine {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.config.socket_path);
    }
}

const fn logical_shift_to_physical(dx: i32, dy: i32, rot: Orientation) -> (i32, i32) {
    match rot {
        Orientation::Deg0 => (dx, dy),
        Orientation::Deg90 => (-dy, dx),
        Orientation::Deg180 => (-dx, -dy),
        Orientation::Deg270 => (dy, -dx),
    }
}
