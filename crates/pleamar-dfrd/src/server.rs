//! Privileged Touch Bar bridge daemon event loop:
//! manages DRM/evdev/backlight/uinput backends, serves user-session IPC clients,
//! renders the fallback strip when disconnected, and enforces OLED burn-in protection.

use crate::fallback::FallbackStrip;
use pleamar_dfr_hal::{
    BacklightBackend, DisplayBackend, DisplayGeometry, FrameSlice, HalError, KeyAction, KeyCode,
    KeyEmitter, Orientation, PixelFormat, PixelShiftConfig, PixelShiftManager, TouchEvent,
    TouchInputBackend, TouchPhase, TouchbarVariant, UserConfig, apply_pixel_shift, transform_frame,
    transform_frame_to_vec,
};
use pleamar_dfr_hw::backlight::BacklightConfig;
use pleamar_dfr_hw::{
    HardwareState, KeyboardMonitor, OledPowerConfig, OledPowerManager, OledPowerState,
    RecoveryAction, RecoveryConfig, RecoverySupervisor, T2RecoveryConfig, T2RecoveryOutcome,
    VariantSource, detect_touchbar_variant_with_source, discover_primary_backlight_dir,
    read_backlight_level, recover_t2_touchbar, resolve_touchbar_variant_with_source,
};
use pleamar_dfr_ipc::IpcError;
use pleamar_dfr_ipc::protocol::{ClientMessage, DaemonMessage, FrameAccumulator, PROTOCOL_VERSION};
use std::collections::{HashSet, VecDeque};
use std::os::fd::AsRawFd;
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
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
    /// Keep OLED awake and wake on physical keyboard presses (including `KEY_FN`).
    pub wake_on_keyboard: bool,
    /// Keep OLED awake and wake on mouse/trackpad motion, scroll, or button/touch activity.
    pub wake_on_pointer: bool,
    /// Swallow the first tap that wakes a blanked OLED instead of forwarding it.
    pub suppress_wake_touch: bool,
    /// Minimum Touch Bar brightness floor (`0.05..=1.0`) under adaptive brightness.
    pub min_adaptive_brightness: f32,
    /// Optional primary laptop display sysfs backlight directory for adaptive brightness.
    pub primary_backlight_dir: Option<PathBuf>,
    /// Re-discover primary display backlight during recovery when `primary_backlight_dir` is `None`.
    pub auto_discover_primary_backlight: bool,
    /// Exponential backoff settings for hardware recovery and dormant boot retries.
    pub recovery: RecoveryConfig,
    /// Optional pure-Rust Intel T2 (`05ac:8302`) USB / `appletbdrm` recovery config.
    pub t2_recovery: Option<T2RecoveryConfig>,
    /// Override Touch Bar hardware variant (`None` = auto-detect from DMI/DT/DRM/geometry).
    pub touchbar_variant: Option<TouchbarVariant>,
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
            suppress_wake_touch: true,
            min_adaptive_brightness: 0.25,
            primary_backlight_dir: None,
            auto_discover_primary_backlight: false,
            recovery: RecoveryConfig::default(),
            t2_recovery: None,
            touchbar_variant: None,
            debug_touch: false,
        }
    }
}

const MAX_CLIENTS: usize = 8;

/// Core hardware bridge orchestrator running inside `pleamar-dfrd`.
pub struct DaemonEngine {
    config: DaemonConfig,
    base_user_config: UserConfig,
    geometry: DisplayGeometry,
    display: Box<dyn DisplayBackend>,
    touch: Box<dyn TouchInputBackend>,
    backlight: Option<Box<dyn BacklightBackend>>,
    keys: Box<dyn KeyEmitter>,
    listener: UnixListener,
    clients: Vec<ClientConn>,
    next_client_id: u64,
    active_client_id: Option<u64>,
    manual_brightness_override: bool,
    touchbar_variant: TouchbarVariant,
    variant_source: VariantSource,
    fallback: FallbackStrip,
    pixel_shift: PixelShiftManager,
    oled_power: OledPowerManager,
    recovery: RecoverySupervisor,
    sleep_rx: Option<mpsc::Receiver<bool>>,
    cached_phys_frame: Option<Arc<Vec<u8>>>,
    shifted_scratch: Vec<u8>,
    fallback_phys_scratch: Vec<u8>,
    touch_buf: Vec<TouchEvent>,
    suppressed_touch_slots: HashSet<u32>,
    keyboard: Option<KeyboardMonitor>,
    last_keyboard_rescan: Instant,
    last_adaptive_check: Instant,
    last_backlight_reopen: Instant,
    last_primary_level: Option<f32>,
    force_usb_cycle_next: bool,
}

struct ClientConn {
    id: u64,
    peer_uid: u32,
    stream: UnixStream,
    rx_acc: FrameAccumulator,
    pending_rx: VecDeque<ClientMessage>,
    last_config: Option<UserConfig>,
    last_phys_frame: Option<Arc<Vec<u8>>>,
    last_dirty_rect: Option<[u32; 4]>,
    held_keys: HashSet<KeyCode>,
}

impl DaemonConfig {
    /// Applies sanitized [`UserConfig`] values onto this [`DaemonConfig`].
    pub fn apply_user_config(&mut self, user: &UserConfig) {
        self.oled_power = OledPowerConfig {
            dim_after: Duration::from_secs(user.oled.dim_after_secs),
            fade_duration: Duration::from_millis(user.oled.fade_duration_ms),
            blank_after: Duration::from_secs(user.oled.blank_after_secs),
            dim_brightness: user.oled.dim_brightness,
            active_brightness: user.oled.active_brightness,
        };
        self.adaptive_brightness = user.oled.adaptive_brightness;
        self.min_adaptive_brightness = user.oled.min_adaptive_brightness;
        self.wake_on_keyboard = user.oled.wake_on_keyboard;
        self.wake_on_pointer = user.oled.wake_on_pointer;
        self.suppress_wake_touch = user.oled.suppress_wake_touch;
        self.pixel_shift = PixelShiftConfig {
            enabled: user.pixel_shift.enabled,
            max_shift_x: user.pixel_shift.max_shift_x_px,
            max_shift_y: user.pixel_shift.max_shift_y_px,
            step_interval: Duration::from_secs(user.pixel_shift.step_interval_secs),
        };
    }

    /// Extracts the user-configurable slice as a [`UserConfig`].
    #[must_use]
    pub fn to_user_config(&self) -> UserConfig {
        use pleamar_dfr_hal::{OledSettings, PixelShiftSettings};
        UserConfig {
            oled: OledSettings {
                dim_after_secs: self.oled_power.dim_after.as_secs(),
                blank_after_secs: self.oled_power.blank_after.as_secs(),
                fade_duration_ms: self.oled_power.fade_duration.as_millis() as u64,
                dim_brightness: self.oled_power.dim_brightness,
                active_brightness: self.oled_power.active_brightness,
                adaptive_brightness: self.adaptive_brightness,
                min_adaptive_brightness: self.min_adaptive_brightness,
                wake_on_keyboard: self.wake_on_keyboard,
                wake_on_pointer: self.wake_on_pointer,
                suppress_wake_touch: self.suppress_wake_touch,
            },
            pixel_shift: PixelShiftSettings {
                enabled: self.pixel_shift.enabled,
                max_shift_x_px: self.pixel_shift.max_shift_x,
                max_shift_y_px: self.pixel_shift.max_shift_y,
                step_interval_secs: self.pixel_shift.step_interval.as_secs(),
            },
        }
    }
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
        let backends_ready = display.is_active() && touch.is_active();
        let (touchbar_variant, variant_source) = resolve_touchbar_variant_with_source(
            config.touchbar_variant,
            detect_touchbar_variant_with_source(),
            display.driver_name(),
            touch.product_id(),
            geometry,
        );
        if variant_source == VariantSource::GeometryFallback && backends_ready {
            eprintln!(
                "pleamar-dfrd: warning: Touch Bar variant fell back to geometry heuristic ({}); DMI/DT/USB IDs did not identify a known model",
                touchbar_variant.as_str()
            );
        }
        let now = Instant::now();
        let phys_len = geometry.physical_byte_len();
        let recovery = if backends_ready {
            RecoverySupervisor::new(config.recovery.clone())
        } else {
            RecoverySupervisor::new_recovering(config.recovery.clone(), now)
        };
        let base_user_config = config.to_user_config();
        let (inset_x, inset_y) = config.pixel_shift.safe_insets();
        let mut engine = Self {
            touchbar_variant,
            variant_source,
            fallback: FallbackStrip::with_esc_and_insets(
                geometry.logical_width,
                geometry.logical_height,
                !touchbar_variant.has_physical_esc(),
                inset_x,
                inset_y,
            ),
            pixel_shift: PixelShiftManager::new(config.pixel_shift.clone(), now),
            oled_power: OledPowerManager::new(config.oled_power.clone(), now),
            recovery,
            sleep_rx: None,
            config,
            base_user_config,
            geometry,
            display,
            touch,
            backlight,
            keys,
            listener,
            clients: Vec::new(),
            next_client_id: 1,
            active_client_id: None,
            manual_brightness_override: false,
            cached_phys_frame: None,
            shifted_scratch: vec![0u8; phys_len],
            fallback_phys_scratch: vec![0u8; phys_len],
            touch_buf: Vec::with_capacity(16),
            suppressed_touch_slots: HashSet::new(),
            keyboard: None,
            last_keyboard_rescan: now,
            last_adaptive_check: now,
            last_backlight_reopen: now,
            last_primary_level: None,
            force_usb_cycle_next: false,
        };
        if backends_ready {
            engine.sync_backlight_after_attach(now);
        }
        engine.render_fallback(now);
        Ok(engine)
    }

    /// Attaches a non-blocking read-only [`KeyboardMonitor`] for `Fn` layer and wake events.
    pub fn set_keyboard_monitor(&mut self, keyboard: KeyboardMonitor) {
        self.keyboard = Some(keyboard);
    }

    /// Attaches a receiver of `org.freedesktop.login1.Manager.PrepareForSleep` transitions.
    pub fn set_sleep_receiver(&mut self, rx: mpsc::Receiver<bool>) {
        self.sleep_rx = Some(rx);
    }

    /// Returns the current [`HardwareState`] tracked by the recovery supervisor.
    #[must_use]
    pub fn hardware_state(&self) -> HardwareState {
        self.recovery.state()
    }

    /// Handles a system sleep (`sleeping = true`) or resume (`sleeping = false`) transition.
    pub fn on_prepare_for_sleep(&mut self, sleeping: bool, now: Instant) {
        if sleeping {
            println!("pleamar-dfrd · PrepareForSleep(true): releasing Touch Bar handles");
            self.release_all_client_keys();
            self.recovery.on_prepare_for_sleep(true, now);
            self.suppressed_touch_slots.clear();
            let _ = self.display.release_device();
            let _ = self.touch.release_device();
        } else {
            println!("pleamar-dfrd · PrepareForSleep(false): recovering Touch Bar handles");
            self.force_usb_cycle_next = false;
            if self.recovery.on_prepare_for_sleep(false, now) == RecoveryAction::ReacquireNow {
                self.attempt_recovery(now);
            }
        }
    }

    /// Returns the bound Unix socket path.
    #[must_use]
    pub fn socket_path(&self) -> &Path {
        &self.config.socket_path
    }

    /// Returns whether at least one user-session IPC client is currently connected.
    #[must_use]
    pub fn has_client(&self) -> bool {
        !self.clients.is_empty()
    }

    /// Returns the resolved Touch Bar hardware variant.
    #[must_use]
    pub fn touchbar_variant(&self) -> TouchbarVariant {
        self.touchbar_variant
    }

    /// Returns which signal determined [`Self::touchbar_variant`].
    #[must_use]
    pub fn variant_source(&self) -> VariantSource {
        self.variant_source
    }

    /// Returns whether the runtime detected (or was configured with) a physical Escape key.
    #[must_use]
    pub fn has_physical_esc(&self) -> bool {
        self.touchbar_variant.has_physical_esc()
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
        self.poll_sleep_events(now);
        self.accept_clients();
        if self.recovery.poll_recovery(now) == RecoveryAction::ReacquireNow {
            self.attempt_recovery(now);
        }
        self.poll_client_messages(now);

        if self.recovery.state() != HardwareState::Healthy {
            return;
        }

        self.poll_keyboard(now);
        self.poll_touch(now);
        if self.recovery.state() != HardwareState::Healthy {
            return;
        }

        self.poll_dormant_backlight(now);
        self.poll_adaptive_brightness(now);

        if self.pixel_shift.tick(now).is_some() {
            self.re_present_cached(now);
        }
        if let Some(bl) = self.backlight.as_deref_mut()
            && bl.is_active()
        {
            let _ = self.oled_power.tick(now, bl);
        }
    }

    fn poll_sleep_events(&mut self, now: Instant) {
        let mut transitions = Vec::new();
        if let Some(rx) = self.sleep_rx.as_ref() {
            while let Ok(sleeping) = rx.try_recv() {
                transitions.push(sleeping);
            }
        }
        for sleeping in transitions {
            self.on_prepare_for_sleep(sleeping, now);
        }
    }

    fn poll_dormant_backlight(&mut self, now: Instant) {
        let Some(bl) = self.backlight.as_deref_mut() else {
            return;
        };
        if bl.is_active()
            || now.saturating_duration_since(self.last_backlight_reopen) < Duration::from_secs(1)
        {
            return;
        }
        self.last_backlight_reopen = now;
        if bl.reopen().is_ok() {
            println!("pleamar-dfrd · backlight node attached");
            self.sync_backlight_after_attach(now);
        }
    }

    fn handle_hardware_disconnect(&mut self, now: Instant) {
        self.release_all_client_keys();
        let err = HalError::Disconnected("Touch Bar device disconnected".into());
        let action = self.recovery.on_hal_error(&err, now);
        self.suppressed_touch_slots.clear();
        let _ = self.display.release_device();
        let _ = self.touch.release_device();
        if action == RecoveryAction::ReacquireNow {
            self.attempt_recovery(now);
        }
    }

    fn attempt_recovery(&mut self, now: Instant) {
        if let Some(t2_cfg) = self.config.t2_recovery.as_ref()
            && (!self.display.is_active() || !self.touch.is_active())
        {
            match recover_t2_touchbar(t2_cfg, self.force_usb_cycle_next) {
                Ok(T2RecoveryOutcome::Recovered {
                    device_name,
                    previous_config,
                    cycled_config,
                    bound_driver,
                }) => {
                    println!(
                        "pleamar-dfrd · t2 usb recovery {device_name} (prev_cfg={previous_config:?}, cycled={cycled_config}, bound={bound_driver})"
                    );
                }
                Ok(T2RecoveryOutcome::NotPresent | T2RecoveryOutcome::AlreadyBound { .. }) => {}
                Err(err) => {
                    eprintln!("pleamar-dfrd: t2 usb recovery failed: {err}");
                }
            }
        }

        if !self.display.is_active()
            && let Err(err) = self.display.reacquire()
        {
            eprintln!("pleamar-dfrd: DRM reacquire pending ({err})");
            self.force_usb_cycle_next = true;
            let _ = self.recovery.mark_attempt_failed(now);
            return;
        }

        let new_geom = self.display.geometry();
        let geom_changed = new_geom != self.geometry;
        if geom_changed {
            self.geometry = new_geom;
            let phys_len = new_geom.physical_byte_len();
            self.shifted_scratch.resize(phys_len, 0);
            self.fallback_phys_scratch.resize(phys_len, 0);
            self.touch.set_display_geometry(new_geom);
            self.cached_phys_frame = None;
            self.release_all_client_keys();
            self.clients.clear();
            self.active_client_id = None;
        }

        if !self.touch.is_active()
            && let Err(err) = self.touch.reopen()
        {
            eprintln!("pleamar-dfrd: evdev reopen pending ({err})");
            self.force_usb_cycle_next = true;
            let _ = self.recovery.mark_attempt_failed(now);
            return;
        }

        let (new_variant, new_source) = resolve_touchbar_variant_with_source(
            self.config.touchbar_variant,
            detect_touchbar_variant_with_source(),
            self.display.driver_name(),
            self.touch.product_id(),
            new_geom,
        );
        self.variant_source = new_source;
        let variant_changed = new_variant != self.touchbar_variant;
        if variant_changed {
            self.touchbar_variant = new_variant;
            self.release_all_client_keys();
            self.clients.clear();
            self.active_client_id = None;
        }
        if geom_changed || variant_changed {
            let (inset_x, inset_y) = self.config.pixel_shift.safe_insets();
            self.fallback = FallbackStrip::with_esc_and_insets(
                new_geom.logical_width,
                new_geom.logical_height,
                !new_variant.has_physical_esc(),
                inset_x,
                inset_y,
            );
        }
        if new_source == VariantSource::GeometryFallback {
            eprintln!(
                "pleamar-dfrd: warning: Touch Bar variant fell back to geometry heuristic ({}); DMI/DT/USB IDs did not identify a known model",
                new_variant.as_str()
            );
        }

        if let Some(bl) = self.backlight.as_deref_mut() {
            let _ = bl.reopen();
        }
        if self.config.auto_discover_primary_backlight
            && self.config.primary_backlight_dir.is_none()
        {
            self.config.primary_backlight_dir =
                discover_primary_backlight_dir(&BacklightConfig::default());
        }
        if let Some(kbd) = self.keyboard.as_mut() {
            for (path, name) in kbd.rescan() {
                println!("pleamar-dfrd · input {} ({:?})", path.display(), name);
            }
            let held = kbd.is_fn_held();
            self.broadcast_fn_state(held, now);
        }

        self.recovery.mark_recovered();
        self.force_usb_cycle_next = false;
        self.sync_backlight_after_attach(now);
        if self.cached_phys_frame.is_some() {
            self.re_present_cached(now);
        } else {
            self.render_fallback(now);
        }
        println!(
            "pleamar-dfrd · Touch Bar hardware active ({}x{}, {}°)",
            self.geometry.logical_width,
            self.geometry.logical_height,
            self.geometry.native_orientation.degrees(),
        );
    }

    fn sync_backlight_after_attach(&mut self, now: Instant) {
        if let Some(bl) = self.backlight.as_deref_mut()
            && bl.is_active()
        {
            let _ = bl.set_blanked(false);
            let _ = self
                .oled_power
                .update_config(self.config.oled_power.clone(), false, now, bl);
            let _ = self.oled_power.note_activity(now, bl);
            let _ = bl.set_brightness(self.config.oled_power.active_brightness);
        }
        self.refresh_adaptive_brightness(now);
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
            self.broadcast_fn_state(held, now);
        }
    }

    fn broadcast_fn_state(&mut self, held: bool, now: Instant) {
        if self.clients.is_empty() {
            return;
        }
        let last_idx = self.clients.len() - 1;
        let mut failed = Vec::with_capacity(self.clients.len());
        for conn in &mut self.clients {
            failed.push(
                DaemonMessage::FnState(held)
                    .write_to(&mut conn.stream)
                    .is_err(),
            );
        }
        if !failed.iter().any(|&f| f) {
            return;
        }
        let active_dropped = failed[last_idx];
        let mut released_keys = Vec::new();
        let mut idx = 0usize;
        self.clients.retain_mut(|conn| {
            let keep = !failed[idx];
            if !keep {
                released_keys.extend(conn.held_keys.drain());
            }
            idx += 1;
            keep
        });
        for key in released_keys {
            let _ = self.keys.emit_key(key, KeyAction::Release);
        }
        if active_dropped {
            self.sync_after_active_client_change(now);
        }
    }

    fn refresh_adaptive_brightness(&mut self, now: Instant) {
        if !self.config.adaptive_brightness {
            return;
        }
        self.last_primary_level = None;
        self.last_adaptive_check = now;
        self.apply_adaptive_brightness_now();
    }

    fn poll_adaptive_brightness(&mut self, now: Instant) {
        if !self.config.adaptive_brightness {
            return;
        }
        if now.saturating_duration_since(self.last_adaptive_check) < Duration::from_millis(500) {
            return;
        }
        self.last_adaptive_check = now;
        self.apply_adaptive_brightness_now();
    }

    fn apply_adaptive_brightness_now(&mut self) {
        if self.config.primary_backlight_dir.is_none()
            && self.config.auto_discover_primary_backlight
        {
            self.config.primary_backlight_dir =
                discover_primary_backlight_dir(&BacklightConfig::default());
        }
        let Some(dir) = self.config.primary_backlight_dir.as_deref() else {
            return;
        };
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
        let ceiling = self.config.oled_power.active_brightness.clamp(0.05, 1.0);
        let floor = self
            .config
            .min_adaptive_brightness
            .clamp(0.05, 1.0)
            .min(ceiling);
        let scaled = if self
            .backlight
            .as_deref()
            .and_then(|bl| bl.steps())
            .is_some_and(|steps| steps <= 4)
        {
            // Coarse panels like hid_appletb_bl (0=off, 1=dim, 2=active) should stay at full
            // configured ceiling when active unless the primary display is nearly off.
            if primary > 0.05 { ceiling } else { floor }
        } else {
            (floor + (ceiling - floor) * primary).clamp(floor, ceiling)
        };
        if let Some(bl) = self.backlight.as_deref_mut() {
            let _ = self.oled_power.set_active_brightness(scaled, bl);
        }
    }

    fn accept_clients(&mut self) {
        loop {
            match self.listener.accept() {
                Ok((mut stream, _)) => {
                    let Some(peer_uid) = query_peer_uid(&stream) else {
                        eprintln!("pleamar-dfrd: rejecting IPC client (failed SO_PEERCRED)");
                        continue;
                    };
                    let active_owner = self
                        .clients
                        .last()
                        .map(|c| c.peer_uid)
                        .filter(|&uid| uid != 0);
                    if !is_peer_uid_authorized(peer_uid, active_owner) {
                        eprintln!(
                            "pleamar-dfrd: rejecting unauthorized IPC client from uid {peer_uid}"
                        );
                        continue;
                    }
                    let _ = stream.set_write_timeout(Some(Duration::from_millis(250)));
                    let (brightness, blanked) = self.read_power_state();
                    let hello = DaemonMessage::Hello {
                        version: PROTOCOL_VERSION,
                        geometry: self.geometry,
                        brightness,
                        blanked,
                        variant: self.touchbar_variant,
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
                    let _ = stream.set_write_timeout(None);
                    if stream.set_nonblocking(true).is_err() {
                        continue;
                    }
                    if self.clients.len() >= MAX_CLIENTS {
                        let evicted = self.clients.remove(0);
                        for key in evicted.held_keys {
                            let _ = self.keys.emit_key(key, KeyAction::Release);
                        }
                    }
                    let id = self.next_client_id;
                    self.next_client_id = self.next_client_id.saturating_add(1);
                    self.clients.push(ClientConn {
                        id,
                        peer_uid,
                        stream,
                        rx_acc: FrameAccumulator::new(),
                        pending_rx: VecDeque::new(),
                        last_config: None,
                        last_phys_frame: None,
                        last_dirty_rect: None,
                        held_keys: HashSet::new(),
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
            if matches!(err, HalError::Disconnected(_)) {
                self.handle_hardware_disconnect(now);
            }
            return;
        }
        if self.touch_buf.is_empty() {
            return;
        }

        let was_blanked = self.oled_power.state() == OledPowerState::Blanked;
        if let Some(bl) = self.backlight.as_deref_mut()
            && bl.is_active()
        {
            let _ = self.oled_power.note_activity(now, bl);
        }

        let mut fallback_dirty = false;
        let mut active_dropped = false;
        let lw = self.geometry.logical_width;
        let lh = self.geometry.logical_height;

        for mut ev in self.touch_buf.drain(..) {
            let suppress = match ev.phase {
                TouchPhase::Down => {
                    if was_blanked && self.config.suppress_wake_touch {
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
                    !self.clients.is_empty()
                );
            }

            if let Some(conn) = self.clients.last_mut() {
                let mut drop_client = false;
                if let Err(err) = DaemonMessage::Touch(ev).write_to(&mut conn.stream)
                    && matches!(err, IpcError::Disconnected | IpcError::Io(_))
                {
                    drop_client = true;
                }
                if drop_client {
                    if let Some(removed) = self.clients.pop() {
                        for key in removed.held_keys {
                            let _ = self.keys.emit_key(key, KeyAction::Release);
                        }
                    }
                    active_dropped = true;
                }
            } else {
                fallback_dirty |=
                    self.fallback
                        .handle_touch(ev, &mut *self.keys, self.backlight.as_deref_mut());
            }
        }

        if active_dropped {
            self.sync_after_active_client_change(now);
        } else if self.clients.is_empty() && fallback_dirty {
            self.render_fallback(now);
        }
    }

    fn poll_client_messages(&mut self, now: Instant) {
        if self.clients.is_empty() {
            return;
        }
        let last_idx = self.clients.len() - 1;
        let prev_active_id = self.active_client_id;
        let mut disconnected = vec![false; self.clients.len()];
        let mut snapshot_only = vec![false; self.clients.len()];
        let mut frame_updated = vec![false; self.clients.len()];

        for idx in 0..self.clients.len() {
            let is_active = idx == last_idx;
            let msgs: Vec<ClientMessage> = {
                let conn = &mut self.clients[idx];
                match conn.rx_acc.feed_nonblocking(&mut conn.stream) {
                    Ok(_) => loop {
                        match conn.rx_acc.pop_client_message() {
                            Ok(Some(msg)) => conn.pending_rx.push_back(msg),
                            Ok(None) => break,
                            Err(_) => {
                                disconnected[idx] = true;
                                break;
                            }
                        }
                    },
                    Err(IpcError::Disconnected | IpcError::Protocol(_)) => {
                        disconnected[idx] = true;
                    }
                    Err(IpcError::Io(_)) => {}
                }
                conn.pending_rx.drain(..).collect()
            };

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
                        let expected_bytes = self.geometry.physical_byte_len();
                        if (width, height) == expected
                            && format == self.geometry.pixel_format
                            && pixels.len() == expected_bytes
                        {
                            let frame = Arc::new(pixels);
                            self.clients[idx].last_phys_frame = Some(Arc::clone(&frame));
                            self.clients[idx].last_dirty_rect = dirty_rect;
                            frame_updated[idx] = true;
                            if is_active {
                                let cid = self.clients[idx].id;
                                if self.active_client_id != Some(cid) {
                                    self.release_other_client_keys(cid);
                                    self.active_client_id = Some(cid);
                                }
                                self.present_physical_frame(frame, dirty_rect, now);
                            }
                        }
                    }
                    ClientMessage::EmitKey { key, action } => {
                        if is_active {
                            let cid = self.clients[idx].id;
                            if self.active_client_id != Some(cid) {
                                self.release_other_client_keys(cid);
                                self.active_client_id = Some(cid);
                            }
                            match action {
                                KeyAction::Press => {
                                    self.clients[idx].held_keys.insert(key);
                                }
                                KeyAction::Release | KeyAction::Tap => {
                                    self.clients[idx].held_keys.remove(&key);
                                }
                            }
                            if let Some(bl) = self.backlight.as_deref_mut() {
                                let _ = self.oled_power.note_activity(now, bl);
                            }
                            let _ = self.keys.emit_key(key, action);
                        }
                    }
                    ClientMessage::SetBrightness(level) => {
                        if is_active {
                            let cid = self.clients[idx].id;
                            if self.active_client_id != Some(cid) {
                                self.release_other_client_keys(cid);
                                self.active_client_id = Some(cid);
                            }
                            if let Some(bl) = self.backlight.as_deref_mut()
                                && self.oled_power.set_active_brightness(level, bl).is_ok()
                            {
                                self.manual_brightness_override = true;
                            }
                        }
                    }
                    ClientMessage::SetBlanked(blanked) => {
                        if is_active {
                            let cid = self.clients[idx].id;
                            if self.active_client_id != Some(cid) {
                                self.release_other_client_keys(cid);
                                self.active_client_id = Some(cid);
                            }
                            if let Some(bl) = self.backlight.as_deref_mut() {
                                let _ = self.oled_power.set_blanked(blanked, now, bl);
                            }
                        }
                    }
                    ClientMessage::ApplyConfig(cfg) => {
                        self.clients[idx].last_config = Some(cfg.clone());
                        if is_active {
                            let cid = self.clients[idx].id;
                            if self.active_client_id != Some(cid) {
                                self.release_other_client_keys(cid);
                                self.active_client_id = Some(cid);
                            }
                            self.apply_user_config(&cfg, now);
                        }
                    }
                    ClientMessage::Ping => {
                        let _ = DaemonMessage::Pong.write_to(&mut self.clients[idx].stream);
                    }
                    ClientMessage::RequestSnapshot => {
                        if let Ok((width, height, pixels)) = self.capture_logical_rgba() {
                            let stream = &mut self.clients[idx].stream;
                            let _ = stream.set_nonblocking(false);
                            let _ = stream.set_write_timeout(Some(Duration::from_millis(250)));
                            let _ = DaemonMessage::Snapshot {
                                width,
                                height,
                                pixels,
                            }
                            .write_to(stream);
                        }
                        snapshot_only[idx] = true;
                    }
                }
            }
        }

        let any_removed = disconnected.iter().any(|&d| d) || snapshot_only.iter().any(|&s| s);
        if any_removed {
            let any_non_snapshot_disconnected =
                (0..self.clients.len()).any(|i| disconnected[i] && !snapshot_only[i]);
            let active_was_snapshot = snapshot_only[last_idx];
            let mut released_keys = Vec::new();
            let mut idx = 0;
            let mut last_updated = false;
            self.clients.retain_mut(|conn| {
                let keep = !disconnected[idx] && !snapshot_only[idx];
                if keep {
                    last_updated = frame_updated[idx];
                } else {
                    released_keys.extend(conn.held_keys.drain());
                }
                idx += 1;
                keep
            });
            for key in released_keys {
                let _ = self.keys.emit_key(key, KeyAction::Release);
            }
            let new_last_id = self.clients.last().map(|c| c.id);
            let active_changed = prev_active_id.is_some() && new_last_id != prev_active_id;
            let became_empty = self.clients.is_empty() && any_non_snapshot_disconnected;
            if active_changed || became_empty {
                self.sync_after_active_client_change(now);
            } else if active_was_snapshot
                && last_updated
                && let Some((Some(frame), dirty, cid)) = self
                    .clients
                    .last()
                    .map(|c| (c.last_phys_frame.clone(), c.last_dirty_rect, c.id))
            {
                self.active_client_id = Some(cid);
                self.present_physical_frame(frame, dirty, now);
            }
        }
    }

    fn release_all_client_keys(&mut self) {
        let mut to_release = Vec::new();
        for conn in &mut self.clients {
            to_release.extend(conn.held_keys.drain());
        }
        for key in to_release {
            let _ = self.keys.emit_key(key, KeyAction::Release);
        }
    }

    fn release_other_client_keys(&mut self, active_id: u64) {
        let mut to_release = Vec::new();
        for conn in &mut self.clients {
            if conn.id != active_id {
                to_release.extend(conn.held_keys.drain());
            }
        }
        for key in to_release {
            let _ = self.keys.emit_key(key, KeyAction::Release);
        }
    }

    fn sync_after_active_client_change(&mut self, now: Instant) {
        let fn_held = self.keyboard.as_ref().map(KeyboardMonitor::is_fn_held);

        while !self.clients.is_empty() {
            let (cid, cfg, frame, dirty) = {
                let conn = self.clients.last().expect("non-empty clients");
                (
                    conn.id,
                    conn.last_config
                        .clone()
                        .unwrap_or_else(|| self.base_user_config.clone()),
                    conn.last_phys_frame.clone(),
                    conn.last_dirty_rect,
                )
            };
            self.active_client_id = Some(cid);
            self.apply_user_config(&cfg, now);
            let (brightness, blanked) = self.read_power_state();

            let conn = self.clients.last_mut().expect("non-empty clients");
            if let Some(held) = fn_held
                && DaemonMessage::FnState(held)
                    .write_to(&mut conn.stream)
                    .is_err()
            {
                if let Some(removed) = self.clients.pop() {
                    for key in removed.held_keys {
                        let _ = self.keys.emit_key(key, KeyAction::Release);
                    }
                }
                continue;
            }
            let power = DaemonMessage::PowerState {
                brightness,
                blanked,
            };
            if power.write_to(&mut conn.stream).is_err() {
                if let Some(removed) = self.clients.pop() {
                    for key in removed.held_keys {
                        let _ = self.keys.emit_key(key, KeyAction::Release);
                    }
                }
                continue;
            }

            if let Some(frame) = frame {
                self.present_physical_frame(frame, dirty, now);
            } else {
                self.render_fallback(now);
            }
            return;
        }

        self.active_client_id = None;
        let base = self.base_user_config.clone();
        self.apply_user_config(&base, now);
        self.render_fallback(now);
    }

    /// Validates, clamps, and applies a [`UserConfig`] snapshot dynamically.
    pub fn apply_user_config(&mut self, raw: &UserConfig, now: Instant) {
        let (sanitized, warnings) = raw.sanitized();
        if sanitized == self.config.to_user_config() && !self.manual_brightness_override {
            return;
        }
        self.manual_brightness_override = false;
        for w in warnings {
            eprintln!("pleamar-dfrd: config warning: {w}");
        }

        let prev_adaptive = self.config.adaptive_brightness;
        let prev_pixel_shift = self.config.pixel_shift.clone();
        self.config.apply_user_config(&sanitized);

        if let Some(kbd) = self.keyboard.as_mut() {
            for (path, name) in kbd.set_watch_pointer(self.config.wake_on_pointer) {
                println!("pleamar-dfrd · input {} ({:?})", path.display(), name);
            }
        }

        if self.config.pixel_shift != prev_pixel_shift {
            let prev_offset = self.pixel_shift.current_offset();
            self.pixel_shift = PixelShiftManager::new(self.config.pixel_shift.clone(), now);
            let (inset_x, inset_y) = self.config.pixel_shift.safe_insets();
            let insets_changed = self.fallback.set_safe_insets(inset_x, inset_y);
            if self.clients.is_empty()
                && (insets_changed || self.pixel_shift.current_offset() != prev_offset)
            {
                self.render_fallback(now);
            } else if self.pixel_shift.current_offset() != prev_offset {
                self.re_present_cached(now);
            }
        }

        let preserve_adaptive = prev_adaptive && self.config.adaptive_brightness;
        if let Some(bl) = self.backlight.as_deref_mut()
            && bl.is_active()
        {
            let _ = self.oled_power.update_config(
                self.config.oled_power.clone(),
                preserve_adaptive,
                now,
                bl,
            );
        }

        if self.config.adaptive_brightness {
            self.refresh_adaptive_brightness(now);
        }
    }

    fn capture_logical_rgba(&self) -> std::result::Result<(u32, u32, Vec<u8>), String> {
        if let Some(phys) = self.cached_phys_frame.as_ref() {
            let (pw, ph) = self.geometry.physical_dimensions();
            return transform_frame_to_vec(
                phys,
                pw,
                ph,
                self.geometry.pixel_format,
                PixelFormat::Rgba8888,
                self.geometry.native_orientation.inverse(),
            )
            .map_err(|e| e.to_string());
        }
        Ok((
            self.geometry.logical_width,
            self.geometry.logical_height,
            self.fallback.render_rgba(),
        ))
    }

    fn render_fallback(&mut self, now: Instant) {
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
            let frame = Arc::new(self.fallback_phys_scratch.clone());
            self.present_physical_frame(frame, None, now);
        }
    }

    fn present_physical_frame(
        &mut self,
        phys_pixels: Arc<Vec<u8>>,
        dirty_rect: Option<[u32; 4]>,
        now: Instant,
    ) {
        self.cached_phys_frame = Some(phys_pixels);
        self.present_cached_with_dirty(dirty_rect, now);
    }

    fn re_present_cached(&mut self, now: Instant) {
        self.present_cached_with_dirty(None, now);
    }

    fn present_cached_with_dirty(&mut self, dirty_rect: Option<[u32; 4]>, now: Instant) {
        if self.recovery.state() != HardwareState::Healthy {
            return;
        }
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
            match self.display.present_frame(FrameSlice {
                width: pw,
                height: ph,
                format: self.geometry.pixel_format,
                data: &self.shifted_scratch,
                dirty_rect: effective_dirty,
            }) {
                Ok(()) => {
                    let _ = self.display.flush();
                }
                Err(err) => {
                    eprintln!("pleamar-dfrd: display present error: {err}");
                    if matches!(err, HalError::Disconnected(_)) {
                        self.handle_hardware_disconnect(now);
                    }
                }
            }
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
        self.release_all_client_keys();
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

fn query_peer_uid(stream: &UnixStream) -> Option<u32> {
    let mut cred = libc::ucred {
        pid: 0,
        uid: 0,
        gid: 0,
    };
    let mut len = std::mem::size_of::<libc::ucred>() as libc::socklen_t;
    let rc = unsafe {
        libc::getsockopt(
            stream.as_raw_fd(),
            libc::SOL_SOCKET,
            libc::SO_PEERCRED,
            (&raw mut cred).cast::<libc::c_void>(),
            &raw mut len,
        )
    };
    if rc == 0 && len as usize == std::mem::size_of::<libc::ucred>() {
        Some(cred.uid)
    } else {
        None
    }
}

fn is_peer_uid_authorized(peer_uid: u32, active_owner_uid: Option<u32>) -> bool {
    let daemon_euid = unsafe { libc::geteuid() };
    let sudo_uid = std::env::var("SUDO_UID")
        .ok()
        .and_then(|s| s.trim().parse::<u32>().ok());
    is_peer_uid_authorized_in(
        peer_uid,
        daemon_euid,
        sudo_uid,
        active_owner_uid,
        Path::new("/run/systemd/seats/seat0"),
        Path::new("/run/systemd/sessions"),
    )
}

/// Evaluates whether `peer_uid` is authorized to connect to `pleamar-dfrd`'s IPC socket.
#[must_use]
pub fn is_peer_uid_authorized_in(
    peer_uid: u32,
    daemon_euid: u32,
    sudo_uid: Option<u32>,
    active_owner_uid: Option<u32>,
    systemd_seat0_path: &Path,
    systemd_sessions_dir: &Path,
) -> bool {
    if peer_uid == 0 || peer_uid == daemon_euid {
        return true;
    }
    if daemon_euid != 0 {
        return false;
    }
    if sudo_uid == Some(peer_uid) {
        return true;
    }
    if systemd_seat0_path.is_file() {
        if let Ok(seat_text) = std::fs::read_to_string(systemd_seat0_path) {
            for line in seat_text.lines() {
                if let Some(uid_str) = line.strip_prefix("ACTIVE_UID=")
                    && uid_str.trim().parse::<u32>().ok() == Some(peer_uid)
                {
                    return true;
                }
                if let Some(sess_id) = line.strip_prefix("ACTIVE=")
                    && session_matches_uid(&systemd_sessions_dir.join(sess_id.trim()), peer_uid)
                {
                    return true;
                }
            }
        }
        if let Ok(entries) = std::fs::read_dir(systemd_sessions_dir) {
            for entry in entries.flatten() {
                let p = entry.path();
                if p.is_file() && session_is_active_seat0_uid(&p, peer_uid) {
                    return true;
                }
            }
        }
        return false;
    }
    // Non-systemd fallback: reject system accounts (`< 1000` / `nobody` 65534)
    // and prevent cross-user hijacking when a non-root session already owns the bar.
    if peer_uid < 1000 || peer_uid == 65534 {
        return false;
    }
    active_owner_uid.is_none_or(|owner| owner == peer_uid)
}

fn session_matches_uid(session_path: &Path, target_uid: u32) -> bool {
    let Ok(text) = std::fs::read_to_string(session_path) else {
        return false;
    };
    text.lines().any(|line| {
        line.strip_prefix("UID=")
            .and_then(|v| v.trim().parse::<u32>().ok())
            == Some(target_uid)
    })
}

fn session_is_active_seat0_uid(session_path: &Path, target_uid: u32) -> bool {
    let Ok(text) = std::fs::read_to_string(session_path) else {
        return false;
    };
    let mut uid_ok = false;
    let mut seat_ok = false;
    let mut active_ok = false;
    for line in text.lines() {
        if let Some(v) = line.strip_prefix("UID=") {
            uid_ok = v.trim().parse::<u32>().ok() == Some(target_uid);
        } else if let Some(v) = line.strip_prefix("SEAT=") {
            seat_ok = v.trim() == "seat0";
        } else if let Some(v) = line.strip_prefix("STATE=") {
            active_ok = v.trim() == "active";
        }
    }
    uid_ok && seat_ok && active_ok
}
