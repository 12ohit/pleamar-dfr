//! Privileged Touch Bar bridge daemon event loop:
//! manages DRM/evdev/backlight/uinput backends, serves user-session IPC clients,
//! renders the fallback strip when disconnected, and enforces OLED burn-in protection.

use crate::fallback::FallbackStrip;
use crate::sleep::{SystemPowerEvent, read_acpi_lid_closed_in};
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
use std::collections::{HashMap, HashSet, VecDeque};
use std::os::fd::{AsRawFd, RawFd};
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
    /// Optional ACPI lid directory (e.g. `/proc/acpi/button/lid`) polled when logind D-Bus is absent.
    pub acpi_lid_root: Option<PathBuf>,
    /// Path to `systemd-logind` `seat0` state file for active-session authorization.
    pub seat0_path: PathBuf,
    /// Path to `systemd-logind` sessions directory.
    pub sessions_dir: PathBuf,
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
            acpi_lid_root: None,
            seat0_path: PathBuf::from("/run/systemd/seats/seat0"),
            sessions_dir: PathBuf::from("/run/systemd/sessions"),
            debug_touch: false,
        }
    }
}

const MAX_CLIENTS: usize = 8;

struct NoopBacklight {
    blanked: bool,
    brightness: f32,
}

impl BacklightBackend for NoopBacklight {
    fn brightness(&self) -> pleamar_dfr_hal::Result<f32> {
        Ok(self.brightness)
    }

    fn set_brightness(&mut self, level: f32) -> pleamar_dfr_hal::Result<()> {
        self.brightness = level;
        Ok(())
    }

    fn is_blanked(&self) -> pleamar_dfr_hal::Result<bool> {
        Ok(self.blanked)
    }

    fn set_blanked(&mut self, blanked: bool) -> pleamar_dfr_hal::Result<()> {
        self.blanked = blanked;
        Ok(())
    }
}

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
    power_rx: Option<mpsc::Receiver<SystemPowerEvent>>,
    power_connected: bool,
    lid_closed: bool,
    software_blanked: bool,
    cached_phys_frame: Option<Arc<Vec<u8>>>,
    black_phys_scratch: Vec<u8>,
    shifted_scratch: Vec<u8>,
    fallback_phys_scratch: Vec<u8>,
    touch_buf: Vec<TouchEvent>,
    suppressed_touch_slots: HashSet<u32>,
    keyboard: Option<KeyboardMonitor>,
    last_keyboard_rescan: Instant,
    last_adaptive_check: Instant,
    last_backlight_reopen: Instant,
    last_seat_check: Instant,
    last_lid_check: Instant,
    last_primary_level: Option<f32>,
    force_usb_cycle_next: bool,
}

struct ClientConn {
    id: u64,
    peer_uid: u32,
    promoted: bool,
    seat_authorized: bool,
    stream: UnixStream,
    rx_acc: FrameAccumulator,
    pending_rx: VecDeque<ClientMessage>,
    last_config: Option<UserConfig>,
    last_phys_frame: Option<Arc<Vec<u8>>>,
    last_dirty_rect: Option<[u32; 4]>,
    held_keys: HashSet<KeyCode>,
    active_touches: HashMap<u32, TouchEvent>,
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
        let black_phys_scratch = make_black_buffer(phys_len);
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
            power_rx: None,
            power_connected: false,
            lid_closed: false,
            software_blanked: false,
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
            black_phys_scratch,
            shifted_scratch: vec![0u8; phys_len],
            fallback_phys_scratch: vec![0u8; phys_len],
            touch_buf: Vec::with_capacity(16),
            suppressed_touch_slots: HashSet::new(),
            keyboard: None,
            last_keyboard_rescan: now,
            last_adaptive_check: now,
            last_backlight_reopen: now,
            last_seat_check: now,
            last_lid_check: now,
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

    /// Attaches a receiver of [`SystemPowerEvent`]s (`PrepareForSleep` with sleep-inhibitor
    /// ack + `LidClosed` updates).
    pub fn set_power_receiver(&mut self, rx: mpsc::Receiver<SystemPowerEvent>) {
        self.power_rx = Some(rx);
        self.power_connected = true;
    }

    /// Returns whether the laptop lid is currently reported closed.
    #[must_use]
    pub fn is_lid_closed(&self) -> bool {
        self.lid_closed
    }

    /// Returns the current [`HardwareState`] tracked by the recovery supervisor.
    #[must_use]
    pub fn hardware_state(&self) -> HardwareState {
        self.recovery.state()
    }

    /// Handles a laptop lid close (`closed = true`) or open (`closed = false`) transition.
    pub fn set_lid_closed(&mut self, closed: bool, now: Instant) {
        if self.lid_closed == closed {
            return;
        }
        self.lid_closed = closed;
        if closed {
            println!("pleamar-dfrd · lid closed: blanking Touch Bar OLED");
            self.cancel_all_client_touches();
            self.release_all_client_keys();
            self.suppressed_touch_slots.clear();
            self.force_oled_blank(now);
        } else {
            println!("pleamar-dfrd · lid opened: waking Touch Bar OLED");
            if self.recovery.state() == HardwareState::Healthy {
                self.sync_backlight_after_attach(now);
                self.re_present_cached(now);
            }
        }
    }

    /// Handles a system sleep (`sleeping = true`) or resume (`sleeping = false`) transition.
    pub fn on_prepare_for_sleep(&mut self, sleeping: bool, now: Instant) {
        if sleeping {
            println!(
                "pleamar-dfrd · PrepareForSleep(true): blanking OLED and releasing Touch Bar handles"
            );
            self.cancel_all_client_touches();
            self.release_all_client_keys();
            self.force_oled_blank(now);
            self.recovery.on_prepare_for_sleep(true, now);
            self.suppressed_touch_slots.clear();
            let _ = self.display.release_device();
            let _ = self.touch.release_device();
            if let Some(bl) = self.backlight.as_deref_mut() {
                let _ = bl.release_device();
            }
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
        self.run_with_wakeup(|| stop.load(Ordering::Acquire), &[]);
    }

    /// Runs the daemon event loop using `poll(2)` over all active hardware/IPC
    /// descriptors plus `extra_wake_fds`, waking only on I/O events or the next
    /// scheduled timer deadline until `should_stop()` returns `true`.
    pub fn run_with_wakeup<F>(&mut self, should_stop: F, extra_wake_fds: &[RawFd])
    where
        F: Fn() -> bool,
    {
        let mut poll_fds: Vec<libc::pollfd> = Vec::with_capacity(16);
        let mut kbd_fds: Vec<RawFd> = Vec::with_capacity(8);

        while !should_stop() {
            let now = Instant::now();
            self.step(now);
            if should_stop() {
                break;
            }

            poll_fds.clear();
            poll_fds.push(libc::pollfd {
                fd: self.listener.as_raw_fd(),
                events: libc::POLLIN,
                revents: 0,
            });
            for conn in &self.clients {
                poll_fds.push(libc::pollfd {
                    fd: conn.stream.as_raw_fd(),
                    events: libc::POLLIN,
                    revents: 0,
                });
            }
            if let Some(touch_fd) = self.touch.event_fd() {
                poll_fds.push(libc::pollfd {
                    fd: touch_fd,
                    events: libc::POLLIN,
                    revents: 0,
                });
            }
            if let Some(kbd) = self.keyboard.as_ref() {
                kbd_fds.clear();
                kbd.poll_fds(&mut kbd_fds);
                for &fd in &kbd_fds {
                    poll_fds.push(libc::pollfd {
                        fd,
                        events: libc::POLLIN,
                        revents: 0,
                    });
                }
            }
            let extra_start = poll_fds.len();
            for &fd in extra_wake_fds {
                if fd >= 0 {
                    poll_fds.push(libc::pollfd {
                        fd,
                        events: libc::POLLIN,
                        revents: 0,
                    });
                }
            }

            let timeout_ms = match self.next_wait_duration(Instant::now()) {
                Some(dur) => dur.as_millis().min(i32::MAX as u128) as i32,
                None => -1,
            };
            let rc = unsafe {
                libc::poll(
                    poll_fds.as_mut_ptr(),
                    poll_fds.len() as libc::nfds_t,
                    timeout_ms,
                )
            };
            if rc > 0 {
                for pfd in &poll_fds[extra_start..] {
                    if (pfd.revents & libc::POLLIN) != 0 {
                        drain_wake_fd(pfd.fd);
                    }
                }
            }
        }
    }

    fn next_wait_duration(&self, now: Instant) -> Option<Duration> {
        let mut min_wait: Option<Duration> = None;
        let mut consider = |d: Duration| {
            min_wait = Some(match min_wait {
                Some(cur) => cur.min(d),
                None => d,
            });
        };

        if !self.clients.is_empty()
            && unsafe { libc::geteuid() } == 0
            && self.config.seat0_path.is_file()
        {
            let elapsed = now.saturating_duration_since(self.last_seat_check);
            consider(Duration::from_millis(500).saturating_sub(elapsed));
        }

        if let Some(lid_root) = self.config.acpi_lid_root.as_deref()
            && lid_root.exists()
        {
            let interval = if self.power_connected {
                Duration::from_secs(5)
            } else {
                Duration::from_millis(500)
            };
            let elapsed = now.saturating_duration_since(self.last_lid_check);
            consider(interval.saturating_sub(elapsed));
        }

        match self.recovery.state() {
            HardwareState::Healthy => {}
            HardwareState::Recovering { next_retry, .. } => {
                consider(next_retry.saturating_duration_since(now));
                return min_wait;
            }
            HardwareState::Suspended | HardwareState::Failed => {
                return min_wait;
            }
        }

        if let Some(kbd) = self.keyboard.as_ref() {
            let interval = if kbd.needs_rescan() {
                Duration::from_millis(250)
            } else {
                Duration::from_secs(2)
            };
            let elapsed = now.saturating_duration_since(self.last_keyboard_rescan);
            consider(interval.saturating_sub(elapsed));
        }

        if self.backlight.as_deref().is_some_and(|b| !b.is_active()) {
            let elapsed = now.saturating_duration_since(self.last_backlight_reopen);
            consider(Duration::from_secs(1).saturating_sub(elapsed));
        }

        if !self.lid_closed {
            if self.config.adaptive_brightness && !self.is_effectively_blanked() {
                let elapsed = now.saturating_duration_since(self.last_adaptive_check);
                consider(Duration::from_millis(500).saturating_sub(elapsed));
            }
            if !self.is_effectively_blanked()
                && let Some(d) = self.pixel_shift.next_step_in(now)
            {
                consider(d);
            }
            if let Some(d) = self.oled_power.next_tick_in(now) {
                consider(d);
            }
        }

        min_wait
    }

    /// Executes a single non-blocking poll/dispatch tick (ideal for deterministic tests).
    pub fn step(&mut self, now: Instant) {
        self.poll_sleep_events(now);
        self.poll_acpi_lid(now);
        self.accept_clients();
        if self.recovery.poll_recovery(now) == RecoveryAction::ReacquireNow {
            self.attempt_recovery(now);
        }
        self.poll_client_messages(now);
        self.poll_seat_authorization(now);

        if self.recovery.state() != HardwareState::Healthy {
            return;
        }

        self.poll_keyboard(now);
        self.poll_touch(now);
        if self.recovery.state() != HardwareState::Healthy {
            return;
        }

        self.poll_dormant_backlight(now);
        if !self.lid_closed {
            self.poll_adaptive_brightness(now);

            if self.pixel_shift.tick(now).is_some() && !self.is_effectively_blanked() {
                self.re_present_cached(now);
            }
            self.tick_oled_power(now);
        }
    }

    fn poll_sleep_events(&mut self, now: Instant) {
        let mut legacy = Vec::new();
        if let Some(rx) = self.sleep_rx.as_ref() {
            while let Ok(sleeping) = rx.try_recv() {
                legacy.push(sleeping);
            }
        }
        for sleeping in legacy {
            self.on_prepare_for_sleep(sleeping, now);
        }

        let mut power_events = Vec::new();
        let mut power_disconnected = false;
        if let Some(rx) = self.power_rx.as_ref() {
            loop {
                match rx.try_recv() {
                    Ok(ev) => power_events.push(ev),
                    Err(mpsc::TryRecvError::Empty) => break,
                    Err(mpsc::TryRecvError::Disconnected) => {
                        power_disconnected = true;
                        break;
                    }
                }
            }
        }
        if power_disconnected {
            self.power_connected = false;
        }
        for ev in power_events {
            match ev {
                SystemPowerEvent::PrepareForSleep { sleeping, ack } => {
                    self.on_prepare_for_sleep(sleeping, now);
                    if let Some(tx) = ack {
                        let _ = tx.send(());
                    }
                }
                SystemPowerEvent::LidClosed(closed) => {
                    self.set_lid_closed(closed, now);
                }
            }
        }
    }

    fn poll_acpi_lid(&mut self, now: Instant) {
        let Some(lid_root) = self.config.acpi_lid_root.as_deref() else {
            return;
        };
        let interval = if self.power_connected {
            Duration::from_secs(5)
        } else {
            Duration::from_millis(500)
        };
        if now.saturating_duration_since(self.last_lid_check) < interval {
            return;
        }
        self.last_lid_check = now;
        if let Some(closed) = read_acpi_lid_closed_in(lid_root) {
            self.set_lid_closed(closed, now);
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
        self.cancel_all_client_touches();
        self.release_all_client_keys();
        let err = HalError::Disconnected("Touch Bar device disconnected".into());
        let action = self.recovery.on_hal_error(&err, now);
        self.suppressed_touch_slots.clear();
        let _ = self.display.release_device();
        let _ = self.touch.release_device();
        if let Some(bl) = self.backlight.as_deref_mut() {
            let _ = bl.release_device();
        }
        if action == RecoveryAction::ReacquireNow {
            self.attempt_recovery(now);
        }
    }

    fn attempt_recovery(&mut self, now: Instant) {
        if let Some(t2_cfg) = self.config.t2_recovery.as_ref()
            && (!self.display.is_active() || !self.touch.is_active())
        {
            // Never cycle USB configuration (0 -> 2) while DRM or backlight handles remain open,
            // as doing so tears down appletbdrm underneath active dumb-buffer mmaps.
            if self.force_usb_cycle_next {
                if self.display.is_active() {
                    let _ = self.display.release_device();
                }
                if self.touch.is_active() {
                    let _ = self.touch.release_device();
                }
                if let Some(bl) = self.backlight.as_deref_mut()
                    && bl.is_active()
                {
                    let _ = bl.release_device();
                }
            }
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
            self.black_phys_scratch = make_black_buffer(phys_len);
            self.shifted_scratch.resize(phys_len, 0);
            self.fallback_phys_scratch.resize(phys_len, 0);
            self.touch.set_display_geometry(new_geom);
            self.cached_phys_frame = None;
            self.cancel_all_client_touches();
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
            self.cancel_all_client_touches();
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
            self.last_backlight_reopen = now;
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
            let _ = kbd.sync_fn_from_kernel();
            let held = kbd.is_fn_held();
            self.broadcast_fn_state(held, now);
        }

        self.recovery.mark_recovered();
        self.force_usb_cycle_next = false;
        if self.lid_closed {
            self.force_oled_blank(now);
        } else {
            self.sync_backlight_after_attach(now);
            if self.cached_phys_frame.is_some() {
                self.re_present_cached(now);
            } else {
                self.render_fallback(now);
            }
        }
        println!(
            "pleamar-dfrd · Touch Bar hardware active ({}x{}, {}°)",
            self.geometry.logical_width,
            self.geometry.logical_height,
            self.geometry.native_orientation.degrees(),
        );
    }

    fn sync_backlight_after_attach(&mut self, now: Instant) {
        self.software_blanked = false;
        let adaptive_scaled = if self.config.adaptive_brightness {
            self.last_primary_level = None;
            self.compute_adaptive_brightness()
        } else {
            None
        };
        if let Some(bl) = self.backlight.as_deref_mut()
            && bl.is_active()
        {
            // Ensure hardware left blanked by a prior daemon instance is unblanked,
            // reset idle activity before updating config so `update_config` does not
            // flicker back to Blanked, and fold adaptive brightness in to avoid a 100% flash.
            let _ = bl.set_blanked(false);
            let _ = self.oled_power.note_activity(now, bl);
            let mut target_cfg = self.config.oled_power.clone();
            if let Some(scaled) = adaptive_scaled {
                target_cfg.active_brightness = scaled;
            }
            let _ = self.oled_power.update_config(target_cfg, false, now, bl);
        } else {
            let mut noop = NoopBacklight {
                blanked: self.oled_power.state() == OledPowerState::Blanked,
                brightness: self.config.oled_power.active_brightness,
            };
            let _ = self.oled_power.note_activity(now, &mut noop);
        }
        self.last_adaptive_check = now;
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
        let mut rescan_fn_changed = false;
        if rescan_due {
            self.last_keyboard_rescan = now;
            let prev_fn = kbd.is_fn_held();
            for (path, name) in kbd.rescan() {
                println!("pleamar-dfrd · keyboard {} ({:?})", path.display(), name);
            }
            rescan_fn_changed = kbd.is_fn_held() != prev_fn;
        }
        let activity = kbd.poll();
        let held_after = kbd.is_fn_held();
        let should_wake = (self.config.wake_on_keyboard && activity.any_key_activity)
            || (self.config.wake_on_pointer && activity.any_pointer_activity);
        if should_wake && !self.lid_closed {
            self.wake_oled_on_activity(now);
        }
        if let Some(held) = activity.fn_state_changed {
            if self.config.debug_touch {
                eprintln!("pleamar-dfrd · fn_held={held}");
            }
            self.broadcast_fn_state(held, now);
        } else if rescan_fn_changed {
            if self.config.debug_touch {
                eprintln!("pleamar-dfrd · fn_held={held_after} (resync)");
            }
            self.broadcast_fn_state(held_after, now);
        }
    }

    fn broadcast_fn_state(&mut self, held: bool, now: Instant) {
        if self.clients.is_empty() {
            return;
        }
        let prev_active_idx = self.active_client_idx();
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
        let active_dropped = prev_active_idx.is_some_and(|i| failed[i]);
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

    fn poll_adaptive_brightness(&mut self, now: Instant) {
        if !self.config.adaptive_brightness || self.is_effectively_blanked() {
            return;
        }
        if now.saturating_duration_since(self.last_adaptive_check) < Duration::from_millis(500) {
            return;
        }
        self.last_adaptive_check = now;
        self.apply_adaptive_brightness_now();
    }

    fn compute_adaptive_brightness(&mut self) -> Option<f32> {
        if self.config.primary_backlight_dir.is_none()
            && self.config.auto_discover_primary_backlight
        {
            self.config.primary_backlight_dir =
                discover_primary_backlight_dir(&BacklightConfig::default());
        }
        let dir = self.config.primary_backlight_dir.as_deref()?;
        let primary = read_backlight_level(dir)?;
        if self
            .last_primary_level
            .is_some_and(|prev| (prev - primary).abs() < 0.02)
        {
            return None;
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
        Some(scaled)
    }

    fn apply_adaptive_brightness_now(&mut self) {
        let Some(scaled) = self.compute_adaptive_brightness() else {
            return;
        };
        if let Some(bl) = self.backlight.as_deref_mut()
            && bl.is_active()
        {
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
                        .active_client_idx()
                        .map(|i| self.clients[i].peer_uid)
                        .filter(|&uid| uid != 0);
                    if !is_peer_uid_authorized_in(
                        peer_uid,
                        unsafe { libc::geteuid() },
                        std::env::var("SUDO_UID")
                            .ok()
                            .and_then(|s| s.trim().parse::<u32>().ok()),
                        active_owner,
                        &self.config.seat0_path,
                        &self.config.sessions_dir,
                    ) {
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
                        promoted: false,
                        seat_authorized: true,
                        stream,
                        rx_acc: FrameAccumulator::new(),
                        pending_rx: VecDeque::new(),
                        last_config: None,
                        last_phys_frame: None,
                        last_dirty_rect: None,
                        held_keys: HashSet::new(),
                        active_touches: HashMap::new(),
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

        if self.lid_closed {
            self.touch_buf.clear();
            return;
        }

        let was_blanked = self.is_effectively_blanked();
        self.wake_oled_on_activity(now);

        let mut fallback_dirty = false;
        let mut active_dropped = false;
        let lw = self.geometry.logical_width;
        let lh = self.geometry.logical_height;
        let mut events = std::mem::take(&mut self.touch_buf);

        for mut ev in events.drain(..) {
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

            let active_idx = self.active_client_idx();
            if self.config.debug_touch {
                eprintln!(
                    "pleamar-dfrd · touch slot={} {:?} xy=({:.1},{:.1}) norm=({:.3},{:.3}) client={}",
                    ev.slot,
                    ev.phase,
                    ev.x,
                    ev.y,
                    ev.norm_x,
                    ev.norm_y,
                    active_idx.is_some()
                );
            }

            if let Some(idx) = active_idx {
                let conn = &mut self.clients[idx];
                let mut drop_client = false;
                if let Err(err) = DaemonMessage::Touch(ev).write_to(&mut conn.stream)
                    && matches!(err, IpcError::Disconnected | IpcError::Io(_))
                {
                    drop_client = true;
                } else {
                    match ev.phase {
                        TouchPhase::Down | TouchPhase::Move => {
                            conn.active_touches.insert(ev.slot, ev);
                        }
                        TouchPhase::Up | TouchPhase::Cancel => {
                            conn.active_touches.remove(&ev.slot);
                        }
                    }
                }
                if drop_client {
                    let removed = self.clients.remove(idx);
                    for key in removed.held_keys {
                        let _ = self.keys.emit_key(key, KeyAction::Release);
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
        } else if self.active_client_idx().is_none() && fallback_dirty {
            self.render_fallback(now);
        }
        self.touch_buf = events;
    }

    fn poll_client_messages(&mut self, now: Instant) {
        if self.clients.is_empty() {
            return;
        }
        let prev_active_id = self.active_client_id;
        let mut disconnected = vec![false; self.clients.len()];
        let mut snapshot_only = vec![false; self.clients.len()];

        for idx in 0..self.clients.len() {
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
                let is_active = self.clients[idx].promoted
                    && self.clients[idx].seat_authorized
                    && self.clients[idx + 1..]
                        .iter()
                        .all(|c| !c.promoted || !c.seat_authorized);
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
                            self.clients[idx].promoted = true;
                            let become_active = self.clients[idx].seat_authorized
                                && self.clients[idx + 1..]
                                    .iter()
                                    .all(|c| !c.promoted || !c.seat_authorized);
                            let frame = Arc::new(pixels);
                            self.clients[idx].last_phys_frame = Some(Arc::clone(&frame));
                            self.clients[idx].last_dirty_rect = dirty_rect;
                            if become_active {
                                let cid = self.clients[idx].id;
                                if self.active_client_id != Some(cid) {
                                    self.cancel_other_client_touches(cid);
                                    self.release_other_client_keys(cid);
                                    self.active_client_id = Some(cid);
                                }
                                self.present_physical_frame(frame, dirty_rect, now);
                            }
                        }
                    }
                    ClientMessage::EmitKey { key, action } => {
                        self.clients[idx].promoted = true;
                        let become_active = self.clients[idx].seat_authorized
                            && self.clients[idx + 1..]
                                .iter()
                                .all(|c| !c.promoted || !c.seat_authorized);
                        if become_active || is_active {
                            let cid = self.clients[idx].id;
                            if self.active_client_id != Some(cid) {
                                self.cancel_other_client_touches(cid);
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
                            if !self.lid_closed {
                                self.wake_oled_on_activity(now);
                            }
                            let _ = self.keys.emit_key(key, action);
                        }
                    }
                    ClientMessage::SetBrightness(level) => {
                        self.clients[idx].promoted = true;
                        let become_active = self.clients[idx].seat_authorized
                            && self.clients[idx + 1..]
                                .iter()
                                .all(|c| !c.promoted || !c.seat_authorized);
                        if become_active || is_active {
                            let cid = self.clients[idx].id;
                            if self.active_client_id != Some(cid) {
                                self.cancel_other_client_touches(cid);
                                self.release_other_client_keys(cid);
                                self.active_client_id = Some(cid);
                            }
                            if let Some(bl) = self.backlight.as_deref_mut()
                                && bl.is_active()
                                && self.oled_power.set_active_brightness(level, bl).is_ok()
                            {
                                self.manual_brightness_override = true;
                            }
                        }
                    }
                    ClientMessage::SetBlanked(blanked) => {
                        self.clients[idx].promoted = true;
                        let become_active = self.clients[idx].seat_authorized
                            && self.clients[idx + 1..]
                                .iter()
                                .all(|c| !c.promoted || !c.seat_authorized);
                        if become_active || is_active {
                            let cid = self.clients[idx].id;
                            if self.active_client_id != Some(cid) {
                                self.cancel_other_client_touches(cid);
                                self.release_other_client_keys(cid);
                                self.active_client_id = Some(cid);
                            }
                            if blanked {
                                self.force_oled_blank(now);
                            } else if !self.lid_closed {
                                self.wake_oled_on_activity(now);
                            }
                        }
                    }
                    ClientMessage::ApplyConfig(cfg) => {
                        self.clients[idx].promoted = true;
                        self.clients[idx].last_config = Some(cfg.clone());
                        let become_active = self.clients[idx].seat_authorized
                            && self.clients[idx + 1..]
                                .iter()
                                .all(|c| !c.promoted || !c.seat_authorized);
                        if become_active || is_active {
                            let cid = self.clients[idx].id;
                            if self.active_client_id != Some(cid) {
                                self.cancel_other_client_touches(cid);
                                self.release_other_client_keys(cid);
                                self.active_client_id = Some(cid);
                            }
                            self.apply_user_config(&cfg, now);
                        }
                    }
                    ClientMessage::Ping => {
                        if DaemonMessage::Pong
                            .write_to(&mut self.clients[idx].stream)
                            .is_err()
                        {
                            disconnected[idx] = true;
                            break;
                        }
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
            let mut released_keys = Vec::new();
            let mut idx = 0;
            self.clients.retain_mut(|conn| {
                let keep = !disconnected[idx] && !snapshot_only[idx];
                if !keep {
                    released_keys.extend(conn.held_keys.drain());
                }
                idx += 1;
                keep
            });
            for key in released_keys {
                let _ = self.keys.emit_key(key, KeyAction::Release);
            }
            let new_active_id = self.active_client_idx().map(|i| self.clients[i].id);
            if new_active_id != prev_active_id {
                self.sync_after_active_client_change(now);
            }
        }
    }

    fn active_client_idx(&self) -> Option<usize> {
        self.clients
            .iter()
            .rposition(|c| c.promoted && c.seat_authorized)
    }

    /// Re-evaluates active `seat0` authorization across connected clients so VT switches
    /// or user switching suspend background sessions cleanly and restore `FallbackStrip`.
    pub fn enforce_seat_authorization(&mut self, daemon_euid: u32, now: Instant) {
        if self.clients.is_empty() || daemon_euid != 0 || !self.config.seat0_path.is_file() {
            return;
        }
        let sudo_uid = std::env::var("SUDO_UID")
            .ok()
            .and_then(|s| s.trim().parse::<u32>().ok());
        let mut changed = false;
        for conn in &mut self.clients {
            let allowed = is_peer_uid_authorized_in(
                conn.peer_uid,
                daemon_euid,
                sudo_uid,
                None,
                &self.config.seat0_path,
                &self.config.sessions_dir,
            );
            if conn.seat_authorized != allowed {
                conn.seat_authorized = allowed;
                changed = true;
            }
        }
        if !changed {
            return;
        }
        let next_active_id = self.active_client_idx().map(|i| self.clients[i].id);
        if next_active_id != self.active_client_id {
            if let Some(cid) = next_active_id {
                self.cancel_other_client_touches(cid);
                self.release_other_client_keys(cid);
            } else {
                self.cancel_all_client_touches();
                self.release_all_client_keys();
            }
            self.sync_after_active_client_change(now);
        }
    }

    fn poll_seat_authorization(&mut self, now: Instant) {
        if self.clients.is_empty()
            || now.saturating_duration_since(self.last_seat_check) < Duration::from_millis(500)
        {
            return;
        }
        self.last_seat_check = now;
        let daemon_euid = unsafe { libc::geteuid() };
        self.enforce_seat_authorization(daemon_euid, now);
    }

    fn cancel_all_client_touches(&mut self) {
        for conn in &mut self.clients {
            send_touch_cancels(conn);
        }
    }

    fn cancel_other_client_touches(&mut self, active_id: u64) {
        for conn in &mut self.clients {
            if conn.id != active_id {
                send_touch_cancels(conn);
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

        while let Some(idx) = self.active_client_idx() {
            let (cid, cfg, frame, dirty) = {
                let conn = &self.clients[idx];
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

            let conn = &mut self.clients[idx];
            if let Some(held) = fn_held
                && DaemonMessage::FnState(held)
                    .write_to(&mut conn.stream)
                    .is_err()
            {
                let removed = self.clients.remove(idx);
                for key in removed.held_keys {
                    let _ = self.keys.emit_key(key, KeyAction::Release);
                }
                continue;
            }
            let power = DaemonMessage::PowerState {
                brightness,
                blanked,
            };
            if power.write_to(&mut conn.stream).is_err() {
                let removed = self.clients.remove(idx);
                for key in removed.held_keys {
                    let _ = self.keys.emit_key(key, KeyAction::Release);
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
            if self.active_client_idx().is_none()
                && (insets_changed || self.pixel_shift.current_offset() != prev_offset)
            {
                self.render_fallback(now);
            } else if self.pixel_shift.current_offset() != prev_offset
                && !self.is_effectively_blanked()
            {
                self.re_present_cached(now);
            }
        }

        let mut oled_cfg = self.config.oled_power.clone();
        if self.config.adaptive_brightness {
            self.last_primary_level = None;
            if let Some(scaled) = self.compute_adaptive_brightness() {
                oled_cfg.active_brightness = scaled;
            }
        }
        if let Some(bl) = self.backlight.as_deref_mut()
            && bl.is_active()
        {
            let _ = self.oled_power.update_config(oled_cfg, false, now, bl);
        } else {
            let mut noop = NoopBacklight {
                blanked: self.oled_power.state() == OledPowerState::Blanked,
                brightness: oled_cfg.active_brightness,
            };
            let _ = self
                .oled_power
                .update_config(oled_cfg, false, now, &mut noop);
        }

        if self.config.adaptive_brightness {
            self.last_adaptive_check = now;
        }
    }

    fn is_effectively_blanked(&self) -> bool {
        self.lid_closed
            || self.software_blanked
            || self.oled_power.state() == OledPowerState::Blanked
    }

    fn present_black_frame(&mut self) {
        if self.recovery.state() != HardwareState::Healthy || !self.display.is_active() {
            return;
        }
        let (pw, ph) = self.geometry.physical_dimensions();
        let expected_len = self.geometry.physical_byte_len();
        if self.black_phys_scratch.len() != expected_len {
            self.black_phys_scratch = make_black_buffer(expected_len);
        }
        let _ = self.display.present_frame(FrameSlice {
            width: pw,
            height: ph,
            format: self.geometry.pixel_format,
            data: &self.black_phys_scratch,
            dirty_rect: None,
        });
        let _ = self.display.flush();
    }

    fn force_oled_blank(&mut self, now: Instant) {
        if let Some(bl) = self.backlight.as_deref_mut()
            && bl.is_active()
        {
            let _ = self.oled_power.set_blanked(true, now, bl);
            self.software_blanked = false;
        } else {
            let mut noop = NoopBacklight {
                blanked: false,
                brightness: self.config.oled_power.active_brightness,
            };
            let _ = self.oled_power.set_blanked(true, now, &mut noop);
            self.software_blanked = true;
            self.present_black_frame();
        }
    }

    fn wake_oled_on_activity(&mut self, now: Instant) {
        if self.lid_closed {
            return;
        }
        let was_sw_blanked = self.software_blanked;
        if let Some(bl) = self.backlight.as_deref_mut()
            && bl.is_active()
        {
            let _ = self.oled_power.note_activity(now, bl);
        } else {
            let mut noop = NoopBacklight {
                blanked: self.oled_power.state() == OledPowerState::Blanked,
                brightness: self.config.oled_power.active_brightness,
            };
            let _ = self.oled_power.note_activity(now, &mut noop);
        }
        if was_sw_blanked {
            self.software_blanked = false;
            self.re_present_cached(now);
        }
    }

    fn tick_oled_power(&mut self, now: Instant) {
        let prev_state = self.oled_power.state();
        let has_hw_bl = self
            .backlight
            .as_deref()
            .is_some_and(BacklightBackend::is_active);
        let next_state = if let Some(bl) = self.backlight.as_deref_mut()
            && bl.is_active()
        {
            self.oled_power.tick(now, bl).ok()
        } else {
            let mut noop = NoopBacklight {
                blanked: prev_state == OledPowerState::Blanked,
                brightness: self.config.oled_power.active_brightness,
            };
            self.oled_power.tick(now, &mut noop).ok()
        };
        if let Some(st) = next_state {
            if st == OledPowerState::Blanked && prev_state != OledPowerState::Blanked && !has_hw_bl
            {
                self.software_blanked = true;
                self.present_black_frame();
            } else if st != OledPowerState::Blanked && self.software_blanked {
                self.software_blanked = false;
                self.re_present_cached(now);
            }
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
        if self.recovery.state() != HardwareState::Healthy
            || self.lid_closed
            || self.software_blanked
        {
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
            Some(bl) if bl.is_active() => (
                bl.brightness().unwrap_or(1.0),
                bl.is_blanked().unwrap_or(false),
            ),
            _ => (
                self.config.oled_power.active_brightness,
                self.is_effectively_blanked(),
            ),
        }
    }
}

impl Drop for DaemonEngine {
    fn drop(&mut self) {
        self.cancel_all_client_touches();
        self.release_all_client_keys();
        if let Some(bl) = self.backlight.as_deref_mut()
            && bl.is_active()
        {
            let _ = bl.set_blanked(true);
        } else {
            self.present_black_frame();
        }
        let _ = std::fs::remove_file(&self.config.socket_path);
    }
}

fn drain_wake_fd(fd: RawFd) {
    let mut buf = [0u64; 8];
    loop {
        let n = unsafe {
            libc::read(
                fd,
                buf.as_mut_ptr().cast::<libc::c_void>(),
                std::mem::size_of_val(&buf),
            )
        };
        if n <= 0 {
            break;
        }
    }
}

fn make_black_buffer(byte_len: usize) -> Vec<u8> {
    let mut buf = vec![0u8; byte_len];
    let (pixels, _) = buf.as_chunks_mut::<4>();
    for px in pixels {
        *px = [0, 0, 0, 0xFF];
    }
    buf
}

fn send_touch_cancels(conn: &mut ClientConn) {
    if conn.active_touches.is_empty() {
        return;
    }
    let mut canceled: Vec<TouchEvent> = conn.active_touches.drain().map(|(_, ev)| ev).collect();
    canceled.sort_by_key(|ev| ev.slot);
    for mut ev in canceled {
        ev.phase = TouchPhase::Cancel;
        if DaemonMessage::Touch(ev).write_to(&mut conn.stream).is_err() {
            break;
        }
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
        let mut seat_declared_active = false;
        if let Ok(seat_text) = std::fs::read_to_string(systemd_seat0_path) {
            for line in seat_text.lines() {
                if let Some(uid_str) = line.strip_prefix("ACTIVE_UID=") {
                    seat_declared_active = true;
                    if uid_str.trim().parse::<u32>().ok() == Some(peer_uid) {
                        return true;
                    }
                }
                if let Some(sess_id) = line.strip_prefix("ACTIVE=") {
                    seat_declared_active = true;
                    if session_matches_uid(&systemd_sessions_dir.join(sess_id.trim()), peer_uid) {
                        return true;
                    }
                }
            }
        }
        if !seat_declared_active && let Ok(entries) = std::fs::read_dir(systemd_sessions_dir) {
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
